//! A Texture reference correction is a proposal, not approval of a new image.
use super::*;
use super::staged_return::plain_basename;
use crate::viewer_inspect::same_object;
use serde_json::{Value,json};

#[derive(Clone,Debug,PartialEq,Eq,Deserialize,Serialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(super) struct Correction {
    previous_version:usize,
    previous_sha256:String,
    candidate_sha256:String,
    partition_sha256:String,
    texture_group:String,
    note:String,
}

fn note_ok(note:&str)->bool {
    !note.is_empty() && note.trim()==note && note.chars().count()<=2000
        && !note.chars().any(|c|c.is_control() && !matches!(c,'\r'|'\n'|'\t'))
}

impl Route {
    pub(super) fn validate_texture_corrections(&self)->R<()> {
        if self.texture_corrections.len()>64 || self.texture_corrections.iter().any(|(key,rows)|{
            let Some(Slot::Texture(_,Face::Front|Face::Back))=slot_for(key) else {return true;};
            let Some(history)=self.items.get(key) else {return true;};
            rows.is_empty() || rows.len()>7 || rows.iter().any(|(&version,c)|
                c.previous_version.checked_add(1)!=Some(version) || c.previous_sha256==c.candidate_sha256
                    || history.get(c.previous_version).is_none_or(|a|a.sha256!=c.previous_sha256)
                    || history.get(version).is_none_or(|a|a.sha256!=c.candidate_sha256)
                    || !valid_digest(&c.partition_sha256) || c.texture_group.trim()!=c.texture_group
                    || c.texture_group.is_empty() || c.texture_group.len()>128
                    || c.texture_group.chars().any(char::is_control) || !note_ok(&c.note))
        }) {return Err("Saved Texture correction does not match its exact slot history.".into());}
        Ok(())
    }

    pub(crate) fn texture_correction_note(&self,slot:Slot,version:Option<usize>)->Option<&str>{
        if self.completed!=8 {return None;}
        let Slot::Texture(group,Face::Front|Face::Back)=slot else {return None;};
        let run=self.group_run()?;
        let group=run.groups.get(group as usize)?;
        let key=slot.key();
        let (index,artifact)=if let Some(index)=version {
            let (index,artifact)=self.view_history(slot).find(|(historical,_)|*historical==index)?;
            (index,artifact)
        } else { self.current_view(slot)? };
        let note=self.texture_corrections.get(&key)?.get(&index)?;
        (note.partition_sha256==run.manifest.sha256 && note.texture_group==group.id
            && note.candidate_sha256==artifact.sha256).then_some(note.note.as_str())
    }

