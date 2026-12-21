//! Verified character delivery. File creation and final human approval are separate.
use super::{
    groups::*,
    polish::{polish_request, setup_polish},
    *,
};
use serde_json::{Value, json};

mod registry;
pub(crate) use registry::{INDEX as FINAL_DELIVERY_INDEX, FinalDelivery, final_deliveries, final_delivery_backup};

const SCRIPT: &str = "stage16_final.py";
const MAX_REVISIONS: usize = 12;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PrepareFinalRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_master_sha256: String,
}

pub(crate) fn prepare_final_candidate(
    root: &Path,
    project: &str,
    req: PrepareFinalRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let scope = super::rig::RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (refs, before) = scope.load()?;
    if before.completed != 15 || before.final_candidate().is_some() {
        return Err(
            "Use Final export with approved weights and no current final candidate.".into(),
        );
    }
    let weights = before
        .weight_candidate()
        .ok_or("Missing approved weights.")?;
    if weights.model.sha256 != req.expected_master_sha256 {
        return Err("Select the exact approved weight master SHA-256.".into());
    }
    let dir = root.join("characters").join(&req.id);
    let next = before.prepare_final_checked(&dir, || scope.recheck(&refs, &before, &[]))?;
    let candidate = next
        .final_candidate()
        .ok_or("The final candidate was not saved.")?;
    Ok(json!({
        "projectId":project,"id":req.id,"status":"pending-review","workflowRevision":next.revision,
        "completed":next.completed,"candidateArtifactId":candidate.glb.sha256,
        "masterSha256":candidate.master,"auditSha256":candidate.report.sha256,
        "triangles":candidate.triangles,"bones":candidate.bones,
        "checkedClips":candidate.checked_clips,"sampledFrames":candidate.sampled_frames,
        "reviewApproved":false,"unityImportVerified":false
    }))
}

#[cfg(test)]
#[test]
fn scoped_final_prepare_does_not_run_on_an_unapproved_route() {
    let temp = tempfile::tempdir().unwrap();
    let lib = crate::projects::Library::at(temp.path().join("projects"));
    let project = lib.create("Final scope").unwrap();
    let catalog = crate::characters::Catalog::default()
        .create(&project.root, "Aster")
        .unwrap();
    let id = catalog.active.unwrap();
    let request = |project_id| PrepareFinalRequest {
        project_id,
        id: id.clone(),
        expected_revision: 0,
        expected_master_sha256: "a".repeat(64),
    };
    assert!(
        prepare_final_candidate(
            &project.root,
            &project.info.id,
            request("project-foreignScope".into())
        )
        .unwrap_err()
        .contains("does not match")
    );
    assert!(
        prepare_final_candidate(
            &project.root,
            &project.info.id,
            request(project.info.id.clone())
        )
        .unwrap_err()
        .contains("approved weights")
    );
    assert!(
        !project
            .root
            .join("characters")
            .join(&id)
            .join(INDEX)
            .exists()
    );
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FinalState {
    versions: Vec<FinalCandidate>,
    current: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCandidate {
    pub glb: Artifact,
    pub report: Artifact,
    pub triangles: usize,
    pub bones: usize,
    pub checked_clips: usize,
    pub sampled_frames: usize,
    master: String,
    weight_audit: String,
}
impl FinalCandidate {
    fn valid(&self) -> bool {
        artifact_shape(&self.glb, "glb")
            && artifact_shape(&self.report, "json")
            && valid_digest(&self.master)
            && valid_digest(&self.weight_audit)
            && self.triangles > 0
            && self.bones > 0
            && (self.checked_clips == 0) == (self.sampled_frames == 0)
            && self.sampled_frames >= self.checked_clips
    }
    fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.glb, &self.report].into_iter()
    }
}

