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
    Weight,
}

impl PreviewKind {
    fn label(self) -> &'static str {
        match self {
            Self::ReturnedRig => "returned-rig",
            Self::Workbench => "accepted-workbench-correction",
            Self::Texture => "texture-repair",
            Self::Weight => "weight-cleanup",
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
            14..=IMPLEMENTED => {
                return self.weight_candidate().map(|w| PreviewBinding {
                    model: &w.model, preview: &w.preview, proof: &w.report, kind: PreviewKind::Weight,
                });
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

    pub(crate) fn saved_texture_preview_retry_pins(&self) -> Option<(&str,&str)> {
        let b=self.saved_preview_binding()?;
        matches!(b.kind,PreviewKind::Texture).then_some((b.model.sha256.as_str(),b.preview.sha256.as_str()))
    }

    pub(crate) fn saved_weight_preview_retry_pins(&self) -> Option<(&str,&str)> {
        let b=self.saved_preview_binding()?;
        let weight=self.weight_candidate()?;
        let rig=self.returned_rig()?;
        let texture=self.texture_candidate()?;
        (matches!(b.kind,PreviewKind::Weight) && weight.has_unjoined_rest_preview()
            && b.preview.sha256!=rig.preview.sha256 && b.preview.sha256!=texture.preview.sha256)
            .then_some((b.model.sha256.as_str(),b.preview.sha256.as_str()))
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
        PreviewKind::Weight => {
            if b.proof.bytes>2*1024*1024 {return Err("The weight preview audit exceeds its read budget.".into());}
            let mut bytes=Vec::new();
            scope.verify(b.proof,&mut bytes,"saved weight preview audit")?;
            let audit:Value=serde_json::from_slice(&bytes)
                .map_err(|_|"The saved weight-preview audit is not valid JSON.")?;
            let weight=route.weight_candidate().ok_or("No active Weight cleanup candidate.")?;
            let rig=route.returned_rig().ok_or("The weight preview lost its exact returned rig.")?;
            weight.check_preview_audit_binding(&audit,&rig.proof.sha256)?;
            route.verify_weights(&root.join("characters").join(&req.id))?;
        }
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
    let rig=route.returned_rig().ok_or("No current returned rig.")?;
    let required=Some((req.artifact_id.as_str(),req.expected_preview_sha256.as_str()));
    let (model,preview,proof,kind)=if route.saved_rig_preview_retry_pins()==required {
        (&rig.model,&rig.preview,&rig.proof,PreviewKind::ReturnedRig)
    } else if route.saved_texture_preview_retry_pins()==required {
        let t=route.texture_candidate().ok_or("No active audited texture candidate.")?;
        (&t.model,&t.preview,&t.report,PreviewKind::Texture)
    } else if route.saved_weight_preview_retry_pins()==required {
        let w=route.weight_candidate().ok_or("No active audited Weight cleanup candidate.")?;
        (&w.model,&w.preview,&w.report,PreviewKind::Weight)
    } else {return Err("Choose the exact registered rest preview of the current rig, active Texture repair or separate unjoined Weight cleanup.".into());};
    let relative=Path::new("characters").join(&req.id);
    let expected_file=preview.path(&relative);
    let present=||Ok::<bool,String>(crate::projects::checked(root,&expected_file)?.is_some());
    let check=|missing:bool|->R<()> {
        if matches!(kind,PreviewKind::Weight) {
            if proof.bytes>2*1024*1024 {return Err("The weight preview audit exceeds its read budget.".into());}
            let mut bytes=Vec::new();
            rig_scope.verify(proof,&mut bytes,"saved Weight preview audit")?;
            let audit:Value=serde_json::from_slice(&bytes).map_err(|_|"The saved Weight preview audit is not valid JSON.")?;
            let weight=route.weight_candidate().ok_or("No active audited Weight cleanup candidate.")?;
            weight.check_preview_audit_binding(&audit,&rig.proof.sha256)?;
            if audit["triangles"]!=rig.triangles || audit["bones"]!=rig.bones || audit["reopened"]!=true {
                return Err("The saved Weight preview audit does not match the registered rig.".into());
            }
            let folder=root.join("characters").join(&req.id);
            if missing {route.verify_weights_for_missing_preview(&folder,preview)?;}
            else {route.verify_weights(&folder)?;}
        } else if matches!(kind,PreviewKind::Texture) {
            let req=MaterialEvidenceRequest {project_id:project.to_owned(),id:req.id.clone(),
                expected_revision:route.revision,artifact_id:model.sha256.clone()};
            let evidence=if missing {
                super::material_evidence::read_texture_preview_repair_evidence(root,project,req,preview)?
            } else { read_material_evidence(root,project,req)? };
            if evidence["audit"]["auditSha256"]!=proof.sha256 || evidence["audit"]["previewSha256"]!=preview.sha256 {
                return Err("The saved Texture repair audit does not bind this exact preview.".into());
            }
        } else {
            let evidence=crate::production::rig::verify_saved_return(root,project,&req.id,req.expected_revision,&proof.sha256)?;
            if evidence["preview"]["sha256"]!=preview.sha256 {
                return Err("The saved rig audit does not bind this exact preview.".into());
            }
        }
        Ok(())
    };
    let response=|restored:bool,worker:bool|json!({"projectId":project,"characterId":req.id,
        "workflowRevision":route.revision,"sourceHash":model.sha256,"previewHash":preview.sha256,
        "sourceKind":kind.label(),
        "previewBytes":preview.bytes,"status":if restored {"restoredExactSavedPreview"}else{"verifiedSavedPreview"},
        "restored":restored,"blenderRan":worker,"stageAdvanced":false,"approvalChanged":false,
        "deformationQualityVerified":false});
    if present()? {
        check(false)?;
        rig_scope.verify(preview,io::sink(),"active saved preview GLB")?;
        return Ok(response(false,false));
    }
    check(true)?;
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
    let source_stamp=rig_scope.verify(model,&mut copy,"registered restored rig BLEND")?;
    copy.sync_all().map_err(err)?;
    drop(copy);
    let scratch_preview=work.join("outputs").join("recovered-rest.glb");
    let proof=polish_request(&work,script,"rest-preview-retry",&json!({"source":input,"inputHash":model.sha256,
        "preview":scratch_preview,"expectedSha":preview.sha256,"expectedBytes":preview.bytes,
        "triangles":rig.triangles,"bones":rig.bones}))
        .map_err(|_|"Blender could not reproduce the exact saved rest preview. No file was replaced.".to_owned())?;
    if proof["previewHash"]!=preview.sha256 || proof["previewBytes"]!=preview.bytes
        || proof["previewIsRestPose"]!=true || proof["deformationQualityVerified"]!=false {
        return Err("The rebuilt preview did not match the existing saved rig receipt.".into());
    }
    let output=glb::load_stream(scratch_preview.clone(),marked(&scratch_preview)?,None)?;
    if !preview.matches(&output.bytes) || output.triangles!=rig.triangles || output.bones!=rig.bones {
        return Err("The rebuilt rest GLB differs from the exact registered preview.".into());
    }
    let _lock=scope.lock_for_commit(&route)?;
    rig_scope.recheck(&references,&route,&[(model,source_stamp)])?;
    if present()? {
        check(false)?;
        rig_scope.verify(preview,io::sink(),"active saved preview GLB")?;
        return Ok(response(false,true));
    }
    check(true)?;
    store_bytes(&scope.folder,preview,&output.bytes)?;
    rig_scope.verify(preview,io::sink(),"recovered saved preview GLB")?;
    Ok(response(true,true))
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    fn retry_over_stock(root:&Path,id:&str,discovery:&str,arguments:Value)->Option<Value> {
        let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY")?;
            use std::io::Write;
            use std::process::{Command,Stdio};
            let mut child=Command::new(bin).arg("--project-mcp").arg(root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let frames=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":"guided_workflow_get","arguments":{"id":id}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                    "name":"guided_asset_preview_retry","arguments":arguments.clone()}}),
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
        assert_eq!(discovered["data"][discovery]["arguments"],arguments);
        let recovered=payload(2);
        assert_eq!(recovered["ok"],true,"{recovered}");
        Some(recovered["data"].clone())
    }

    #[test]
    #[ignore = "requires real Blender 5.3 and a portable Stage 15 fixture with a distinct unjoined weight preview"]
    fn exact_weight_preview_retry_does_not_replace_other_lineage() {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_WEIGHT_RETRY_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(temp.path().join("weight-preview-retry-fixture"));
        let project=lib.restore(&seed).unwrap();
        let catalog=crate::characters::Catalog::open(&project.root).unwrap();
        let c=catalog.selected().or_else(||catalog.entries.first()).unwrap();
        let folder=c.path(&project.root);
        let route=Route::open(&folder).unwrap();
        let weight=route.weight_candidate().unwrap();
        let rig=route.returned_rig().unwrap();
        let (source,sha)=route.saved_weight_preview_retry_pins().expect("Use a distinct unjoined Weight preview.");
        let file=weight.preview.path(&folder);
        let old=fs::read(&file).unwrap();
        let rig_preview=rig.preview.path(&folder);
        let rig_old=fs::read(&rig_preview).unwrap();
        let index=fs::read(folder.join(INDEX)).unwrap();
        let source_and_proof=(
            fs::read(weight.model.path(&folder)).unwrap(),
            fs::read(weight.report.path(&folder)).unwrap(),
        );
        let args=|rev,digest:&str|json!({"projectId":project.info.id,"id":c.id,"expectedRevision":rev,
            "artifactId":source,"expectedPreviewSha256":digest});
        let retry=|rev,digest:&str|retry_saved_rig_preview(&project.root,&project.info.id,
            serde_json::from_value(args(rev,digest)).unwrap());
        let ready=retry(route.revision,sha).unwrap();
        assert_eq!(ready["sourceKind"],"weight-cleanup");
        assert_eq!(ready["blenderRan"],false);
        let mut corrupt=old.clone();
        corrupt[12]^=1;
        fs::write(&file,&corrupt).unwrap();
        assert!(retry(route.revision,sha).is_err());
        assert_eq!(fs::read(&file).unwrap(),corrupt);
        fs::remove_file(&file).unwrap();
        assert!(retry(route.revision+1,sha).is_err());
        assert!(retry(route.revision,&rig.preview.sha256).is_err());
        assert!(!file.exists());
        let result=retry_over_stock(&project.root,&c.id,"savedWeightPreviewRetry",args(route.revision,sha))
            .unwrap_or_else(||retry(route.revision,sha).unwrap());
        assert_eq!(result["sourceKind"],"weight-cleanup");
        assert_eq!(result["restored"],true);
        assert_eq!(result["stageAdvanced"],false);
        assert_eq!(result["approvalChanged"],false);
        assert_eq!(result["deformationQualityVerified"],false);
        assert_eq!(fs::read(&file).unwrap(),old);
        assert_eq!(fs::read(&rig_preview).unwrap(),rig_old);
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(),index);
        assert_eq!(fs::read(weight.model.path(&folder)).unwrap(),source_and_proof.0);
        assert_eq!(fs::read(weight.report.path(&folder)).unwrap(),source_and_proof.1);
    }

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
        let weight=reopened.weight_candidate().unwrap();
        let weight_read=||read_preview_status(&project.root,&project.info.id,PreviewStatusRequest {
            project_id:project.info.id.clone(),id:card.id.clone(),expected_revision:reopened.revision,
            artifact_id:weight.model.sha256.clone(),
        });
        let status=weight_read().unwrap();
        assert_eq!(status["sourceKind"],"weight-cleanup");
        assert_eq!(status["previewHash"],weight.preview.sha256);
        assert_eq!(status["proofSha256"],weight.report.sha256);
        assert_eq!(status["deformationQualityVerified"],false);
        let weight_preview=weight.preview.path(&folder);
        let restored_weight=fs::read(&weight_preview).unwrap();
        fs::remove_file(&weight_preview).unwrap();
        assert!(weight_read().is_err());
        assert!(!weight_preview.exists());
        fs::write(&weight_preview,&restored_weight).unwrap();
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
        let restored=retry_over_stock(&project.root,&card.id,"savedPreviewRetry",args(reopened.revision,&rig.preview.sha256))
            .unwrap_or_else(||call(reopened.revision,&rig.preview.sha256).unwrap());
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
    #[test]
    #[ignore = "requires Blender 5.3, a real saved rig, and a verified Texture repair preview"]
    fn exact_texture_preview_retry_preserves_saved_ancestors_and_material_audit() {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(temp.path().join("texture-fixture"));
        let project=lib.restore(&seed).unwrap();
        let catalog=crate::characters::Catalog::open(&project.root).unwrap();
        let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
        let folder=card.path(&project.root);
        let earlier=Route::open(&folder).unwrap().reopen(&folder,13).unwrap();
        let scanned=earlier.repair_texture(&folder,None).unwrap().scan_textures(&folder).unwrap();
        let target=scanned.texture_targets().unwrap().iter()
            .position(|t|t.material=="OfflineTexture_head" && t.channel=="base-color").unwrap();
        let png=temp.path().join("legitimate-texture-change.png");
        image::RgbImage::from_pixel(16,16,image::Rgb([197,87,161])).save(&png).unwrap();
        let saved=scanned.repair_texture(&folder,Some((target,&png))).unwrap();
        let candidate=saved.texture_candidate().unwrap();
        let expected=candidate.preview.path(&folder);
        let ancestor=candidate.before_preview.path(&folder);
        assert_ne!(expected,ancestor);
        let rec=fs::read(folder.join(INDEX)).unwrap();
        let wanted=fs::read(&expected).unwrap();
        let previous=fs::read(&ancestor).unwrap();
        let master=fs::read(candidate.model.path(&folder)).unwrap();
        let proof=fs::read(candidate.report.path(&folder)).unwrap();
        let call=||retry_saved_rig_preview(&project.root,&project.info.id,PreviewRetryRequest {
            project_id:project.info.id.clone(),id:card.id.clone(),expected_revision:saved.revision,
            artifact_id:candidate.model.sha256.clone(),expected_preview_sha256:candidate.preview.sha256.clone(),
        });
        let evidence=||read_material_evidence(&project.root,&project.info.id,MaterialEvidenceRequest {
            project_id:project.info.id.clone(),id:card.id.clone(),expected_revision:saved.revision,
            artifact_id:candidate.model.sha256.clone(),
        });
        assert!(evidence().is_ok());
        assert_eq!(call().unwrap()["blenderRan"],false);
        fs::remove_file(&expected).unwrap();
        fs::remove_file(&ancestor).unwrap();
        assert!(call().is_err());
        assert!(!expected.exists());
        assert!(!ancestor.exists());
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(),rec);
        fs::write(&ancestor,&previous).unwrap();
        assert!(evidence().is_err());
        let arguments=json!({"projectId":project.info.id,"id":card.id,"expectedRevision":saved.revision,
            "artifactId":candidate.model.sha256,"expectedPreviewSha256":candidate.preview.sha256});
        let result=retry_over_stock(&project.root,&card.id,"savedTexturePreviewRetry",arguments)
            .unwrap_or_else(||call().unwrap());
        assert_eq!(result["sourceKind"],"texture-repair");
        assert_eq!(result["restored"],true);
        assert_eq!(result["stageAdvanced"],false);
        assert_eq!(fs::read(&expected).unwrap(),wanted);
        assert_eq!(fs::read(&ancestor).unwrap(),previous);
        assert_eq!(fs::read(candidate.model.path(&folder)).unwrap(),master);
        assert_eq!(fs::read(candidate.report.path(&folder)).unwrap(),proof);
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(),rec);
        assert_eq!(evidence().unwrap()["audit"]["previewSha256"],candidate.preview.sha256);
        let mut corrupt=wanted; corrupt[12]^=1;
        fs::write(&expected,&corrupt).unwrap();
        assert!(call().is_err());
        assert_eq!(fs::read(&expected).unwrap(),corrupt);
    }

}
