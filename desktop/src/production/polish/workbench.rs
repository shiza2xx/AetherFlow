//! Managed texture-only Workbench corrections for the approved returned rig.
use super::*;
mod begin;
pub(crate) use begin::{BeginCharacterCorrection, begin_character_correction};

const MANIFEST: &str = "character-workbench.json";
const COPY: &str = "working.blend";

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Corrections {
    versions: Vec<Correction>,
    pending: Option<usize>,
    current: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Correction {
    pub model: Artifact,
    pub preview: Artifact,
    pub(super) proof: Artifact,
    rig: String,
    rig_proof: String,
    parent: String,
    parent_proof: String,
    accepted: bool,
}

#[derive(Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: u8,
    project: String,
    character: String,
    revision: u64,
    rig: String,
    rig_proof: String,
    source: String,
    source_proof: String,
}

impl Correction {
    fn artifacts(&self) -> [&Artifact; 3] {
        [&self.model, &self.preview, &self.proof]
    }
}

impl Corrections {
    pub(super) fn empty(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.versions.iter().flat_map(Correction::artifacts)
    }

    pub(super) fn reopen(&mut self, phase: usize) {
        if phase <= 13 {
            self.pending = None;
        }
        if phase < 13 {
            self.current = None;
        }
    }

    fn current(&self) -> Option<&Correction> {
        self.current.and_then(|i| self.versions.get(i))
    }

    pub(super) fn verify_state(&self, route: &Route) -> R<()> {
        let selected = [self.pending, self.current];
        if self.versions.len() > MAX_CANDIDATES
            || self.pending.is_some() && route.completed != 13
            || self.current.is_some() && route.completed < 13
            || self.pending.is_some() && self.pending == self.current
        {
            return Err("Invalid character Workbench review state.".into());
        }
        for (i, c) in self.versions.iter().enumerate() {
            if !artifact_shape(&c.model, "blend")
                || !artifact_shape(&c.proof, "json")
                || !c.preview.valid(Slot::Return(0))
                || ![&c.rig, &c.rig_proof, &c.parent, &c.parent_proof]
                    .into_iter()
                    .all(|x| valid_digest(x))
                || c.model.sha256 == c.parent
                || c.model.sha256 == c.rig
                || if c.parent == c.rig {
                    c.parent_proof != c.rig_proof
                } else {
                    !self.versions[..i].iter().any(|p| {
                        p.accepted
                            && p.rig == c.rig
                            && p.rig_proof == c.rig_proof
                            && p.model.sha256 == c.parent
                            && p.proof.sha256 == c.parent_proof
                    })
                }
            {
                return Err("Invalid character Workbench correction ancestry.".into());
            }
        }
        for (i, accepted) in selected
            .into_iter()
            .zip([false, true])
            .filter_map(|(i, a)| i.map(|i| (i, a)))
        {
            let c = self
                .versions
                .get(i)
                .ok_or("Missing character Workbench revision.")?;
            if c.accepted != accepted
                || route.returned_rig().is_none_or(|r| {
                    c.rig != r.model.sha256
                        || c.rig_proof != r.proof.sha256
                        || c.preview.triangles != r.preview.triangles
                })
            {
                return Err("Character Workbench correction belongs to another rig audit.".into());
            }
        }
        if let Some(c) = route.pending_character_correction()
            && route
                .texture_base()
                .is_none_or(|(model, _)| model.sha256 != c.parent)
        {
            return Err(
                "Pending Workbench correction is not based on the accepted version.".into(),
            );
        }
        Ok(())
    }
}

impl Route {
    pub(crate) fn accepted_character_correction(&self) -> Option<&Correction> {
        self.polish.corrections.current()
    }

    pub(crate) fn pending_character_correction(&self) -> Option<&Correction> {
        let c = &self.polish.corrections;
        c.pending.and_then(|i| c.versions.get(i))
    }

    pub(super) fn texture_base(&self) -> Option<(&Artifact, &Artifact)> {
        self.accepted_character_correction()
            .map(|c| (&c.model, &c.preview))
            .or_else(|| self.returned_rig().map(|r| (&r.model, &r.preview)))
    }