impl Route {
    pub fn final_candidate(&self) -> Option<&FinalCandidate> {
        self.delivery
            .current
            .and_then(|i| self.delivery.versions.get(i))
    }
    pub(super) fn final_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.delivery
            .versions
            .iter()
            .flat_map(FinalCandidate::artifacts)
    }
    pub(super) fn validate_final(&self) -> R<()> {
        let d = &self.delivery;
        if d.versions.len() > MAX_REVISIONS
            || d.versions.iter().any(|v| !v.valid())
            || d.current.is_some() && self.final_candidate().is_none()
            || self.completed < 15 && d.current.is_some()
            || self.completed > 15 && d.current.is_none()
        {
            return Err("Invalid final export history or approval.".into());
        }
        if let Some(c) = self.final_candidate()
            && (self
                .weight_candidate()
                .is_none_or(|w| w.model.sha256 != c.master || w.report.sha256 != c.weight_audit)
                || self
                    .returned_rig()
                    .is_none_or(|r| r.bones != c.bones || r.triangles != c.triangles))
        {
            return Err("Final candidate belongs to a different weight approval.".into());
        }
        Ok(())
    }
    pub(super) fn reopen_final(&mut self, phase: usize) {
        if phase <= 15 {
            self.delivery.current = None;
        }
    }

    pub fn prepare_final(&self, dir: &Path) -> R<Self> {
        self.prepare_final_checked(dir, || Ok(()))
    }

    fn prepare_final_checked(&self, dir: &Path, recheck_scope: impl FnOnce() -> R<()>) -> R<Self> {
        if self.completed != 15 {
            return Err("Open Final export after approving weight cleanup.".into());
        }
        if self.delivery.versions.len() >= MAX_REVISIONS {
            return Err("Final export history is full.".into());
        }
        self.verify_weights(dir)?;
        let w = self.weight_candidate().ok_or("Missing approved weights.")?;
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-final-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        setup_final_worker(&work)?;
        let source = work.join("approved-weight-master.blend");
        copy_checked(&w.model.path(dir), &source, &w.model)?;
        let output = work.join("outputs").join("character.glb");
        let mut req = json!({"input":source,"inputHash":w.model.sha256,"output":output});
        let generated = polish_request(&work, SCRIPT, "generate-final", &req)?;
        let hash = text(&generated, "outputHash")?;
        if !valid_digest(hash)
            || generated["manifest"]["outputHash"] != hash
            || generated["manifest"]["outputReopened"] != true
            || generated["manifest"]["unpackedImageDependencies"]
                .as_array()
                .is_none_or(|a| !a.is_empty())
        {
            return Err("GLB generation did not return a self-contained, reopened model.".into());
        }
        req["outputHash"] = json!(hash);
        let mut proof = polish_request(&work, SCRIPT, "verify-final", &req)?;
        let audit = &proof["audit"];
        let detail = &audit["details"];
        let motion = &detail["animationVerification"];
        let checked_clips = motion["sampledActions"]
            .as_u64()
            .ok_or("Missing clip count.")? as usize;
        let sampled_frames = motion["sampledFrames"]
            .as_u64()
            .ok_or("Missing frame count.")? as usize;
        if proof["outputHash"] != hash
            || audit["inputHashes"] != json!([w.model.sha256])
            || audit["modelHash"] != hash
            || audit["outputHash"] != hash
            || audit["checkKey"] != "final-export-valid"
            || audit["ok"] != true
            || detail["profile"] != "rigged-unity"
            || detail["deliveryDecision"] != "accepted"
            || detail["matchesAcceptedMaster"] != true
            || detail["fullMaterialEquivalence"] != true
            || detail["materialChannelVerification"]["allUsedMaterialsEquivalent"] != true
            || detail["triangleCorrespondence"] != rig.triangles
            || detail["boneCount"] != rig.bones
            || detail["skinBindingVerification"]["verifiedSkinCount"]
                .as_u64()
                .unwrap_or(0)
                == 0
            || detail["actionNames"]
                .as_array()
                .is_none_or(|a| a.len() != checked_clips)
            || (checked_clips == 0) != (sampled_frames == 0)
            || sampled_frames < checked_clips
        {
            return Err("The independent final audit did not confirm geometry, skin, actions and materials.".into());
        }
        let portable = work.join("outputs").join("character-source.blend");
        copy_checked(&source, &portable, &w.model)?;
        let editable = polish_request(
            &work,
            SCRIPT,
            "verify-editable",
            &json!({
                "input":source,"output":portable,"inputHash":w.model.sha256
            }),
        )?;
        if editable["outputHash"] != w.model.sha256
            || editable["reopened"] != true
            || editable["triangles"] != rig.triangles
            || editable["bones"] != rig.bones
        {
            return Err(
                "The separately reopened editable master did not match the approved source.".into(),
            );
        }
        let scene = glb::load_stream(output.clone(), marked(&output)?, None)?;
        if scene.triangles != rig.triangles
            || scene.bones != rig.bones
            || digest(&scene.bytes) != hash
        {
            return Err("Native viewer cannot reopen the exact independently audited GLB.".into());
        }
        let _lock = self.guard(dir)?;
        recheck_scope()?;
        check_artifact(dir, &w.model)?;
        check_artifact(dir, &w.report)?;
        let glb = store_output(dir, &work, &json!({"path":output,"hash":hash}), "glb")?;
        proof["editableSource"] = editable;
        proof["approvedWeightAuditSHA256"] = json!(w.report.sha256);
        proof["unityImportVerified"] = json!(false);
        if let Some(policy) =
            proof["audit"]["details"]["weightEquivalence"]["exportPolicy"].as_object_mut()
        {
            policy.remove("sourceModule"); // machine-local path is not a deliverable
        }
        let report = store_json(dir, "final-validation-report.json", &proof)?;
        let mut next = self.clone();
        next.delivery.current = Some(next.delivery.versions.len());
        next.delivery.versions.push(FinalCandidate {
            glb,
            report,
            master: w.model.sha256.clone(),
            weight_audit: w.report.sha256.clone(),
            triangles: rig.triangles,
            bones: rig.bones,
            checked_clips,
            sampled_frames,
        });
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn verify_final(&self, dir: &Path) -> R<()> {
        self.verify_weights(dir)?;
        let c = self
            .final_candidate()
            .ok_or("Create an independently verified final candidate first.")?;
        for a in c.artifacts() {
            check_artifact(dir, a)?;
        }
        Ok(())
    }
    pub fn export_final(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        if self.completed != 16 {
            return Err("Approve the verified final candidate before exporting it.".into());
        }
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        self.verify_final(dir)?;
        let c = self.final_candidate().unwrap();
        let master = &self.weight_candidate().unwrap().model;
        copy_final_package(&target, dir, [&c.glb, master, &c.report])
    }

    /// The detached delivery registry admits this only for an already issued
    /// receipt. A candidate in history is not proof of approval on its own.
    pub(super) fn registered_package_members(
        &self,
        members: &[Artifact; 3],
    ) -> R<()> {
        let [glb, blend, report] = members;
        if !artifact_shape(glb, "glb")
            || !artifact_shape(blend, "blend")
            || !artifact_shape(report, "json")
            || !self.delivery.versions.iter().any(|c| {
                &c.glb == glb && &c.report == report && c.master == blend.sha256
            })
            || !self.weight_artifacts().any(|master| master == blend)
        {
            return Err("The previously exported model or editable source was not retained.".into());
        }
        Ok(())
    }
}

