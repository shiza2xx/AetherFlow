//! Audited weight cleanup based on the exact accepted texture candidate.
use super::{
    groups::*,
    polish::{polish_request, setup_polish},
    *,
};
use serde_json::{Value, json};

const TOOL: &str = include_str!("stage15_weights.py");
const SCRIPT: &str = "stage15_weights.py";
const LIMIT: usize = 4;
const MAX_REVISIONS: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WeightState {
    versions: Vec<WeightCandidate>,
    current: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightCandidate {
    pub model: Artifact,
    pub preview: Artifact,
    pub report: Artifact,
    pub changed_vertices: usize,
    pub vertices: usize,
    pub before_max: usize,
    pub after_max: usize,
    source: String,
    texture_audit: String,
}
impl WeightCandidate {
    pub(super) fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.model, &self.preview, &self.report].into_iter()
    }
    fn valid(&self) -> bool {
        artifact_shape(&self.model, "blend")
            && artifact_shape(&self.report, "json")
            && self.preview.valid(Slot::Return(0))
            && valid_digest(&self.source)
            && valid_digest(&self.texture_audit)
            && (1..=4).contains(&self.after_max)
            && self.before_max >= self.after_max
            && self.vertices > 0
            && self.changed_vertices <= self.vertices
            && if self.changed_vertices == 0 {
                self.before_max == self.after_max && self.source == self.model.sha256
            } else {
                self.before_max > LIMIT
                    && self.after_max == LIMIT
                    && self.source != self.model.sha256
            }
    }
}