    fn workbench_binding(&self, dir: &Path) -> R<Binding> {
        if self.completed != 13 || self.pending_character_correction().is_some() {
            return Err(
                "Open Texture repair and finish reviewing the pending Workbench correction first."
                    .into(),
            );
        }
        let root = dir
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == "characters"))
            .and_then(Path::parent)
            .ok_or("Missing character project.")?;
        let (root, project) = crate::projects::inspect_project(root)?;
        let card = dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| crate::characters::valid_id(n))
            .ok_or("Invalid character owner.")?;
        if root.join("characters").join(card) != dir {
            return Err("Character folder changed.".into());
        }
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let (model, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        Ok(Binding {
            format: 1,
            project: project.id,
            character: card.to_owned(),
            revision: self.revision,
            rig: rig.model.sha256.clone(),
            rig_proof: rig.proof.sha256.clone(),
            source: model.sha256.clone(),
            source_proof: self
                .accepted_character_correction()
                .map_or(&rig.proof, |c| &c.proof)
                .sha256
                .clone(),
        })
    }

    pub(crate) fn prepare_character_correction(
        &self,
        dir: &Path,
        destination: &Path,
    ) -> R<PathBuf> {
        let _lock = self.guard(dir)?;
        let pin = self.workbench_binding(dir)?;
        let (model, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let target = dir_for_export(destination)?;
        let folder = tempfile::Builder::new()
            .prefix("Character-Workbench-")
            .tempdir_in(&target)
            .map_err(err)?;
        copy_checked(&model.path(dir), &folder.path().join(COPY), model)?;
        write_json(&folder.path().join(MANIFEST), &json!(pin))?;
        sync_dir(folder.path());
        let p = folder.keep();
        sync_dir(&target);
        Ok(p)
    }

    pub(crate) fn submit_character_correction(&self, dir: &Path, picked: &Path) -> R<Self> {
        if self.polish.corrections.versions.len() >= MAX_CANDIDATES {
            return Err("Character Workbench revision history is full.".into());
        }
        let pin = self.workbench_binding(dir)?;
        let folder = picked.canonicalize().map_err(err)?;
        let saved: Binding =
            serde_json::from_value(json_read(&folder.join(MANIFEST), 8192)?).map_err(err)?;
        if pin != saved {
            return Err(
                "This Workbench copy belongs to another project, character or source revision."
                    .into(),
            );
        }
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let (source, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let scratch = tempfile::Builder::new()
            .prefix("aetherflow-character-correction-")
            .tempdir()
            .map_err(err)?;
        let work = scratch.path().canonicalize().map_err(err)?;
        let snapshot = work.join("snapshot.blend");
        let mut item = marked(&folder.join(COPY))?;
        let mut captured = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&snapshot)
            .map_err(err)?;
        let bytes = io::copy(&mut (&mut item).take(MAX_MODEL + 1), &mut captured).map_err(err)?;
        captured.sync_all().map_err(err)?;
        drop(captured);
        if bytes == 0 || bytes > MAX_MODEL {
            return Err("Workbench BLEND is empty or too large.".into());
        }
        let mut sha = Sha256::new();
        io::copy(&mut marked(&snapshot)?, &mut sha).map_err(err)?;
        let hash = format!("{:x}", sha.finalize());
        if hash == pin.source || hash == pin.rig {
            return Err("Save a texture change in the Workbench copy before submitting it.".into());
        }
        // Only the verified private snapshot may be handed to Blender.
        setup_polish(&work)?;
        let output = work.join("outputs").join("corrected.blend");
        fs::rename(snapshot, &output).map_err(err)?;
        let input = work.join("source.blend");
        copy_checked(&source.path(dir), &input, source)?;
        let preview = work.join("outputs").join("corrected.glb");
        let request = json!({"input":input,"inputHash":pin.source,"output":output,"outputHash":hash,"preview":preview});
        let proof = polish_request(&work, "stage14_texture.py", "workbench-audit", &request)?;
        if proof["outputHash"] != hash
            || proof["sourceHash"] != pin.source
            || proof["choice"] != "workbench"
            || !texture_audit_ok(&proof, rig.triangles, rig.bones)
            || !proof["changedMaps"]
                .as_array()
                .is_some_and(|maps| !maps.is_empty() && maps.len() <= MAX_TARGETS)
        {
            return Err(
                "The saved correction did not pass the texture-only Workbench audit.".into(),
            );
        }
        let (preview_file, scene) = checked_preview(preview, &proof, rig.triangles, rig.bones)?;
        let _lock = self.guard(dir)?;
        if self.workbench_binding(dir)? != pin {
            return Err("The character or Workbench source changed during the audit.".into());
        }
        self.publish_character_correction(dir, &work, output, pin, proof, preview_file, scene)
    }

    /// Caller must hold the route guard and have verified the exact source,
    /// output hash, preview and texture audit before calling this function.
    fn publish_character_correction(
        &self,
        dir: &Path,
        work: &Path,
        output: PathBuf,
        pin: Binding,
        mut proof: Value,
        preview_file: Artifact,
        scene: glb::Scene,
    ) -> R<Self> {
        let model = store_output(
            dir,
            work,
            &json!({"path":output,"hash":proof["outputHash"]}),
            "blend",
        )?;
        store_bytes(dir, &preview_file, &scene.bytes)?;
        proof["binding"] = json!(pin);
        let proof = store_json(dir, "character-workbench-audit.json", &proof)?;
        let mut next = self.clone();
        let c = &mut next.polish.corrections;
        c.pending = Some(c.versions.len());
        c.versions.push(Correction {
            model,
            preview: preview_file,
            proof,
            rig: pin.rig,
            rig_proof: pin.rig_proof,
            parent: pin.source,
            parent_proof: pin.source_proof,
            accepted: false,
        });
        next.save(dir)?;
        Ok(next)
    }

    pub(crate) fn review_character_correction(
        &self,
        dir: &Path,
        hash: &str,
        accept: bool,
    ) -> R<Self> {
        let _lock = self.guard(dir)?;
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        let c = self
            .pending_character_correction()
            .filter(|c| c.model.sha256 == hash)
            .ok_or("This Workbench correction is no longer pending.")?;
        let mut next = self.clone();
        if accept {
            verify_correction(dir, c)?;
            let i = self.polish.corrections.pending.unwrap();
            next.polish.corrections.versions[i].accepted = true;
            next.polish.corrections.current = Some(i);
            next.polish.current = None;
            next.polish.scan = None;
        }
        next.polish.corrections.pending = None;
        next.save(dir)?;
        Ok(next)
    }

    fn accepted_correction_chain(&self) -> R<Vec<&Correction>> {
        let mut cursor = self.accepted_character_correction();
        let c = &self.polish.corrections;
        let mut before = c.current.unwrap_or(0);
        let mut chain = Vec::new();
        while let Some(version) = cursor {
            chain.push(version);
            if version.parent == version.rig {
                break;
            }
            let (i, parent) = c.versions[..before]
                .iter()
                .enumerate()
                .rfind(|(_, row)| {
                    row.accepted
                        && row.model.sha256 == version.parent
                        && row.proof.sha256 == version.parent_proof
                })
                .ok_or("Missing accepted Workbench parent.")?;
            before = i;
            cursor = Some(parent);
        }
        Ok(chain)
    }

    pub(super) fn verify_character_correction(&self, dir: &Path) -> R<()> {
        for version in self.accepted_correction_chain()? {
            verify_correction(dir, version)?;
        }
        Ok(())
    }

    /// Discovery only. The MCP context independently verifies every returned binding.
    pub(crate) fn character_workbench_source_id(&self) -> Option<&str> {
        (self.completed == 13)
            .then(|| self.texture_base().map(|(a, _)| a.sha256.as_str()))
            .flatten()
    }

    pub(crate) fn preview_character_correction(&self, dir: &Path, hash: &str) -> R<glb::Scene> {
        let _lock = self.guard(dir)?;
        let c = self
            .pending_character_correction()
            .filter(|c| c.model.sha256 == hash)
            .ok_or("This Workbench correction is no longer pending.")?;
        verify_correction(dir, c)?;
        let scene = glb::load_reusing(&c.preview.path(dir), None)?;
        if !c.preview.matches(&scene.bytes) {
            return Err("Saved Workbench preview bytes changed.".into());
        }
        Ok(scene)
    }
}