pub(super) fn copy_final_package(
    target: &Path,
    dir: &Path,
    [glb, master, report]: [&Artifact; 3],
) -> R<PathBuf> {
    let bundle = tempfile::Builder::new()
        .prefix("Character-Final-")
        .tempdir_in(target)
        .map_err(err)?;
    write_final_package(bundle.path(), dir, [glb, master, report])?;
    let p = bundle.keep();
    sync_dir(target);
    Ok(p)
}

fn write_final_package(
    bundle: &Path,
    dir: &Path,
    [glb, master, report]: [&Artifact; 3],
) -> R<()> {
    let mut checked = Vec::new();
    for (name, a) in [
        ("character.glb", glb),
        ("character-source.blend", master),
        ("final-validation-report.json", report),
    ] {
        copy_checked(&a.path(dir), &bundle.join(name), a)?;
        checked.push(json!({"path":name,"sha256":a.sha256,"bytes":a.bytes}));
    }
    write_json(
        &bundle.join("manifest.json"),
        &json!({
            "format":1,"files":checked,"gameCandidate":"character.glb",
            "editableSource":"character-source.blend","unityImportVerified":false,
            "exportEvidence":"Blender reimport and independent glTF checks; not a Unity editor test."
        }),
    )?;
    sync_dir(bundle);
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore="requires stock Blender 5.3 and a generated final morph-alias proof folder"]
fn final_glb_uses_actual_skin_binding_for_morph_mesh_aliases() {
    let input=PathBuf::from(std::env::var_os("AETHERFLOW_QA_FINAL_MORPH_ALIAS").unwrap());
    for altered in [false,true] {
        let temp=tempfile::tempdir().unwrap();
        let work=temp.path().canonicalize().unwrap();
        setup_polish(&work).unwrap();
        for (name,code) in [
            (SCRIPT,include_str!("stage16_final.py")),
            ("gltf_weight_export.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/gltf_weight_export.py")),
            ("export_candidate.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_candidate.py")),
            ("export_selection.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_selection.py")),
            ("export_validation.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_validation.py")),
            ("validate_workflow.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/validate_workflow.py")),
        ] {
            fs::write(work.join(name),code).unwrap();
        }
        let source=work.join("source.blend");
        let output=work.join("outputs/alias-morph.glb");
        let approved=fs::read(input.join("approved-rig.blend")).unwrap();
        let source_hash=digest(&approved);
        fs::write(&source,&approved).unwrap();
        let bytes=fs::read(input.join("outputs/alias-morph.glb")).unwrap();
        let expected=digest(&bytes);
        let mut evidence:Value=serde_json::from_slice(&fs::read(input.join("export-evidence.json")).unwrap()).unwrap();
        assert_eq!(evidence["inputHashes"],json!([source_hash]));
        assert_eq!(evidence["outputHash"],expected);
        let candidate=if altered {
            let mut raw=gltf::binary::Glb::from_slice(&bytes).unwrap();
            let mut doc:Value=serde_json::from_slice(&raw.json).unwrap();
            let ni=doc["nodes"].as_array().unwrap().iter().position(|n|n["name"]=="Rigged Body Part").unwrap();
            assert!(doc["nodes"][ni].as_object_mut().unwrap().remove("skin").is_some());
            raw.json=serde_json::to_vec(&doc).unwrap().into();
            raw.to_vec().unwrap()
        } else { bytes };
        let hash=digest(&candidate);
        evidence["outputHash"]=json!(hash);
        fs::write(work.join("export-evidence.json"),serde_json::to_vec(&evidence).unwrap()).unwrap();
        fs::write(&output,candidate).unwrap();
        let result=polish_request(&work,SCRIPT,"verify-final",
            &json!({"input":source,"inputHash":source_hash,"output":output,"outputHash":hash}));
        if altered {
            assert!(result.unwrap_err().contains("skin"),"the detached joint binding must not qualify");
        } else {
            let proof=result.unwrap();
            let audit=&proof["audit"];
            assert_eq!(audit["ok"],true);
            assert_eq!(audit["details"]["deliveryDecision"],"accepted");
            assert_eq!(audit["details"]["triangleCorrespondence"],24);
            assert_eq!(audit["details"]["skinBindingVerification"]["verifiedSkinCount"],2);
            assert_eq!(audit["details"]["animationVerification"]["sampledActions"],1);
        }
        assert_eq!(fs::read(&source).unwrap(),approved);
        assert_eq!(digest(&fs::read(output).unwrap()),hash);
    }
}