fn count(value: &Value, key: &str, max: usize, error: &str) -> R<usize> {
    value[key]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n <= max)
        .ok_or_else(|| error.to_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WeightPrepareMcp {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_texture_master_sha256: String,
    choice: WeightChoice,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum WeightChoice {
    Keep,
    Cap,
}

pub(crate) fn prepare_weight_candidate(
    root: &Path,
    session: &str,
    req: WeightPrepareMcp,
) -> R<Value> {
    if req.project_id != session {
        return Err("The requested project does not match this session.".into());
    }
    let initial = super::rig::RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (source, before) = initial.load()?;
    let texture = before.texture_candidate()
        .filter(|_| before.completed == 14 && before.weight_candidate().is_none())
        .ok_or("Use active Weight cleanup after approving textures and before preparing a candidate.")?;
    if texture.model.sha256 != req.expected_texture_master_sha256 {
        return Err("Select the exact approved texture master SHA-256.".into());
    }
    let cap = matches!(req.choice, WeightChoice::Cap);
    let scope = super::staged_return::Scope::new(
        root, session, &req.project_id, &req.id, req.expected_revision, &source,
    )?;
    if scope.load()? != before {
        return Err("The approved texture master changed. Read the workflow again.".into());
    }
    let next = before.cleanup_weights_checked(&scope.folder, cap, || scope.lock_for_commit(&before))?;
    let w = next.weight_candidate().ok_or("The weight candidate was not saved.")?;
    Ok(json!({
        "projectId":session,"id":req.id,"workflowRevision":next.revision,"completed":next.completed,
        "choice":if cap {"cap"}else{"keep"},"status":"pending-review",
        "textureMasterSha256":texture.model.sha256,"weightModelSha256":w.model.sha256,
        "auditSha256":w.report.sha256,"previewSha256":w.preview.sha256,
        "beforeMax":w.before_max,"afterMax":w.after_max,"changedVertices":w.changed_vertices,
        "weightedVertices":w.vertices,"approved":false,"stageAdvanced":false,
        "deformationQualityVerified":false,
    }))
}

impl Route {
    pub fn weight_candidate(&self) -> Option<&WeightCandidate> {
        self.weights
            .current
            .and_then(|i| self.weights.versions.get(i))
    }
    pub(super) fn weight_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.weights
            .versions
            .iter()
            .flat_map(WeightCandidate::artifacts)
    }
    pub(super) fn reopen_weights(&mut self, phase: usize) {
        if phase <= 14 {
            self.weights.current = None;
        }
    }
    pub(super) fn validate_weights(&self) -> R<()> {
        let w = &self.weights;
        if w.versions.len() > MAX_REVISIONS
            || w.versions.iter().any(|a| !a.valid())
            || w.current.is_some() && self.weight_candidate().is_none()
            || self.completed < 14 && w.current.is_some()
            || self.completed > 14 && w.current.is_none()
        {
            return Err("Invalid weight-cleanup history or approval.".into());
        }
        if let Some(c) = self.weight_candidate()
            && self.texture_candidate().is_none_or(|t| {
                t.model.sha256 != c.source
                    || t.report.sha256 != c.texture_audit
                    || t.preview.triangles != c.preview.triangles
            })
        {
            return Err("Weight candidate belongs to a different texture approval.".into());
        }
        Ok(())
    }

    pub fn cleanup_weights(&self, dir: &Path, cap: bool) -> R<Self> {
        self.cleanup_weights_checked(dir, cap, || self.guard(dir))
    }

    fn cleanup_weights_checked<G>(
        &self, dir: &Path, cap: bool, lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
        if self.completed != 14 {
            return Err("Open Weight cleanup after approving the texture decision.".into());
        }
        if self.weights.versions.len() >= MAX_REVISIONS {
            return Err("Weight cleanup history is full.".into());
        }
        self.verify_texture(dir)?;
        let texture = self
            .texture_candidate()
            .ok_or("Missing the approved texture candidate.")?;
        let rig = self.returned_rig().ok_or("Missing the approved rig.")?;
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-weights-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        fs::write(work.join(SCRIPT), TOOL).map_err(err)?;
        let input = work.join("approved-textures.blend");
        copy_checked(&texture.model.path(dir), &input, &texture.model)?;
        let mut req = json!({"input":input,"inputHash":texture.model.sha256,"cap":LIMIT,
            "choice":if cap {"cap"}else{"keep"}});
        let mut output = None;
        let mut applied_count = 0usize;
        if cap {
            let path = work.join("outputs").join("weights-candidate.blend");
            req["output"] = json!(path);
            let applied = polish_request(&work, SCRIPT, "apply", &req)?;
            let digest = text(&applied, "outputHash")?;
            applied_count = count(
                &applied,
                "changedVertices",
                rig.weighted_vertices,
                "Invalid weight edit count.",
            )?;
            if !valid_digest(digest) || digest == texture.model.sha256 || applied_count == 0 {
                return Err("Weight operation did not create an actual edited candidate.".into());
            }
            output = Some(json!({"path":path,"hash":digest}));
            req["outputHash"] = json!(digest);
        } else {
            req["output"] = json!(input);
            req["outputHash"] = json!(texture.model.sha256);
        }
        let preview_path = work.join("outputs").join("weights-preview.glb");
        req["preview"] = json!(preview_path);
        let audit = polish_request(&work, SCRIPT, "audit", &req)?;
        let changed_vertices = count(
            &audit,
            "changedVertices",
            rig.weighted_vertices,
            "Invalid independent weight row count.",
        )?;
        let before_max = count(
            &audit,
            "beforeMax",
            rig.bones,
            "Invalid prior influence count.",
        )?;
        let after_max = count(
            &audit,
            "afterMax",
            LIMIT,
            "Weight cleanup exceeds four influences.",
        )?;
        if audit["outputHash"] != req["outputHash"]
            || audit["choice"] != req["choice"]
            || audit["cap"] != LIMIT
            || audit["vertices"] != rig.weighted_vertices
            || audit["triangles"] != rig.triangles
            || audit["bones"] != rig.bones
            || before_max != rig.max_influences
            || changed_vertices != applied_count
            || (cap && (before_max <= LIMIT || after_max != LIMIT))
            || (!cap && before_max != after_max)
            || after_max == 0
            || !audit["maxWeightError"]
                .as_f64()
                .is_some_and(|x| (0.0..=0.0001).contains(&x))
            || !["beforeRigCoreSha256", "afterRigCoreSha256"]
                .iter()
                .all(|k| audit[*k].as_str().is_some_and(valid_digest))
            || (audit["beforeRigCoreSha256"] == audit["afterRigCoreSha256"]) == cap
            || ![
                "reopened",
                "nonWeightStatePreserved",
                "exactWeightRowsVerified",
                "untouchedRowsPreserved",
                "previewIsRestPose",
            ]
            .iter()
            .all(|k| audit[*k] == true)
            || audit["deformationQualityVerified"] != false
        {
            return Err(
                "Independent weight audit did not confirm the requested deterministic edit.".into(),
            );
        }
        let scene = glb::load_stream(preview_path.clone(), marked(&preview_path)?, None)?;
        if scene.triangles != rig.triangles
            || scene.bones != rig.bones
            || audit["previewHash"] != digest(&scene.bytes)
            || !scene.parts.iter().any(|p| {
                scene
                    .materials
                    .get(p.mat)
                    .is_some_and(|m| m.albedo.is_some())
            })
        {
            return Err("Weight rest-pose preview lost geometry, joints or embedded maps.".into());
        }
        let preview = Artifact {
            sha256: text(&audit, "previewHash")?.to_owned(),
            original: "weights-rest-preview.glb".into(),
            extension: "glb".into(),
            bytes: scene.bytes.len() as u64,
            triangles: Some(scene.triangles),
        };
        let _lock = lock_for_commit()?;
        self.verify_texture(dir)?;
        for a in [&texture.model, &texture.report, &rig.proof] {
            check_artifact(dir, a)?;
        }
        let model = if let Some(row) = &output {
            store_output(dir, &work, row, "blend")?
        } else {
            texture.model.clone()
        };
        store_bytes(dir, &preview, &scene.bytes)?;
        let mut final_proof = audit;
        final_proof["inputTextureAuditSha256"] = json!(texture.report.sha256);
        final_proof["inputRigAuditSha256"] = json!(rig.proof.sha256);
        let report = store_json(dir, "weight-audit.json", &final_proof)?;
        let mut next = self.clone();
        let candidate = WeightCandidate {
            model,
            preview,
            report,
            changed_vertices,
            vertices: rig.weighted_vertices,
            before_max,
            after_max,
            source: texture.model.sha256.clone(),
            texture_audit: texture.report.sha256.clone(),
        };
        next.weights.current = Some(next.weights.versions.len());
        next.weights.versions.push(candidate);
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn verify_weights(&self, dir: &Path) -> R<()> {
        self.verify_texture(dir)?;
        let w = self
            .weight_candidate()
            .ok_or("Create or audit a four-influence weight candidate before approval.")?;
        for a in w.artifacts() {
            check_artifact(dir, a)?;
        }
        Ok(())
    }
    pub fn export_weight_evidence(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        self.verify_weights(dir)?;
        let c = self.weight_candidate().unwrap();
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        let bundle = tempfile::Builder::new()
            .prefix("Weight-Cleanup-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut checked = vec![];
        for (name, a) in [
            ("weights-candidate.blend", &c.model),
            ("weight-audit.json", &c.report),
            ("rest-preview.glb", &c.preview),
        ] {
            copy_checked(&a.path(dir), &bundle.path().join(name), a)?;
            checked.push(json!({"path":name,"sha256":a.sha256,"bytes":a.bytes}));
        }
        write_json(
            &bundle.path().join("manifest.json"),
            &json!({"format":1,"files":checked,
            "approved":self.completed>14,"deformationQualityVerified":false}),
        )?;
        sync_dir(bundle.path());
        let p = bundle.keep();
        sync_dir(&target);
        Ok(p)
    }
}