    pub(crate) fn texture_correction_mcp_rows(&self)->Vec<Value> {
        if self.completed!=8 {return vec![];}
        let Some(run)=self.group_run() else {return vec![];};
        self.stage_slots(8).into_iter().filter_map(|slot|{
            let Slot::Texture(group,_) = slot else {return None;};
            let group=run.groups.get(group as usize)?;
            let key=slot.key();
            let version=self.items.get(&key)?.len().checked_sub(1)?;
            let current=self.get(slot)?;
            let c=self.texture_corrections.get(&key)?.get(&version)?;
            if c.partition_sha256!=run.manifest.sha256 || c.texture_group!=group.id
                || c.candidate_sha256!=current.sha256 {return None;}
            Some(json!({"slot":key,"version":version,"previousVersion":c.previous_version,
                "previousSha256":c.previous_sha256,"candidateSha256":c.candidate_sha256,
                "textureGroup":c.texture_group,"partitionSha256":c.partition_sha256,
                "reviewApproved":self.texture_accepted(slot),"note":c.note}))
        }).collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct TextureCorrectionRequest {
    project_id:String,
    character_id:String,
    expected_revision:u64,
    expected_source_sha256s:Vec<String>,
    texture_group:String,
    expected_partition_sha256:String,
    slot:String,
    expected_approved_sha256:String,
    file_name:String,
    expected_sha256:String,
    note:String,
}

pub(crate) fn stage_texture_correction(root:&Path,project:&str,req:TextureCorrectionRequest)->R<Value>{
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if ![&req.expected_partition_sha256,&req.expected_approved_sha256,&req.expected_sha256]
        .into_iter().all(|h|valid_digest(h)) || req.expected_approved_sha256==req.expected_sha256 {
        return Err("Use exact partition, approved image and a distinct correction image SHA-256.".into());
    }
    let note=req.note.trim().to_owned();
    if !note_ok(&note) {return Err("Supply a correction note of 1–2000 characters.".into());}
    let basename=plain_basename(&req.file_name).ok_or("Use a plain file name from the project image inbox.")?;
    let format=match basename.extension().and_then(|x|x.to_str()).map(str::to_ascii_lowercase).as_deref(){
        Some("png")=>"png",Some("jpg"|"jpeg")=>"jpg",Some("webp")=>"webp",
        _=>return Err("Use a PNG, JPEG or WebP Texture correction.".into()),
    };
    let prompt=ViewPromptScope{root:root.into(),project:project.into(),card:req.character_id.clone(),
        revision:req.expected_revision,source:req.expected_source_sha256s.clone(),texture_group:Some(req.texture_group.clone())};
    let scope=prompt.scope()?;
    let route=scope.load()?;
    let slot=slot_for(&req.slot).filter(|s|matches!(s,Slot::Texture(_,Face::Front|Face::Back)))
        .ok_or("Choose the exact accepted Texture reference slot.")?;
    route.check_stage(slot)?;
    let Slot::Texture(group,_) = slot else {unreachable!()};
    if route.group_run().is_none_or(|r|r.manifest.sha256!=req.expected_partition_sha256
        || r.groups.get(group as usize).is_none_or(|g|g.id!=req.texture_group)) {
        return Err("The exact Texture group or partition changed.".into());
    }
    let approved=route.get(slot).filter(|a|route.texture_accepted(slot) && a.sha256==req.expected_approved_sha256)
        .ok_or("Only the exact current accepted Texture image can receive a correction.")?;
    let versions=route.items.get(&req.slot).ok_or("No exact Texture image history.")?;
    let previous=versions.len().checked_sub(1).filter(|&v|v<7)
        .ok_or("The Texture slot has no room for a correction.")?;
    if versions.iter().any(|a|a.sha256==req.expected_sha256) {
        return Err("That exact image is already in this slot's history. Restore it explicitly.".into());
    }
    if route.revision==u64::MAX {return Err("Production revision limit reached.".into());}
    let member=Path::new("production-image-inbox").join(basename);
    let file=scope.open_inbox(&member)?;
    let stamp=file.metadata().map_err(err)?;
    let (candidate,bytes)=Route::prepare_ingest(slot,basename,file,Some(stamp.len()),None)?;
    if candidate.extension!=format || candidate.sha256!=req.expected_sha256 {
        return Err("The exact Texture correction format or bytes changed.".into());
    }
    let _guard=scope.lock_for_commit(&route)?;
    prompt.checked_identity(&scope,&route,slot)?;
    check_artifact(&scope.folder,approved)?;
    if !same_object(&stamp,&scope.open_inbox(&member)?.metadata().map_err(err)?) {
        return Err("The Texture correction image changed during verification.".into());
    }
    let version=previous+1;
    let mut next=route.clone();
    next.items.get_mut(&req.slot).ok_or("The exact Texture slot changed.")?.push(candidate.clone());
    next.texture_approvals.remove(&req.slot);
    next.texture_corrections.entry(req.slot.clone()).or_default().insert(version,Correction{
        previous_version:previous,previous_sha256:req.expected_approved_sha256.clone(),candidate_sha256:candidate.sha256.clone(),
        partition_sha256:req.expected_partition_sha256,texture_group:req.texture_group,note:note.clone(),
    });
    next.validate()?;
    store_bytes(&scope.folder,&candidate,&bytes)?;
    next.save(&scope.folder)?;
    Ok(json!({"status":"pending-review","projectId":project,"characterId":req.character_id,
        "workflowRevision":next.revision,"slot":req.slot,"version":version,"candidateSha256":candidate.sha256,
        "previousVersion":previous,"previousSha256":req.expected_approved_sha256,
        "note":note,"stageAdvanced":false,"reviewApproved":false}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore="requires native portable fixture with exact approved Texture groups"]
    fn exact_texture_correction_waits_for_human_and_keeps_approved_other_face() {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(temp.path().join("texture-correction-fixture"));
        let project=lib.restore(&seed).unwrap();
        let catalog=crate::characters::Catalog::open(&project.root).unwrap();
        let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
        let folder=card.path(&project.root);
        let draft=Route::open(&folder).unwrap().reopen(&folder,8).unwrap();
        let group=draft.group_run().unwrap().groups[0].id.clone();
        let partition=draft.group_run().unwrap().manifest.sha256.clone();
        let source=draft.source.clone();
        let slot=Slot::Texture(0,Face::Front);
        let other=Slot::Texture(0,Face::Back);
        let scope=|rev|ViewPromptScope{root:project.root.clone(),project:project.info.id.clone(),
            card:card.id.clone(),revision:rev,source:source.clone(),texture_group:Some(group.clone())};
        let (i,a)=draft.pending_texture(slot).unwrap();
        let front=scope(draft.revision).accept_texture_version(slot,i,&a.sha256,&partition).unwrap();
        let (i,a)=front.pending_texture(other).unwrap();
        let approved=scope(front.revision).accept_texture_version(other,i,&a.sha256,&partition).unwrap();
        let baseline=approved.get(slot).unwrap().clone();
        let other_original=approved.get(other).unwrap().clone();
        assert!(approved.texture_accepted(slot) && approved.texture_accepted(other));
        let inbox=project.root.join("production-image-inbox");
        fs::create_dir(&inbox).unwrap();
        let input=inbox.join("corrected-front.png");
        image::RgbImage::from_pixel(24,32,image::Rgb([45,92,171])).save(&input).unwrap();
        let replacement=fs::read(&input).unwrap();
        let sha=digest(&replacement);
        let note="Keep the silver trim. Darken only the inner panel.";
        let args=json!({"projectId":project.info.id,"characterId":card.id,
            "expectedRevision":approved.revision,"expectedSourceSha256s":source,"textureGroup":group,
            "expectedPartitionSha256":partition,"slot":slot.key(),"expectedApprovedSha256":baseline.sha256,
            "fileName":"corrected-front.png","expectedSha256":sha,"note":note});
        let call=|args|stage_texture_correction(&project.root,&project.info.id,serde_json::from_value(args).unwrap());
        let frozen=fs::read(folder.join(INDEX)).unwrap();
        let prior=fs::read(baseline.path(&folder)).unwrap();
        let sibling=fs::read(other_original.path(&folder)).unwrap();
        for (key,value) in [
            ("textureGroup",json!("unknown")),
            ("expectedPartitionSha256",json!("0".repeat(64))),
            ("expectedApprovedSha256",json!("0".repeat(64))),
            ("expectedRevision",json!(approved.revision+1)),
            ("fileName",json!("../corrected-front.png")),
            ("expectedSha256",json!("0".repeat(64))),
            ("note",json!("  ")),
        ] {
            let mut wrong=args.clone();wrong[key]=value;
            assert!(call(wrong).is_err(),"{key}");
            assert_eq!(fs::read(folder.join(INDEX)).unwrap(),frozen);
        }
        let result=if let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY"){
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
                    "name":"guided_correction_submit","arguments":args.clone()}}),
            ];
            let mut input=child.stdin.take().unwrap();
            for f in frames { writeln!(input,"{f}").unwrap(); }
            drop(input);
            let raw=child.wait_with_output().unwrap();
            assert!(raw.status.success());
            let replies=String::from_utf8(raw.stdout).unwrap().lines()
                .map(|line|serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>();
            assert_eq!(replies.len(),3);
            let body=|i:usize|serde_json::from_str::<Value>(replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            let discovery=body(1);
            assert!(discovery["data"]["textureCorrectionPrepare"]["acceptedSlots"].as_array().unwrap().iter()
                .any(|pin|pin["slot"]==slot.key() && pin["expectedApprovedSha256"]==baseline.sha256));
            let proposed=body(2);
            assert_eq!(proposed["ok"],true,"{proposed}");
            proposed["data"].clone()
        }else{call(args.clone()).unwrap()};
        assert_eq!(result["status"],"pending-review");
        assert_eq!(result["reviewApproved"],false);
        assert_eq!(result["stageAdvanced"],false);
        assert_eq!(result["previousSha256"],baseline.sha256);
        assert_eq!(result["note"],note);
        let staged=Route::open(&folder).unwrap();
        assert_eq!(staged.completed,8);
        assert!(staged.view_history(slot).any(|(_,a)|a.sha256==baseline.sha256));
        let (i,active)=staged.pending_texture(slot).unwrap();
        assert_eq!(active.sha256,sha);
        assert!(!staged.texture_accepted(slot));
        assert_eq!(staged.texture_correction_note(slot,None),Some(note));
        assert_eq!(staged.texture_correction_note(other,None),None);
        assert_eq!(staged.texture_correction_note(slot,Some(i-1)),None);
        assert!(staged.texture_accepted(other));
        assert_eq!(fs::read(baseline.path(&folder)).unwrap(),prior);
        assert_eq!(fs::read(other_original.path(&folder)).unwrap(),sibling);
        assert_eq!(fs::read(active.path(&folder)).unwrap(),replacement);
        let backup=lib.backup(&project,None).unwrap();
        let replica=lib.restore(&backup).unwrap();
        let copy=Route::read_owned_review_route(&replica.root,&card.id).unwrap();
        assert_eq!(copy.texture_correction_mcp_rows(),staged.texture_correction_mcp_rows());
        let restored_scope=ViewPromptScope {
            root:replica.root.clone(), project:replica.info.id.clone(), card:card.id.clone(),
            revision:copy.revision, source:copy.source.clone(), texture_group:Some(group.clone()),
        };
        let returned=restored_scope.reject_texture_version(slot,i,&sha,&partition).unwrap();
        assert_eq!(returned.texture_correction_note(slot,None),None);
        assert_eq!(returned.texture_correction_note(slot,Some(i)),Some(note));
        assert_eq!(returned.texture_correction_note(other,Some(i)),None);
        assert!(returned.texture_accepted(other));
        let approved=scope(staged.revision).accept_texture_version(slot,i,&sha,&partition).unwrap();
        assert!(approved.texture_accepted(slot) && approved.texture_accepted(other));
        assert_eq!(approved.texture_correction_mcp_rows()[0]["note"],note);
        assert_eq!(approved.texture_correction_mcp_rows()[0]["reviewApproved"],true);
    }
}