fn setup_final_worker(work:&Path)->R<()> {
    setup_polish(work)?;
    for (name, code) in [
        (SCRIPT, include_str!("stage16_final.py")),
        (
        "gltf_weight_export.py",
        include_str!(
            "../../../app/docs/skills/aetherflow-character-pipeline/scripts/gltf_weight_export.py"
        ),
        ),
        (
        "export_candidate.py",
        include_str!(
            "../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_candidate.py"
        ),
        ),
        (
        "export_selection.py",
        include_str!(
            "../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_selection.py"
        ),
        ),
        (
        "export_validation.py",
        include_str!(
            "../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_validation.py"
        ),
        ),
        (
        "validate_workflow.py",
        include_str!(
            "../../../app/docs/skills/aetherflow-character-pipeline/scripts/validate_workflow.py"
        ),
        ),
    ] {
        fs::write(work.join(name), code).map_err(err)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct ReauditFinalRequest {
    project_id:String,
    id:String,
    expected_revision:u64,
    step_key:String,
    expected_master_sha256:String,
    expected_final_glb_sha256:String,
    expected_final_audit_sha256:String,
}

impl Route {
    pub(crate) fn final_reaudit_pins(&self)->Option<(&Artifact,&Artifact,&Artifact)> {
        let final_model=self.final_candidate()?;
        let weight=self.weight_candidate()?;
        (matches!(self.completed,15|16) && final_model.master==weight.model.sha256
            && final_model.weight_audit==weight.report.sha256)
            .then_some((&weight.model,&final_model.glb,&final_model.report))
    }
}

pub(crate) fn reaudit_final_candidate(root:&Path,project:&str,req:ReauditFinalRequest)->R<Value> {
    if req.project_id!=project || req.step_key!="finish" {
        return Err("Choose the exact project and Final export step.".into());
    }
    let scope=super::rig::RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (references,route)=scope.load()?;
    let (master,model,report)=route.final_reaudit_pins().ok_or("No exact native final candidate is registered.")?;
    if master.sha256!=req.expected_master_sha256 || model.sha256!=req.expected_final_glb_sha256
        || report.sha256!=req.expected_final_audit_sha256 {
        return Err("The approved master, final GLB or independent audit changed.".into());
    }
    let card=root.join("characters").join(&req.id);
    route.verify_final(&card)?;
    let final_model=route.final_candidate().ok_or("No final candidate.")?;
    if report.bytes>8*1024*1024 {return Err("The saved final report exceeds the audit read limit.".into());}
    let mut saved=Vec::new();
    let report_stamp=scope.verify(report,&mut saved,"registered final audit")?;
    let old:Value=serde_json::from_slice(&saved).map_err(|_|"Invalid registered final audit.")?;
    let old_audit=&old["audit"];
    if old["sourceHash"]!=master.sha256 || old["outputHash"]!=model.sha256
        || old["approvedWeightAuditSHA256"]!=final_model.weight_audit
        || old_audit["ok"]!=true || old_audit["checkKey"]!="final-export-valid"
        || old_audit["inputHashes"]!=json!([master.sha256]) || old_audit["outputHash"]!=model.sha256 {
        return Err("The registered final audit does not bind the exact approved source and GLB.".into());
    }
    let temp=tempfile::Builder::new().prefix("af-reaudit-final-").tempdir().map_err(err)?;
    let work=temp.path().canonicalize().map_err(err)?;
    setup_final_worker(&work)?;
    let source=work.join("approved-weight-master.blend");
    let output=work.join("outputs/character.glb");
    let exact=work.join("recorded").join("character.glb");
    fs::create_dir(exact.parent().ok_or("Cannot prepare final audit scratch.")?).map_err(err)?;
    let copy=|artifact:&Artifact,path:&Path|{
        let mut f=fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(err)?;
        let stamp=scope.verify(artifact,&mut f,"exact Final audit input")?;
        f.sync_all().map_err(err)?;
        Ok::<_,String>(stamp)
    };
    let source_stamp=copy(master,&source)?;
    let model_stamp=copy(model,&exact)?;
    let mut input=json!({"input":source,"inputHash":master.sha256,"output":output});
    let generated=polish_request(&work,SCRIPT,"generate-final",&input)
        .map_err(|_|"The reviewed Blender exporter could not reproduce provenance for the exact saved GLB. No project files changed.")?;
    if generated["outputHash"]!=model.sha256 || generated["manifest"]["outputHash"]!=model.sha256
        || generated["manifest"]["outputReopened"]!=true
        || fs::metadata(&output).map_err(err)?.len()!=model.bytes
        || generated["manifest"]["unpackedImageDependencies"].as_array().is_none_or(|x|!x.is_empty()) {
        return Err("The scratch export differs from the saved GLB; no substitute was registered.".into());
    }
    input["output"]=json!(exact);
    input["outputHash"]=json!(model.sha256);
    let fresh=polish_request(&work,SCRIPT,"verify-final",&input)
        .map_err(|_|"Blender could not independently revalidate the exact stored Final GLB. No project files changed.")?;
    let audit=&fresh["audit"];
    let d=&audit["details"];
    let m=&d["animationVerification"];
    if fresh["outputHash"]!=model.sha256 || audit["modelHash"]!=model.sha256
        || audit["outputHash"]!=model.sha256 || audit["inputHashes"]!=json!([master.sha256])
        || audit["ok"]!=true || audit["checkKey"]!="final-export-valid"
        || d["profile"]!="rigged-unity" || d["deliveryDecision"]!="accepted"
        || d["matchesAcceptedMaster"]!=true || d["fullMaterialEquivalence"]!=true
        || d["materialChannelVerification"]["allUsedMaterialsEquivalent"]!=true
        || d["triangleCorrespondence"]!=final_model.triangles || d["boneCount"]!=final_model.bones
        || d["skinBindingVerification"]["verifiedSkinCount"].as_u64().unwrap_or(0)==0
        || m["sampledActions"]!=final_model.checked_clips || m["sampledFrames"]!=final_model.sampled_frames
        || d["actionNames"]!=old_audit["details"]["actionNames"] {
        return Err("Fresh Final audit did not match the registered rig, geometry, materials and actions.".into());
    }
    let scene=glb::load_stream(exact.clone(),marked(&exact)?,None)?;
    if !model.matches(&scene.bytes)||scene.triangles!=final_model.triangles||scene.bones!=final_model.bones {
        return Err("Native viewer did not reopen the exact independently audited Final GLB.".into());
    }
    route.verify_final(&card)?;
    scope.recheck(&references,&route,&[(master,source_stamp),(model,model_stamp),(report,report_stamp)])?;
    Ok(json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "artifactId":model.sha256,"auditSha256":report.sha256,"masterSha256":master.sha256,
        "blenderRan":true,"exactGlbReopened":true,"checkedClips":final_model.checked_clips,
        "sampledFrames":final_model.sampled_frames,"projectFilesChanged":false,
        "approvalChanged":false,"stageAdvanced":false,"unityImportVerified":false}))
}