fn verify_correction(dir: &Path, c: &Correction) -> R<()> {
    for a in c.artifacts() {
        check_artifact(dir, a)?;
    }
    let report = json_read(&c.proof.path(dir), 2 * 1024 * 1024)?;
    verify_correction_report(&report, c)
}

fn verify_correction_report(report: &Value, c: &Correction) -> R<()> {
    if report["outputHash"] != c.model.sha256
        || report["previewHash"] != c.preview.sha256
        || report["sourceHash"] != c.parent
        || report["binding"]["source"] != c.parent
        || report["binding"]["source_proof"] != c.parent_proof
        || report["binding"]["rig"] != c.rig
        || report["binding"]["rig_proof"] != c.rig_proof
        || report["choice"] != "workbench"
    {
        return Err("Saved Workbench audit no longer matches the exact correction.".into());
    }
    Ok(())
}

/// Character/rigged-model context only; this endpoint never creates a correction
/// operation, reads an arbitrary path, runs Blender or records a review decision.
pub(crate) fn character_workbench_context(
    root: &Path,
    project_id: &str,
    character_id: &str,
    revision: u64,
    artifact_id: &str,
) -> R<Value> {
    verified_character_workbench_context(
        root,
        project_id,
        character_id,
        revision,
        artifact_id,
        true,
    )
}

