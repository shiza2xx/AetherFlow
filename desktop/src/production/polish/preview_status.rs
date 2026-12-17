//! Read an existing native character preview binding; never start a preview job.
use super::*;
use crate::production::rig::RigMcpScope;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PreviewStatusRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    artifact_id: String,
}

struct PreviewBinding<'a> {
    model: &'a Artifact,
    preview: &'a Artifact,
    proof: &'a Artifact,
    kind: PreviewKind,
}

#[derive(Clone, Copy)]
enum PreviewKind {
    ReturnedRig,
    Workbench,
    Texture,
}

impl PreviewKind {
    fn label(self) -> &'static str {
        match self {
            Self::ReturnedRig => "returned-rig",
            Self::Workbench => "accepted-workbench-correction",
            Self::Texture => "texture-repair",
        }
    }
}

impl Route {
    fn saved_preview_binding(&self) -> Option<PreviewBinding<'_>> {
        match self.completed {
            13 => {
                if let Some(c) = self.texture_candidate() {
                    return Some(PreviewBinding {
                        model: &c.model,
                        preview: &c.preview,
                        proof: &c.report,
                        kind: PreviewKind::Texture,
                    });
                }
                if let Some(c) = self.accepted_character_correction() {
                    return Some(PreviewBinding {
                        model: &c.model,
                        preview: &c.preview,
                        proof: &c.proof,
                        kind: PreviewKind::Workbench,
                    });
                }
            }
            12 => {}
            _ => return None,
        }
        let r = self.returned_rig()?;
        Some(PreviewBinding {
            model: &r.model,
            preview: &r.preview,
            proof: &r.proof,
            kind: PreviewKind::ReturnedRig,
        })
    }

    pub(crate) fn saved_rig_preview_retry_pins(&self) -> Option<(&str,&str)> {
        let rig=self.returned_rig()?;
        (12..=IMPLEMENTED).contains(&self.completed)
            .then_some((rig.model.sha256.as_str(),rig.preview.sha256.as_str()))
    }

    pub(crate) fn saved_preview_source(&self) -> Option<&Artifact> {
        self.saved_preview_binding().map(|b| b.model)
    }
}

