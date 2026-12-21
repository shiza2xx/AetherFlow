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
    #[serde(default,skip_serializing_if="Option::is_none")]
    joined_input: Option<String>,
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
    #[serde(default,skip_serializing_if="Option::is_none")]
    join_audit: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    transfer_donor: Option<String>,
    #[serde(default,skip_serializing_if="std::ops::Not::not")]
    local_edit: bool,
}
impl WeightCandidate {
    pub(super) fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.model, &self.preview, &self.report].into_iter()
    }
    pub(super) fn has_unjoined_rest_preview(&self)->bool {
        self.join_audit.is_none()
    }
    pub(super) fn check_preview_audit_binding(&self,audit:&Value,rig_proof:&str)->R<()> {
        if audit["sourceHash"]!=self.source || audit["outputHash"]!=self.model.sha256
            || audit["previewHash"]!=self.preview.sha256
            || audit["inputTextureAuditSha256"]!=self.texture_audit || audit["inputRigAuditSha256"]!=rig_proof
            || audit["vertices"]!=self.vertices || audit["afterMax"]!=self.after_max
            || audit["previewIsRestPose"]!=true || audit["exactWeightRowsVerified"]!=true
            || audit["deformationQualityVerified"]!=false
        {return Err("The saved weight audit does not identify this exact rest preview.".into());}
        Ok(())
    }
    fn valid(&self) -> bool {
        artifact_shape(&self.model, "blend")
            && artifact_shape(&self.report, "json")
            && self.preview.valid(Slot::Return(0))
            && valid_digest(&self.source)
            && valid_digest(&self.texture_audit)
            && self.join_audit.as_deref().is_none_or(|a|valid_digest(a)
                && !self.local_edit && self.transfer_donor.is_none())
            && (1..=4).contains(&self.after_max)
            && self.vertices > 0
            && self.changed_vertices <= self.vertices
            && if let Some(donor)=&self.transfer_donor {
                !self.local_edit && valid_digest(donor) && donor!=&self.source && donor!=&self.model.sha256
                    && self.source!=self.model.sha256 && self.changed_vertices>0
                    && (1..=LIMIT).contains(&self.before_max)
            } else if self.local_edit {
                self.changed_vertices>0 && self.source!=self.model.sha256 && (1..=LIMIT).contains(&self.before_max)
            } else if self.changed_vertices == 0 {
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
    before.require_unjoined_weight_input()?;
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

pub(crate) fn prepare_weight_transfer(
    root:&Path,session:&str,req:super::WeightTransferMcp,
)->R<Value> {
    if req.project_id!=session {
        return Err("The requested project does not match this session.".into());
    }
    super::weight_transfer_worker::contract::validate(&req).map_err(str::to_owned)?;
    let initial=super::rig::RigMcpScope::new(root,session,&req.character_id,req.expected_revision)?;
    let (source,before)=initial.load()?;
    before.require_unjoined_weight_input()?;
    if before.completed!=14 || before.weight_candidate().is_some() || before.weights.versions.len()>=MAX_REVISIONS {
        return Err("Use active Weight cleanup with no existing candidate and available history.".into());
    }
    let texture=before.texture_candidate().filter(|r|r.model.sha256==req.target_sha)
        .ok_or("Select the exact approved texture master.")?;
    let donor=before.returned_rig().filter(|r|r.model.sha256==req.donor_sha)
        .ok_or("Select the exact retained native returned rig as the distinct donor.")?;
    if donor.max_influences>LIMIT {return Err("Guarded transfer requires a target already at four influences or fewer.".into());}
    let scope=super::staged_return::Scope::new(root,session,&req.project_id,&req.character_id,req.expected_revision,&source)?;
    if scope.load()?!=before {return Err("The approved transfer inputs changed. Read the workflow again.".into());}
    before.verify_texture(&scope.folder)?;
    check_artifact(&scope.folder,&donor.model)?;
    check_artifact(&scope.folder,&donor.proof)?;
    let work=super::weight_transfer_worker::scoped_worker(&scope.folder,&texture.model,&donor.model,&req)?;
    let mut audit=work.audit.clone();
    let before_max=count(&audit,"beforeMax",LIMIT,"The starting weights exceed the limit.")?;
    let after_max=count(&audit,"afterMax",LIMIT,"The audited weights exceed the limit.")?;
    let changed=count(&audit,"changedVertices",req.selection.len(),"The edited vertex count is invalid.")?;
    if changed==0 || before_max==0 || after_max==0 || before_max!=donor.max_influences
        || audit["vertices"]!=donor.weighted_vertices || audit["bones"]!=donor.bones
        || audit["triangles"]!=donor.triangles {
        return Err("The exact scoped transfer did not preserve the approved rig shape.".into());
    }
    let preview_scene=glb::load_stream(work.preview.clone(),marked(&work.preview)?,None)?;
    if preview_scene.triangles!=donor.triangles || preview_scene.bones!=donor.bones
        || !preview_scene.parts.iter().any(|p|preview_scene.materials.get(p.mat).is_some_and(|m|m.albedo.is_some())) {
        return Err("The new rest preview must preserve the approved rig and its embedded color maps.".into());
    }
    let preview=Artifact{sha256:text(&audit,"previewHash")?.to_owned(),original:"transfer-rest-preview.glb".into(),
        extension:"glb".into(),bytes:preview_scene.bytes.len() as u64,triangles:Some(preview_scene.triangles)};
    let _guard=scope.lock_for_commit(&before)?;
    before.verify_texture(&scope.folder)?;
    check_artifact(&scope.folder,&donor.model)?;
    check_artifact(&scope.folder,&donor.proof)?;
    let model=store_output(&scope.folder,&work.work,&json!({"path":work.model,"hash":audit["outputHash"]}),"blend")?;
    store_bytes(&scope.folder,&preview,&preview_scene.bytes)?;
    audit["inputTextureAuditSha256"]=json!(texture.report.sha256);
    audit["inputRigAuditSha256"]=json!(donor.proof.sha256);
    audit["weightMode"]=json!("guarded-transfer");
    let report=store_json(&scope.folder,"weight-transfer-audit.json",&audit)?;
    let candidate=WeightCandidate{
        model,preview,report,changed_vertices:changed,vertices:donor.weighted_vertices,before_max,after_max,
        source:texture.model.sha256.clone(),texture_audit:texture.report.sha256.clone(),
        join_audit:None,
        transfer_donor:Some(donor.model.sha256.clone()),
        local_edit:false,
    };
    if !candidate.valid(){return Err("The candidate transfer receipt is not valid.".into());}
    let mut next=before.clone();
    next.weights.current=Some(next.weights.versions.len());
    next.weights.versions.push(candidate);
    next.save(&scope.folder)?;
    let saved=next.weight_candidate().ok_or("The transfer candidate was not saved.")?;
    Ok(json!({"projectId":session,"id":req.character_id,"workflowRevision":next.revision,
        "status":"pending-review","weightMode":"guarded-transfer","sourceSha256":req.target_sha,
        "donorSha256":req.donor_sha,"weightModelSha256":saved.model.sha256,"previewSha256":saved.preview.sha256,
        "auditSha256":saved.report.sha256,"changedVertices":changed,"stageAdvanced":false,
        "approved":false,"deformationQualityVerified":false}))
}


pub(crate) fn prepare_local_weight_edit(root:&Path, session:&str, req:super::WeightRepairMcp)->R<Value> {
    if req.project_id!=session {
        return Err("The requested project does not match this session.".into());
    }
    req.validate()?;
    let initial=super::rig::RigMcpScope::new(root,session,&req.character_id,req.expected_revision)?;
    let (refs,before)=initial.load()?;
    before.require_unjoined_weight_input()?;
    if before.completed!=14 || before.weight_candidate().is_some() || before.weights.versions.len()>=MAX_REVISIONS {
        return Err("Use active Weight cleanup with no existing candidate and available history.".into());
    }
    let tex=before.texture_candidate().filter(|t|t.model.sha256==req.target_sha)
        .ok_or("Select the exact approved texture master.")?;
    let rig=before.returned_rig().filter(|r|r.max_influences<=LIMIT)
        .ok_or("A verified rig at four influences or fewer is required.")?;
    let scope=super::staged_return::Scope::new(root,session,&req.project_id,&req.character_id,req.expected_revision,&refs)?;
    if scope.load()?!=before { return Err("The approved weight inputs changed.".into()); }
    before.verify_texture(&scope.folder)?;
    check_artifact(&scope.folder,&rig.proof)?;
    let work=super::local_weight_edit::run(&scope.folder,&tex.model,&req)?;
    let mut audit=work.audit;
    let changed=count(&audit,"changedVertices",512,"Invalid verified changed row count.")?;
    let after_max=count(&audit,"afterMax",LIMIT,"The new candidate is above four influences.")?;
    if changed==0 || after_max==0 || audit["beforeMax"]!=rig.max_influences
        || audit["vertices"]!=rig.weighted_vertices || audit["triangles"]!=rig.triangles || audit["bones"]!=rig.bones
    {return Err("The audited local edit did not preserve the exact approved rig shape.".into());}
    let scene=glb::load_stream(work.preview.clone(),marked(&work.preview)?,None)?;
    if scene.triangles!=rig.triangles || scene.bones!=rig.bones || audit["previewHash"]!=digest(&scene.bytes)
        || !scene.parts.iter().any(|p|scene.materials.get(p.mat).is_some_and(|m|m.albedo.is_some()))
    {return Err("The rest preview did not match the audited rig and embedded textures.".into());}
    let preview=Artifact{sha256:text(&audit,"previewHash")?.to_owned(),original:"local-weights-rest-preview.glb".into(),
        extension:"glb".into(),bytes:scene.bytes.len() as u64,triangles:Some(scene.triangles)};
    let _lock=scope.lock_for_commit(&before)?;
    before.verify_texture(&scope.folder)?;
    check_artifact(&scope.folder,&rig.proof)?;
    let model=store_output(&scope.folder,&work.work,&json!({"path":work.model,"hash":audit["outputHash"]}),"blend")?;
    store_bytes(&scope.folder,&preview,&scene.bytes)?;
    audit["weightMode"]=json!("local-edit");
    audit["inputTextureAuditSha256"]=json!(tex.report.sha256);
    audit["inputRigAuditSha256"]=json!(rig.proof.sha256);
    let report=store_json(&scope.folder,"local-weights-audit.json",&audit)?;
    let candidate=WeightCandidate{model,preview,report,changed_vertices:changed,vertices:rig.weighted_vertices,
        before_max:rig.max_influences,after_max,source:tex.model.sha256.clone(),texture_audit:tex.report.sha256.clone(),
        join_audit:None,transfer_donor:None,local_edit:true};
    if !candidate.valid(){return Err("Invalid scoped local weight receipt.".into());}
    let mut next=before.clone();
    next.weights.current=Some(next.weights.versions.len());
    next.weights.versions.push(candidate);
    next.save(&scope.folder)?;
    let saved=next.weight_candidate().ok_or("The local weight candidate was not saved.")?;
    Ok(json!({"projectId":session,"id":req.character_id,"workflowRevision":next.revision,
        "status":"pending-review","weightMode":"local-edit","sourceSha256":req.target_sha,
        "weightModelSha256":saved.model.sha256,"previewSha256":saved.preview.sha256,
        "auditSha256":saved.report.sha256,"changedVertices":changed,"stageAdvanced":false,
        "approved":false,"deformationQualityVerified":false}))
}

impl Route {
    pub(crate) fn joined_weight_audit(&self)->Option<&str> {
        self.weights.joined_input.as_deref()
    }
    fn require_unjoined_weight_input(&self)->R<()> {
        if self.joined_weight_audit().is_some() {
            return Err("This action requires the original weight source. Use native Weight cleanup for the selected joined rig.".into());
        }
        Ok(())
    }
    fn bound_join(&self,id:&str)->Option<&super::rigged_join::CharacterJoinPreview> {
        self.texture_candidate().and_then(|t|self.rigged_join_previews.iter()
            .find(|r|r.audit_id()==id && r.applies_to(t)))
    }
    pub(crate) fn select_joined_weight_input(&self,dir:&Path,key:Option<&str>)->R<Self> {
        if self.completed!=14 || self.weight_candidate().is_some() {
            return Err("Choose the weight source before preparing a candidate in Weight cleanup.".into());
        }
        let _lock=self.guard(dir)?;
        self.verify_texture(dir)?;
        if let Some(id)=key {
            let selected=self.bound_join(id)
                .ok_or("The reviewed join no longer matches the current Character and texture approval.")?;
            selected.verify_registered(dir)?;
        }
        if key==self.joined_weight_audit() {return Ok(self.clone());}
        let mut next=self.clone();
        next.weights.joined_input=key.map(str::to_owned);
        next.save(dir)?;
        Ok(next)
    }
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
            self.weights.joined_input = None;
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
        if self.rigged_join_previews.iter().map(|r|r.audit_id()).collect::<std::collections::BTreeSet<_>>().len()
            !=self.rigged_join_previews.len() {
            return Err("Ambiguous rigged join approval history.".into());
        }
        if let Some(id)=self.joined_weight_audit()
            && (self.completed<14 || self.bound_join(id).is_none()) {
            return Err("The selected joined input is not tied to the approved texture master.".into());
        }
        if let Some(c) = self.weight_candidate()
            && self.texture_candidate().is_none_or(|t| {
                let expected_model=self.joined_weight_audit().and_then(|id|self.bound_join(id))
                    .map_or(&t.model,|r|r.editable());
                expected_model.sha256 != c.source
                    || c.join_audit.as_deref()!=self.joined_weight_audit()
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
        let join=self.joined_weight_audit().map(|id|self.bound_join(id)
            .ok_or("The selected join was detached from the texture master.")).transpose()?;
        if let Some(r)=join { r.verify_registered(dir)?; }
        let source=join.map_or(&texture.model, |r|r.editable());
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-weights-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        fs::write(work.join(SCRIPT), TOOL).map_err(err)?;
        let input = work.join("approved-textures.blend");
        copy_checked(&source.path(dir), &input, source)?;
        let mut req = json!({"input":input,"inputHash":source.sha256,"cap":LIMIT,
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
            if !valid_digest(digest) || digest == source.sha256 || applied_count == 0 {
                return Err("Weight operation did not create an actual edited candidate.".into());
            }
            output = Some(json!({"path":path,"hash":digest}));
            req["outputHash"] = json!(digest);
        } else {
            req["output"] = json!(input);
            req["outputHash"] = json!(source.sha256);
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
        if audit["sourceHash"] != source.sha256 || audit["outputHash"] != req["outputHash"]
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
        if let Some(r)=join { r.verify_registered(dir)?; }
        for a in [source, &texture.report, &rig.proof] {
            check_artifact(dir, a)?;
        }
        let model = if let Some(row) = &output {
            store_output(dir, &work, row, "blend")?
        } else {
            source.clone()
        };
        store_bytes(dir, &preview, &scene.bytes)?;
        let mut final_proof = audit;
        final_proof["inputTextureAuditSha256"] = json!(texture.report.sha256);
        final_proof["inputRigAuditSha256"] = json!(rig.proof.sha256);
        if let Some(key)=self.joined_weight_audit() {
            final_proof["inputJoinAuditSha256"]=json!(key);
        }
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
            source: source.sha256.clone(),
            texture_audit: texture.report.sha256.clone(),
            join_audit:self.joined_weight_audit().map(str::to_owned),
            transfer_donor: None,
            local_edit: false,
        };
        next.weights.current = Some(next.weights.versions.len());
        next.weights.versions.push(candidate);
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn verify_weights(&self, dir: &Path) -> R<()> {
        self.verify_weights_inner(dir,None)
    }
    pub(super) fn verify_weights_for_missing_preview(&self,dir:&Path,missing:&Artifact)->R<()> {
        let weight=self.weight_candidate().ok_or("No active Weight cleanup candidate.")?;
        if &weight.preview!=missing || !weight.has_unjoined_rest_preview() {
            return Err("Cannot exempt anything but the exact separate unjoined Weight preview.".into());
        }
        match fs::symlink_metadata(missing.path(dir)) {
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>(),
            _=>return Err("The exact Weight preview must be wholly missing.".into()),
        }
        self.verify_weights_inner(dir,Some(missing))
    }
    fn verify_weights_inner(&self, dir: &Path, missing:Option<&Artifact>) -> R<()> {
        self.verify_texture(dir)?;
        let w = self
            .weight_candidate()
            .ok_or("Create or audit a four-influence weight candidate before approval.")?;
        for a in w.artifacts() {
            if missing.is_some_and(|pin|std::ptr::eq(a,&w.preview) && pin==a) {continue;}
            check_artifact(dir, a)?;
        }
        if let Some(key)=&w.join_audit {
            let join=self.bound_join(key).ok_or("The weight candidate lost its exact joined rig receipt.")?;
            join.verify_registered(dir)?;
            let rig=self.returned_rig().ok_or("The join lost its original rig audit.")?;
            check_artifact(dir,&rig.proof)?;
            let audit=json_read(&w.report.path(dir),2*1024*1024)?;
            if audit["inputJoinAuditSha256"]!=*key || audit["sourceHash"]!=w.source
                || audit["inputTextureAuditSha256"]!=w.texture_audit || audit["inputRigAuditSha256"]!=rig.proof.sha256
                || audit["outputHash"]!=w.model.sha256 || audit["previewHash"]!=w.preview.sha256
                || audit["beforeMax"]!=w.before_max || audit["afterMax"]!=w.after_max
                || audit["changedVertices"]!=w.changed_vertices || audit["vertices"]!=w.vertices
                || audit["previewIsRestPose"]!=true || audit["exactWeightRowsVerified"]!=true
                || audit["nonWeightStatePreserved"]!=true || audit["deformationQualityVerified"]!=false {
                return Err("The weight audit does not match the selected joined rig and candidate.".into());
            }
        }
        if w.local_edit {
            let rig=self.returned_rig().ok_or("The local edit lost its approved source rig.")?;
            let audit=json_read(&w.report.path(dir),2*1024*1024)?;
            if audit["sourceHash"]!=w.source || audit["outputHash"]!=w.model.sha256
                || audit["previewHash"]!=w.preview.sha256 || audit["weightMode"]!="local-edit"
                || audit["inputTextureAuditSha256"]!=w.texture_audit || audit["inputRigAuditSha256"]!=rig.proof.sha256
                || audit["changedVertices"]!=w.changed_vertices || audit["exactWeightRowsVerified"]!=true
                || audit["deformationQualityVerified"]!=false {
                return Err("The saved local-edit proof does not match the selected candidate.".into());
            }
        }
        if let Some(sha)=&w.transfer_donor {
            let rig=self.returned_rig().filter(|r|&r.model.sha256==sha)
                .ok_or("The transfer no longer belongs to this exact native donor rig.")?;
            check_artifact(dir,&rig.model)?;
            let audit=json_read(&w.report.path(dir),2*1024*1024)?;
            if audit["sourceHash"]!=w.source || audit["donorHash"]!=*sha
                || audit["outputHash"]!=w.model.sha256 || audit["previewHash"]!=w.preview.sha256
                || audit["weightMode"]!="guarded-transfer" || audit["deformationQualityVerified"]!=false {
                return Err("The saved transfer evidence does not match this reviewed candidate.".into());
            }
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

#[cfg(test)]
mod guarded_transfer_acceptance {
    use super::*;
    use std::ffi::OsStr;
    use std::time::Duration;

    #[test]
    #[ignore = "reopens a real portable rig fixture and verifies a distinct actual Stage 15 candidate in Blender 5.3"]
    fn managed_stage15_weight_transfer_keeps_accepted_master_and_exact_other_rows() {
        check_managed_weight_decision(false);
    }

    #[test]
    #[ignore = "real Blender Stage 15 explicit weight rows through the native project route"]
    fn managed_stage15_local_weight_rows_are_exact_and_stay_pending() {
        check_managed_weight_decision(true);
    }

    fn stdio_weight_stage(root:&Path,character:&str,tool:&str,arguments:Value)->Option<(Value,Value)> {
        let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY")?;
            use std::io::Write;
            use std::process::{Command,Stdio};
            let mut child=Command::new(bin).arg("--project-mcp").arg(root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let frames=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":"guided_workflow_get","arguments":{"id":character}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                    "name":tool,"arguments":arguments}}),
            ];
            let mut input=child.stdin.take().unwrap();
            for frame in frames { writeln!(input,"{frame}").unwrap(); }
            drop(input);
            let result=child.wait_with_output().unwrap();
            assert!(result.status.success());
            let replies=String::from_utf8(result.stdout).unwrap().lines()
                .map(|line|serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>();
            assert_eq!(replies.len(),3);
            let payload=|index:usize|serde_json::from_str::<Value>(
                replies[index]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let discovery=payload(1);
        let staged=payload(2);
        assert_eq!(discovery["ok"],true,"{discovery}");
        assert_eq!(staged["ok"],true,"{staged}");
        Some((discovery["data"].clone(),staged["data"].clone()))
    }

    fn check_managed_weight_decision(local_edit:bool) {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").expect("approved test fixture backup"));
        let tmp=tempfile::tempdir().unwrap();
        let work=tmp.path().canonicalize().unwrap();
        let library=crate::projects::Library::at(work.join("private-app"));
        let project=library.restore(&seed).unwrap();
        let catalog=crate::characters::Catalog::open(&project.root).unwrap();
        let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
        let dir=card.path(&project.root);
        let source=card.references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
        let review=Route::open(&dir).unwrap().reopen(&dir,12).unwrap();
        let exported=review.rig_source().unwrap().mesh.path(&dir);
        let out=work.join("synthetic-return");fs::create_dir(&out).unwrap();
        let script=include_str!("../../tools/fixture_rig_return.py");
        let marker="    if multi:\n        subset =";
        assert_eq!(script.matches(marker).count(),1);
        let script=script.replace(marker,concat!(
            "    if obj.name == 'Atelier_upper_body':\n",
            "        vg.add([1], 0.75, 'REPLACE')\n",
            "        obj.vertex_groups.new(name='QA_Head').add([1], 0.25, 'REPLACE')\n",
            "    if multi:\n        subset ="
        ));
        fs::write(work.join("owned-transfer-qa.py"),script).unwrap();
        let mut args=["--background","--factory-startup","--disable-autoexec","--python-exit-code","2","--python","owned-transfer-qa.py","--"].map(OsStr::new).to_vec();
        args.extend([exported.as_os_str(),out.as_os_str()]);
        run_blender(&work,&args,"synthetic-transfer-return.log",Duration::from_secs(65)).unwrap();
        let taken=review.capture_rig_return(&dir,&out.join("offline-rig-return.fbx")).unwrap();
        let restored=taken.verify_staged_rig(&dir,&taken.staged_rig_fbx().unwrap().sha256).unwrap()
            .advance(&dir,&source).unwrap();
        let scanned=restored.repair_texture(&dir,None).unwrap().scan_textures(&dir).unwrap();
        let i=scanned.texture_targets().unwrap().iter()
            .position(|t|t.material=="OfflineTexture_head" && t.channel=="base-color").unwrap();
        let png=work.join("isolated-accepted-color.png");
        image::RgbImage::from_pixel(16,16,image::Rgb([203,66,31])).save(&png).unwrap();
        let ready=scanned.repair_texture(&dir,Some((i,&png))).unwrap().advance(&dir,&source).unwrap();
        assert_eq!(ready.completed,14);
        let target=ready.texture_candidate().unwrap().model.clone();
        let donor=ready.returned_rig().unwrap().model.clone();
        assert_ne!(target.sha256,donor.sha256);
        fs::write(work.join("probe-transfer-topology.py"),r#"
import bpy, hashlib, json, pathlib, struct, sys
source, output=sys.argv[sys.argv.index("--")+1:]
bpy.ops.wm.open_mainfile(filepath=source,load_ui=False)
m=bpy.data.objects["Atelier_upper_body"].data
raw=b"".join(struct.pack("<3d",*v.co) for v in m.vertices)
raw+=b"".join(struct.pack("<2I",*e.vertices) for e in m.edges)
raw+=b"".join(struct.pack("<I",i) for p in m.polygons for i in p.vertices)
raw+=b"".join(struct.pack("<I",i) for p in m.polygons for i in p.loop_indices)
pathlib.Path(output).write_text(json.dumps({"sha":hashlib.sha256(raw).hexdigest(),"vertices":len(m.vertices)}))
"#).unwrap();
        let proof=work.join("topology-qa.json");
        let target_path=target.path(&dir);
        let mut probe=["--background","--factory-startup","--disable-autoexec","--python-exit-code","2","--python","probe-transfer-topology.py","--"].map(OsStr::new).to_vec();
        probe.extend([target_path.as_os_str(),proof.as_os_str()]);
        run_blender(&work,&probe,"probe-topology.log",Duration::from_secs(45)).unwrap();
        let topology=json_read(&proof,4096).unwrap();
        assert_eq!(topology["vertices"],3);
        if local_edit {
            let explicit=|weights:Value| json!({
                "projectId":project.info.id,"characterId":card.id,"expectedRevision":ready.revision,
                "targetSha":target.sha256,"targetVertexCount":3,"topologySha":topology["sha"],
                "object":"Atelier_upper_body","allowedGroups":["QA_Spine","QA_Head"],
                "rows":[{"vertex":0,"weights":weights}]
            });
            let call=|weights|serde_json::from_value::<super::super::WeightRepairMcp>(explicit(weights)).unwrap();
            let route_path=dir.join(INDEX);
            let initial=fs::read(&route_path).unwrap();
            for invalid in [json!({"QA_Spine":1}),json!({"QA_Head":1,"QA_Spine":0}),json!({"Elsewhere":1})] {
                assert!(prepare_local_weight_edit(&project.root,&project.info.id,call(invalid)).is_err());
                assert_eq!(fs::read(&route_path).unwrap(),initial);
            }
            let values=json!({"QA_Spine":0.25,"QA_Head":0.75});
            let answer=if let Some((discovery,staged))=stdio_weight_stage(
                &project.root,&card.id,"blender_weight_repair",explicit(values.clone())
            ) {
                assert_eq!(discovery["weightRepairPrepare"]["commonArguments"]["targetSha"],target.sha256);
                staged
            } else {
                prepare_local_weight_edit(&project.root,&project.info.id,call(values)).unwrap()
            };
            assert_eq!(answer["status"],"pending-review");
            assert_eq!(answer["changedVertices"],1);
            assert_eq!(answer["stageAdvanced"],false);
            let pending=Route::open(&dir).unwrap();
            assert_eq!(pending.completed,14);
            assert_eq!(pending.texture_candidate().unwrap().model,target);
            assert_eq!(pending.returned_rig().unwrap().model,donor);
            assert_eq!(digest(&fs::read(target.path(&dir)).unwrap()),target.sha256);
            assert_eq!(pending.advance(&dir,&source).unwrap().completed,15);
            return;
        }
        let arguments=|project_id:&str,rev:u64,distance:f64| json!({"projectId":project_id,"characterId":card.id,"expectedRevision":rev,
                "targetSha":target.sha256,"donorSha":donor.sha256,"targetObject":"Atelier_upper_body",
                "donorObject":"Atelier_head","targetVertexCount":3,
                "topologySha":topology["sha"],
                "groups":[{"donorGroup":"QA_Head","targetGroup":"QA_Head"}],
                "selection":[{"vertex":0,"allowGroups":["QA_Head"]}],"maximumDistance":distance});
        let call=|project_id,rev,distance| serde_json::from_value::<super::super::WeightTransferMcp>(arguments(project_id,rev,distance)).unwrap();
        let base_route=fs::read(dir.join(INDEX)).unwrap();
        assert!(prepare_weight_transfer(&project.root,&project.info.id,call("project-no-owner",ready.revision,0.25)).is_err());
        assert!(prepare_weight_transfer(&project.root,&project.info.id,call(&project.info.id,ready.revision+1,0.25)).is_err());
        assert!(prepare_weight_transfer(&project.root,&project.info.id,call(&project.info.id,ready.revision,0.001)).is_err());
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(),base_route);
        let answer=if let Some((discovery,staged))=stdio_weight_stage(
            &project.root,&card.id,"blender_weight_transfer",arguments(&project.info.id,ready.revision,0.25)
        ) {
            assert_eq!(discovery["weightTransferPrepare"]["commonArguments"]["targetSha"],target.sha256);
            assert_eq!(discovery["weightTransferPrepare"]["commonArguments"]["donorSha"],donor.sha256);
            staged
        } else {
            prepare_weight_transfer(&project.root,&project.info.id,call(&project.info.id,ready.revision,0.25)).unwrap()
        };
        assert_eq!(answer["status"],"pending-review");
        assert_eq!(answer["stageAdvanced"],false);
        assert_eq!(answer["deformationQualityVerified"],false);
        assert_eq!(answer["changedVertices"],1);
        let check=Route::open(&dir).unwrap();
        check.verify_weights(&dir).unwrap();
        assert_eq!(check.completed,14);
        assert_eq!(check.texture_candidate().unwrap().model,target);
        assert_eq!(check.returned_rig().unwrap().model,donor);
        assert_eq!(digest(&fs::read(target.path(&dir)).unwrap()),target.sha256);
        assert_eq!(digest(&fs::read(donor.path(&dir)).unwrap()),donor.sha256);
        assert_eq!(check.advance(&dir,&source).unwrap().completed,15);
    }
}


#[test]
fn weight_preview_requires_exact_audited_preview_and_rig_binding(){
    let marker=|letter:char,extension:&str|Artifact {
        sha256:letter.to_string().repeat(64), original:format!("example.{extension}"),
        extension:extension.into(),bytes:12,triangles:(extension=="glb").then_some(1),
    };
    let candidate=WeightCandidate{
        model:marker('a',"blend"),preview:marker('b',"glb"),report:marker('c',"json"),
        changed_vertices:0,vertices:5,before_max:4,after_max:4,source:"d".repeat(64),
        texture_audit:"e".repeat(64),join_audit:None,transfer_donor:None,local_edit:false,
    };
    let rig="f".repeat(64);
    let record=json!({"outputHash":candidate.model.sha256,"previewHash":candidate.preview.sha256,
        "sourceHash":candidate.source,"inputTextureAuditSha256":candidate.texture_audit,"inputRigAuditSha256":rig,
        "vertices":5,"afterMax":4,"previewIsRestPose":true,"exactWeightRowsVerified":true,
        "deformationQualityVerified":false});
    candidate.check_preview_audit_binding(&record,&rig).unwrap();
    for field in ["outputHash","previewHash","sourceHash","inputTextureAuditSha256","inputRigAuditSha256",
                  "vertices","afterMax","previewIsRestPose","exactWeightRowsVerified","deformationQualityVerified"]{
        let mut wrong=record.clone();
        wrong[field]=Value::Null;
        assert!(candidate.check_preview_audit_binding(&wrong,&rig).is_err(),"unexpected acceptance: {field}");
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct WeightReauditMcp {
    project_id: String,
    id: String,
    expected_revision: u64,
    step_key: String,
    expected_weight_model_sha256: String,
    expected_weight_audit_sha256: String,
    expected_preview_sha256: String,
}

impl Route {
    fn weight_reaudit_source(&self)->Option<(&Artifact,Option<&super::rigged_join::CharacterJoinPreview>)> {
        let w=self.weight_candidate()?;
        if self.completed!=14 || w.transfer_donor.is_some() || w.local_edit
            || w.join_audit.as_deref()!=self.joined_weight_audit() { return None; }
        let (source,join)=match w.join_audit.as_deref(){
            Some(key)=>{let join=self.bound_join(key)?;(join.editable(),Some(join))},
            None=>(&self.texture_candidate()?.model,None),
        };
        (source.sha256==w.source).then_some((source,join))
    }

    pub(crate) fn saved_weight_reaudit_pins(&self)->Option<(&Artifact,&Artifact,&Artifact)> {
        self.weight_reaudit_source()?;
        let w=self.weight_candidate()?;
        Some((&w.model,&w.report,&w.preview))
    }
}

pub(crate) fn reaudit_weight_candidate(root:&Path,project:&str,req:WeightReauditMcp)->R<Value> {
    if req.project_id!=project || req.step_key!="weight-cleanup" {
        return Err("Choose the exact project and Weight cleanup step.".into());
    }
    let scope=super::rig::RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (references,route)=scope.load()?;
    let (model,report,preview)=route.saved_weight_reaudit_pins().ok_or(
        "Choose the current deterministic Weight cleanup candidate.")?;
    if model.sha256!=req.expected_weight_model_sha256 || report.sha256!=req.expected_weight_audit_sha256
        || preview.sha256!=req.expected_preview_sha256 {
        return Err("The exact Weight model, audit or preview changed.".into());
    }
    let (source,join)=route.weight_reaudit_source().ok_or("No exact Weight cleanup input.")?;
    let rig=route.returned_rig().ok_or("No approved input rig.")?;
    let weight=route.weight_candidate().ok_or("No active Weight cleanup candidate.")?;
    let folder=root.join("characters").join(&req.id);
    route.verify_weights(&folder)?;
    if report.bytes>2*1024*1024 {return Err("The registered Weight audit exceeds its read limit.".into());}
    let mut body=Vec::new();
    let report_stamp=scope.verify(report,&mut body,"saved Weight audit")?;
    let stored:Value=serde_json::from_slice(&body).map_err(|_|"Invalid saved Weight audit.")?;
    weight.check_preview_audit_binding(&stored,&rig.proof.sha256)?;
    let mut stamps=Vec::new();
    if let Some(binding)=join {
        if stored["inputJoinAuditSha256"]!=binding.audit_id()
            || binding.summary().1!=rig.bones || binding.summary().2!=rig.triangles {
            return Err("The exact joined-Weight lineage does not match the approved rig.".into());
        }
        for member in binding.artifacts() {
            stamps.push((member,scope.verify(member,io::sink(),"saved Weight join member")?));
        }
    } else if stored.get("inputJoinAuditSha256").is_some() {
        return Err("An unjoined Weight proof cannot belong to a joined input.".into());
    }
    let preview_stamp=scope.verify(preview,io::sink(),"saved Weight rest preview")?;
    let temp=tempfile::Builder::new().prefix("af-weight-reaudit-").tempdir().map_err(err)?;
    let work=temp.path().canonicalize().map_err(err)?;
    setup_polish(&work)?;
    fs::write(work.join(SCRIPT),TOOL).map_err(err)?;
    let input=work.join("source.blend");
    let copy=|artifact:&Artifact,path:&Path|{
        let mut f=fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(err)?;
        let stamp=scope.verify(artifact,&mut f,"exact Weight audit BLEND")?;
        f.sync_all().map_err(err)?;
        Ok::<_,String>(stamp)
    };
    let source_stamp=copy(source,&input)?;
    let cap=source.sha256!=model.sha256;
    let (output,model_stamp)=if cap {
        let path=work.join("candidate.blend");
        let stamp=copy(model,&path)?;
        (path,stamp)
    } else {
        (input.clone(),scope.verify(model,io::sink(),"unchanged Weight BLEND")?)
    };
    let scratch_preview=work.join("outputs").join("reaudit.glb");
    let fresh=polish_request(&work,SCRIPT,"audit",&json!({"input":input,"inputHash":source.sha256,
        "output":output,"outputHash":model.sha256,"choice":if cap {"cap"} else {"keep"},
        "cap":LIMIT,"preview":scratch_preview}))
        .map_err(|_|"Blender could not independently verify this exact Weight candidate. No project files changed.")?;
    if fresh["exactWeightRowsVerified"]!=true || fresh["nonWeightStatePreserved"]!=true
        || fresh["untouchedRowsPreserved"]!=true || fresh["previewIsRestPose"]!=true
        || fresh["deformationQualityVerified"]!=false
        || fresh["triangles"]!=rig.triangles || fresh["bones"]!=rig.bones
        || !fresh.as_object().is_some_and(|fields|fields.iter().all(|(key,value)|
            key=="blenderVersion" || stored.get(key)==Some(value))) {
        return Err("Fresh Weight evidence differs from the registered candidate. Nothing was changed.".into());
    }
    let scene=glb::load_stream(scratch_preview.clone(),marked(&scratch_preview)?,None)?;
    if !preview.matches(&scene.bytes) || scene.triangles!=rig.triangles || scene.bones!=rig.bones {
        return Err("The fresh rest preview is not byte-identical to the registered Weight preview.".into());
    }
    route.verify_weights(&folder)?;
    stamps.extend([(source,source_stamp),(model,model_stamp),(report,report_stamp),(preview,preview_stamp)]);
    scope.recheck(&references,&route,&stamps)?;
    Ok(json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "artifactId":model.sha256,"auditSha256":report.sha256,"previewSha256":preview.sha256,
        "inputJoinAuditSha256":join.map(|binding|binding.audit_id()),
        "blenderRan":true,"exactWeightRowsVerified":true,"nonWeightStatePreserved":true,
        "untouchedRowsPreserved":true,"restPreviewMatches":true,"projectFilesChanged":false,
        "stageAdvanced":false,"approvalChanged":false,"deformationQualityVerified":false}))
}

#[test]
#[ignore = "runs fresh Blender against the genuine portable Weight cleanup candidate"]
fn exact_saved_weight_candidate_is_reaudited_without_changing_project_files() {
    assert_exact_weight_reaudit("AETHERFLOW_STAGE15_WEIGHT_RETRY_BACKUP",false);
}

#[test]
#[ignore = "runs fresh Blender against the genuine joined portable Weight cleanup candidate"]
fn exact_saved_joined_weight_candidate_is_reaudited_without_changing_project_files() {
    assert_exact_weight_reaudit("AETHERFLOW_STAGE15_JOINED_WEIGHT_BACKUP",true);
}

#[cfg(test)]
fn assert_exact_weight_reaudit(fixture:&str,joined:bool) {
    use std::{io::Write,process::{Command,Stdio}};
    let seed=PathBuf::from(std::env::var_os(fixture).unwrap());
    let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").unwrap();
    let temp=tempfile::tempdir().unwrap();
    let project=crate::projects::Library::at(temp.path().join("library")).restore(&seed).unwrap();
    let catalog=crate::characters::Catalog::open(&project.root).unwrap();
    let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
    let folder=card.path(&project.root);
    let route=Route::open(&folder).unwrap();
    let (model,proof,preview)=route.saved_weight_reaudit_pins().unwrap();
    let (source,join)=route.weight_reaudit_source().unwrap();
    assert_eq!(join.is_some(),joined);
    if let Some(receipt)=join {
        assert!(receipt.summary().0>=2);
        assert_ne!(source.sha256,route.texture_candidate().unwrap().model.sha256);
        let saved=route.weight_candidate().unwrap();
        assert_eq!((saved.before_max,saved.after_max),(6,4));
        let one=route.verify_rigged_join_preview(&folder,receipt.audit_id()).unwrap();
        assert_eq!(one.nodes.len(),1);
    }
    let snapshot=|| {
        // The command must not rewrite any existing file, add a candidate, or emit an audit.
        fn collect(root:&Path,dir:&Path,map:&mut std::collections::BTreeMap<PathBuf,String>) {
            for e in fs::read_dir(dir).unwrap(){
                let e=e.unwrap();let p=e.path();
                if p.is_dir(){collect(root,&p,map);}
                else {map.insert(p.strip_prefix(root).unwrap().to_owned(),digest(&fs::read(&p).unwrap()));}
            }
        }
        let mut files=std::collections::BTreeMap::new();
        collect(&project.root,&project.root,&mut files);
        files
    };
    let args=json!({"projectId":project.info.id,"id":card.id,"stepKey":"weight-cleanup",
        "expectedRevision":route.revision,"expectedWeightModelSha256":model.sha256,
        "expectedWeightAuditSha256":proof.sha256,"expectedPreviewSha256":preview.sha256});
    let exchange=|calls:Vec<Value>|{
        let mut child=Command::new(&bin).arg("--project-mcp").arg(&project.root)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut pipe=child.stdin.take().unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        for (n,params) in calls.into_iter().enumerate(){
            writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":2+n,"method":"tools/call","params":params})).unwrap();
        }
        drop(pipe);
        let result=child.wait_with_output().unwrap();assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().lines().skip(1).map(|line|{
            let v:Value=serde_json::from_str(line).unwrap();
            serde_json::from_str::<Value>(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        }).collect::<Vec<_>>()
    };
    let validate=|arguments:Value|json!({"name":"guided_validate","arguments":arguments});
    let mut stale=args.clone();stale["expectedRevision"]=json!(route.revision+1);
    let mut decoy=args.clone();decoy["expectedWeightModelSha256"]=json!(route.texture_candidate().unwrap().model.sha256);
    let before=snapshot();
    let reply=exchange(vec![json!({"name":"guided_workflow_get","arguments":{"id":card.id}}),
        validate(stale),validate(decoy),validate(args.clone())]);
    assert_eq!(reply[0]["data"]["savedWeightReaudit"]["arguments"],args);
    assert_eq!(reply[1]["ok"],false,"{:?}",reply[1]);
    assert_eq!(reply[2]["ok"],false,"{:?}",reply[2]);
    let success=&reply[3]["data"];
    assert_eq!(success["blenderRan"],true,"{:?}",reply[3]);
    assert_eq!(success["restPreviewMatches"],true);
    assert_eq!(success["projectFilesChanged"],false);
    assert_eq!(success["deformationQualityVerified"],false);
    assert_eq!(snapshot(),before);
    assert_eq!(success["inputJoinAuditSha256"],json!(join.map(|r|r.audit_id())));
    if let Some(receipt)=join {
        let join_path=receipt.preview_artifact().path(&folder);
        let valid=fs::read(&join_path).unwrap();
        let mut damaged=valid.clone(); damaged[12]^=1;
        fs::write(&join_path,damaged).unwrap();
        let damaged_before=snapshot();
        assert_eq!(exchange(vec![validate(args.clone())])[0]["ok"],false);
        assert_eq!(snapshot(),damaged_before);
        fs::write(join_path,valid).unwrap();
        assert_eq!(snapshot(),before);
    }
    let path=preview.path(&folder);
    let mut broken=fs::read(&path).unwrap();
    broken[12]^=1;
    fs::write(&path,&broken).unwrap();
    let broken_before=snapshot();
    let failed=exchange(vec![validate(args.clone())]);
    assert_eq!(failed[0]["ok"],false);
    assert_eq!(snapshot(),broken_before);
    fs::remove_file(&path).unwrap();
    let missing_before=snapshot();
    assert_eq!(exchange(vec![validate(args)])[0]["ok"],false);
    assert_eq!(snapshot(),missing_before);
}