#[cfg(test)]
#[test]
#[ignore = "requires a real reviewed-exporter native Final candidate fixture"]
fn exact_final_glb_fresh_reaudit_is_read_only() {
    use std::{io::Write,process::{Command,Stdio}};
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_QA_FINAL_REAUDIT_BACKUP").unwrap());
    let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").unwrap();
    let temp=tempfile::tempdir().unwrap();
    let project=crate::projects::Library::at(temp.path().join("library")).restore(&seed).unwrap();
    let catalog=crate::characters::Catalog::open(&project.root).unwrap();
    let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
    let folder=card.path(&project.root);
    let route=Route::open(&folder).unwrap();
    let (master,model,report)=route.final_reaudit_pins().unwrap();
    let snapshot=||{
        fn walk(root:&Path,dir:&Path,files:&mut std::collections::BTreeMap<PathBuf,String>){
            for row in fs::read_dir(dir).unwrap(){
                let p=row.unwrap().path();
                if p.is_dir(){walk(root,&p,files);}
                else {files.insert(p.strip_prefix(root).unwrap().to_owned(),digest(&fs::read(p).unwrap()));}
            }
        }
        let mut files=std::collections::BTreeMap::new();
        walk(&project.root,&project.root,&mut files);
        files
    };
    let args=json!({"projectId":project.info.id,"id":card.id,"stepKey":"finish","expectedRevision":route.revision,
        "expectedMasterSha256":master.sha256,"expectedFinalGlbSha256":model.sha256,
        "expectedFinalAuditSha256":report.sha256});
    let exchange=|calls:Vec<Value>|{
        let mut process=Command::new(&bin).arg("--project-mcp").arg(&project.root)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut pipe=process.stdin.take().unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        for (i,params) in calls.into_iter().enumerate() {
            writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":i+2,"method":"tools/call","params":params})).unwrap();
        }
        drop(pipe);
        let result=process.wait_with_output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().lines().skip(1).map(|line|{
            let v:Value=serde_json::from_str(line).unwrap();
            serde_json::from_str::<Value>(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        }).collect::<Vec<_>>()
    };
    let validate=|arguments:Value|json!({"name":"guided_validate","arguments":arguments});
    let mut stale=args.clone();
    stale["expectedRevision"]=json!(route.revision+1);
    let mut wrong=args.clone();
    wrong["expectedFinalAuditSha256"]=json!(route.weight_candidate().unwrap().report.sha256);
    let before=snapshot();
    let result=exchange(vec![json!({"name":"guided_workflow_get","arguments":{"id":card.id}}),
        validate(stale),validate(wrong),validate(args.clone())]);
    assert_eq!(result[0]["data"]["savedFinalReaudit"]["arguments"],args);
    assert_eq!(result[1]["ok"],false);
    assert_eq!(result[2]["ok"],false);
    assert_eq!(result[3]["data"]["exactGlbReopened"],true,"{:?}",result[3]);
    assert_eq!(result[3]["data"]["blenderRan"],true);
    assert_eq!(result[3]["data"]["unityImportVerified"],false);
    assert_eq!(before,snapshot());
    let path=model.path(&folder);
    let mut corrupt=fs::read(&path).unwrap();corrupt[12]^=1;
    fs::write(&path,&corrupt).unwrap();
    let before=snapshot();
    assert_eq!(exchange(vec![validate(args.clone())])[0]["ok"],false);
    assert_eq!(before,snapshot());
    fs::remove_file(&path).unwrap();
    let before=snapshot();
    assert_eq!(exchange(vec![validate(args)])[0]["ok"],false);
    assert_eq!(before,snapshot());
}