pub(crate) fn read_preview_status(
    root: &Path,
    project: &str,
    req: PreviewStatusRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_digest(&req.artifact_id) {
        return Err("Use the exact active BLEND artifact SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    let b = route
        .saved_preview_binding()
        .filter(|b| b.model.sha256 == req.artifact_id)
        .ok_or("No saved preview binding for that active BLEND; refresh guided_workflow_get.")?;
    if b.model.extension != "blend" || b.preview.extension != "glb" || b.proof.extension != "json" {
        return Err("Unexpected saved preview file types.".into());
    }
    let stamps = [
        (
            b.model,
            scope.verify(b.model, io::sink(), "active preview source BLEND")?,
        ),
        (
            b.preview,
            scope.verify(b.preview, io::sink(), "active saved preview GLB")?,
        ),
        (
            b.proof,
            scope.verify(b.proof, io::sink(), "active saved preview proof")?,
        ),
    ];
    match b.kind {
        PreviewKind::Texture => {
            let evidence = read_material_evidence(
                root,
                project,
                MaterialEvidenceRequest {
                    project_id: project.to_owned(),
                    id: req.id.clone(),
                    expected_revision: route.revision,
                    artifact_id: b.model.sha256.clone(),
                },
            )?;
            if evidence["audit"]["auditSha256"] != b.proof.sha256
                || evidence["audit"]["previewSha256"] != b.preview.sha256
            {
                return Err("The texture audit does not bind this saved preview.".into());
            }
        }
        PreviewKind::Workbench => {
            let context = workbench::verified_character_workbench_context(
                root,
                project,
                &req.id,
                route.revision,
                &b.model.sha256,
                false,
            )?;
            if context["source"]["previewSha256"] != b.preview.sha256 {
                return Err("The Workbench audit does not bind this saved preview.".into());
            }
        }
        PreviewKind::ReturnedRig => {
            let evidence = crate::production::rig::verify_saved_return(
                root,
                project,
                &req.id,
                route.revision,
                &b.proof.sha256,
            )?;
            if evidence["preview"]["sha256"] != b.preview.sha256 {
                return Err("The returned-rig audit does not bind this saved preview.".into());
            }
        }
    }
    scope.recheck(&references, &route, &stamps)?;
    Ok(json!({
        "scope":"savedNativeCharacterPreview","status":"verifiedSavedPreview",
        "projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[route.completed].0,"artifactId":b.model.sha256,
        "sourceHash":b.model.sha256,"sourceKind":b.kind.label(),
        "previewHash":b.preview.sha256,"previewBytes":b.preview.bytes,
        "proofSha256":b.proof.sha256,"byteVerification":"sha256Matched",
        "rigReviewApproved":route.completed > 12,"livePreviewChecked":false,
        "legacyProcessingIdentityChecked":false,"deformationQualityVerified":false
    }))
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct PreviewRetryRequest {
    project_id:String,
    id:String,
    expected_revision:u64,
    artifact_id:String,
    expected_preview_sha256:String,
}

pub(crate) fn retry_saved_rig_preview(root:&Path,project:&str,req:PreviewRetryRequest)->R<Value>{
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_digest(&req.artifact_id) || !valid_digest(&req.expected_preview_sha256) {
        return Err("Select the exact active rig and registered rest preview SHA-256.".into());
    }
    let rig_scope=RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (references,route)=rig_scope.load()?;
    let r=route.returned_rig().filter(|r|{
        route.saved_rig_preview_retry_pins()==Some((req.artifact_id.as_str(),req.expected_preview_sha256.as_str()))
            && r.model.sha256==req.artifact_id && r.preview.sha256==req.expected_preview_sha256
    }).ok_or("Only the current returned-rig preview can be recovered; refresh the saved route.")?;
    let relative=Path::new("characters").join(&req.id);
    let expected_file=r.preview.path(&relative);
    let check=||crate::production::rig::verify_saved_return(root,project,&req.id,req.expected_revision,&r.proof.sha256);
    let response=|restored:bool,worker:bool|json!({"projectId":project,"characterId":req.id,
        "workflowRevision":route.revision,"sourceHash":r.model.sha256,"previewHash":r.preview.sha256,
        "previewBytes":r.preview.bytes,"status":if restored {"restoredExactSavedPreview"}else{"verifiedSavedPreview"},
        "restored":restored,"blenderRan":worker,"stageAdvanced":false,"approvalChanged":false,
        "deformationQualityVerified":false});
    if crate::projects::checked(root,&expected_file)?.is_some() {
        check()?;
        rig_scope.verify(&r.preview,io::sink(),"active saved preview GLB")?;
        return Ok(response(false,false));
    }
    check()?;
    let scope=crate::production::staged_return::Scope::new(root,project,&req.project_id,&req.id,
        req.expected_revision,&references)?;
    if scope.load()?!=route { return Err("The saved rig changed. Read the workflow again.".into()); }
    let temp=tempfile::Builder::new().prefix("af-rest-preview-retry-").tempdir().map_err(err)?;
    let work=temp.path().canonicalize().map_err(err)?;
    setup_polish(&work)?;
    fs::write(work.join("stage15_weights.py"),include_str!("../stage15_weights.py")).map_err(err)?;
    let script="retry_rig_preview.py";
    fs::write(work.join(script),include_str!("../retry_rig_preview.py")).map_err(err)?;
    let input=work.join("frozen.blend");
    let mut copy=fs::OpenOptions::new().write(true).create_new(true).open(&input).map_err(err)?;
    let source_stamp=rig_scope.verify(&r.model,&mut copy,"registered restored rig BLEND")?;
    copy.sync_all().map_err(err)?;
    drop(copy);
    let preview=work.join("outputs").join("recovered-rest.glb");
    let proof=polish_request(&work,script,"rest-preview-retry",&json!({"source":input,"inputHash":r.model.sha256,
        "preview":preview,"expectedSha":r.preview.sha256,"expectedBytes":r.preview.bytes,
        "triangles":r.triangles,"bones":r.bones}))
        .map_err(|_|"Blender could not reproduce the exact saved rest preview. No file was replaced.".to_owned())?;
    if proof["previewHash"]!=r.preview.sha256 || proof["previewBytes"]!=r.preview.bytes
        || proof["previewIsRestPose"]!=true || proof["deformationQualityVerified"]!=false {
        return Err("The rebuilt preview did not match the existing saved rig receipt.".into());
    }
    let output=glb::load_stream(preview.clone(),marked(&preview)?,None)?;
    if !r.preview.matches(&output.bytes) || output.triangles!=r.triangles || output.bones!=r.bones {
        return Err("The rebuilt rest GLB differs from the exact registered preview.".into());
    }
    let _lock=scope.lock_for_commit(&route)?;
    rig_scope.recheck(&references,&route,&[(&r.model,source_stamp)])?;
    check()?;
    if crate::projects::checked(root,&expected_file)?.is_some() {
        rig_scope.verify(&r.preview,io::sink(),"active saved preview GLB")?;
        return Ok(response(false,true));
    }
    store_bytes(&scope.folder,&r.preview,&output.bytes)?;
    rig_scope.verify(&r.preview,io::sink(),"recovered saved preview GLB")?;
    Ok(response(true,true))
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    #[test]
    #[ignore = "requires real local Blender 5.3 and portable returned-rig fixture"]
    fn exact_rig_preview_retry_restores_only_missing_registered_bytes() {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(temp.path().join("private-fixture"));
        let project=lib.restore(&seed).unwrap();
        let catalog=crate::characters::Catalog::open(&project.root).unwrap();
        let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
        let folder=card.path(&project.root);
        let reopened=Route::open(&folder).unwrap();
        assert_eq!(reopened.completed,16);
        assert!(reopened.final_candidate().is_some());
        let rig=reopened.returned_rig().unwrap();
        let expected=rig.preview.path(&folder);
        let model=rig.model.path(&folder);
        let audit=rig.proof.path(&folder);
        let source=fs::read(&model).unwrap();
        let approved_audit=fs::read(&audit).unwrap();
        let original=fs::read(&expected).unwrap();
        let index=fs::read(folder.join(INDEX)).unwrap();
        let dirs=|| {
            fs::read_dir(folder.join(FILES)).unwrap().map(|p|p.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>()
        };
        let previous_files=dirs();
        let project_id=&project.info.id;
        let args=|rev,sha:&str|json!({"projectId":project_id,"id":card.id,"expectedRevision":rev,
            "artifactId":rig.model.sha256,"expectedPreviewSha256":sha});
        let call=|rev,sha:&str|retry_saved_rig_preview(&project.root,project_id,serde_json::from_value(args(rev,sha)).unwrap());
        let ready=call(reopened.revision,&rig.preview.sha256).unwrap();
        assert_eq!(ready["restored"],false);
        assert_eq!(ready["blenderRan"],false);
        let mut damaged=original.clone();
        damaged[12]^=1;
        fs::write(&expected,&damaged).unwrap();
        assert!(call(reopened.revision,&rig.preview.sha256).is_err());
        assert_eq!(fs::read(&expected).unwrap(),damaged);
        fs::remove_file(&expected).unwrap();
        assert!(call(reopened.revision+1,&rig.preview.sha256).is_err());
        assert!(call(reopened.revision,&"0".repeat(64)).is_err());
        assert!(!expected.exists());
        let restored=if let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY") {
            use std::io::Write;
            use std::process::{Command,Stdio};
            let mut child=Command::new(bin).arg("--project-mcp").arg(&project.root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let frames=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":"guided_workflow_get","arguments":{"id":card.id}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                    "name":"guided_asset_preview_retry","arguments":args(reopened.revision,&rig.preview.sha256)}}),
            ];
            let mut input=child.stdin.take().unwrap();
            for f in frames { writeln!(input,"{f}").unwrap(); }
            drop(input);
            let result=child.wait_with_output().unwrap();
            assert!(result.status.success());
            let replies=String::from_utf8(result.stdout).unwrap().lines()
                .map(|line|serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>();
            assert_eq!(replies.len(),3);
            let payload=|i:usize|serde_json::from_str::<Value>(
                replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            let discovered=payload(1);
            assert_eq!(discovered["data"]["savedPreviewRetry"]["arguments"],
                args(reopened.revision,&rig.preview.sha256));
            let recovered=payload(2);
            assert_eq!(recovered["ok"],true,"{recovered}");
            recovered["data"].clone()
        } else { call(reopened.revision,&rig.preview.sha256).unwrap() };
        assert_eq!(restored["status"],"restoredExactSavedPreview");
        assert_eq!(restored["restored"],true);
        assert_eq!(restored["stageAdvanced"],false);
        assert_eq!(restored["approvalChanged"],false);
        assert_eq!(fs::read(&expected).unwrap(),original);
        assert_eq!(fs::read(model).unwrap(),source);
        assert_eq!(fs::read(audit).unwrap(),approved_audit);
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(),index);
        assert_eq!(dirs(),previous_files);
        assert_eq!(call(reopened.revision,&rig.preview.sha256).unwrap()["blenderRan"],false);
        let earlier=reopened.reopen(&folder,13).unwrap();
        assert!(earlier.texture_candidate().is_none());
        assert_eq!(call(earlier.revision,&rig.preview.sha256).unwrap()["status"],"verifiedSavedPreview");
    }
}