pub(super) fn verified_character_workbench_context(
    root: &Path,
    project_id: &str,
    character_id: &str,
    revision: u64,
    artifact_id: &str,
    include_pending: bool,
) -> R<Value> {
    const MAX_PROOF: u64 = 2 * 1024 * 1024;
    use crate::production::rig::RigMcpScope;

    if !valid_digest(artifact_id) {
        return Err("Use the exact Workbench BLEND artifact SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project_id, character_id, revision)?;
    let (references, route) = scope.load()?;
    if route.character_workbench_source_id() != Some(artifact_id) {
        return Err(
            "Choose the active rigged-model BLEND in Texture repair; refresh guided_workflow_get."
                .into(),
        );
    }
    let rig = route
        .returned_rig()
        .ok_or("Missing approved returned rig.")?;
    let (model, preview) = route.texture_base().ok_or("Missing Workbench model.")?;
    // The native default is the approved returned rig; an accepted correction
    // replaces that input. A pending model is never used as the source.
    let pending = route
        .pending_character_correction()
        .filter(|_| include_pending);
    let mut stamps = Vec::new();
    for (a, label) in [
        (&rig.model, "restored rig BLEND"),
        (&rig.proof, "returned rig audit"),
        (&rig.preview, "restored rig preview"),
    ] {
        stamps.push((a, scope.verify(a, io::sink(), label)?));
    }
    for version in route
        .accepted_correction_chain()?
        .into_iter()
        .chain(pending)
    {
        let mut raw = Vec::new();
        if version.proof.bytes > MAX_PROOF {
            return Err("Saved Workbench audit is too large.".into());
        }
        let audit = scope.verify(&version.proof, &mut raw, "Workbench correction audit")?;
        let report: Value =
            serde_json::from_slice(&raw).map_err(|_| "Malformed Workbench correction audit.")?;
        verify_correction_report(&report, version)?;
        // A restored backup can have a new project ID, but the reviewed
        // correction must still name the exact character that owns this route.
        if report["binding"]["format"] != 1 || report["binding"]["character"] != character_id {
            return Err("Saved Workbench audit belongs to another character.".into());
        }
        stamps.push((&version.proof, audit));
        for (a, label) in [
            (&version.model, "Workbench correction BLEND"),
            (&version.preview, "Workbench correction preview"),
        ] {
            stamps.push((a, scope.verify(a, io::sink(), label)?));
        }
    }
    // Reuse the returned-rig receipt and restoration proof verification rather
    // than treating an indexed BLEND digest as proof of the original rig.
    crate::production::rig::verify_saved_return(
        root,
        project_id,
        character_id,
        revision,
        &rig.proof.sha256,
    )?;
    scope.recheck(&references, &route, &stamps)?;

    Ok(json!({
        "scope":"characterReturnedRigTextureContext",
        "projectId":project_id,
        "characterId":character_id,
        "workflowRevision":revision,
        "currentStepKey":STEPS[13].0,
        "slot":"rigged-model",
        "sourceId":model.sha256,
        "sourceHash":model.sha256,
        "sourceKind":if model.sha256 == rig.model.sha256 {"approved-returned-rig"} else {"accepted-workbench-correction"},
        "source":{"artifactId":model.sha256,"format":"blend","sizeBytes":model.bytes,
                  "previewSha256":preview.sha256,"byteVerification":"sha256Matched"},
        "returnedRig":{"artifactId":rig.model.sha256,"auditSha256":rig.proof.sha256},
        "candidate":pending.map(|c| json!({"artifactId":c.model.sha256,
            "sourceHash":c.parent,"auditSha256":c.proof.sha256,"previewSha256":c.preview.sha256,
            "status":"pending-review","byteVerification":"sha256Matched"})),
        "canReviewInUi":pending.is_some(),
        "purposes":["textures"],
        "channels":["base-color","normal"],
        "readOnly":true,
        "deformationQualityVerified":false,
    }))
}
