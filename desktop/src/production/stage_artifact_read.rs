//! Read one exact saved Character slot, never an arbitrary artifact path.
use super::{Artifact, R, Route, Slot, slot_for, staged_return::Scope, valid_digest};
use crate::{projects, viewer_inspect};
use serde::Deserialize;
use serde_json::{Value,json};

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct Request {
    project_id:String,
    id:String,
    expected_revision:u64,
    expected_source_sha256s:Vec<String>,
    stage_slot:String,
    artifact_id:String,
    version:usize,
}

fn review_state(route:&Route,slot:Slot,index:usize,length:usize)->&'static str{
    let floor=route.floors.get(&slot.key()).copied().unwrap_or(0);
    if index<floor {"earlier"}
    else if route.mesh_version_rejected(slot,index) ||
        route.texture_version_rejected(slot,index) || route.return_version_rejected(slot,index)
    {"returned"}
    else if index+1==length {"current"}
    else {"retained"}
}

fn row(route:&Route,slot:Slot,index:usize,entries:&[Artifact])->Value{
    let a=&entries[index];
    json!({"version":index,"sha256":a.sha256,"name":a.original,
        "format":a.extension,"sizeBytes":a.bytes,"state":review_state(route,slot,index,entries.len())})
}

pub(crate) fn read(root:&std::path::Path,project:&str,request:Request,verify:bool)->R<Value>{
    if !valid_digest(&request.artifact_id) || request.version>127{
        return Err("Pass the exact saved Character slot version and SHA-256.".into());
    }
    let slot=slot_for(&request.stage_slot).ok_or("Choose an exact registered production slot.")?;
    let scope=Scope::new(root,project,&request.project_id,&request.id,request.expected_revision,
        &request.expected_source_sha256s)?;
    let route=scope.load()?;
    let entries=route.items.get(&slot.key()).ok_or("No saved artifacts in this Character stage slot.")?;
    let selected=entries.get(request.version).filter(|a|a.sha256==request.artifact_id)
        .ok_or("That SHA-256 does not match the exact saved Character slot version.")?;
    let mut result=json!({"scope":"savedCharacterStageSlot","projectId":project,"characterId":request.id,
        "revision":route.revision,"stageSlot":request.stage_slot,"artifactId":request.artifact_id,
        "selected":row(&route,slot,request.version,entries),"byteVerification":"notChecked"});
    if verify {
        let asset=selected.path(&scope.folder);
        let path=asset.strip_prefix(root).map_err(|_|"Character artifact is outside the project.")?;
        let open=||projects::checked_file(root,path).map_err(|_|"Cannot open the exact Character artifact as a local file.");
        let (file,len)=open()?;
        let info=file.metadata().map_err(|_|"Cannot read Character artifact metadata.")?;
        if len!=selected.bytes || projects::stream(file,std::io::sink(),len)
            .map_err(|_|"Cannot verify Character artifact bytes.")?.1!=selected.sha256
        {return Err("The saved Character artifact does not match its SHA-256 and size.".into());}
        let (reopened,reopened_len)=open()?;
        if reopened_len!=len || !viewer_inspect::same_object(&info,&reopened.metadata()
            .map_err(|_|"Cannot recheck Character artifact metadata.")?)
        {return Err("The Character artifact changed during verification.".into());}
        result["byteVerification"]=json!("sha256Matched");
    }else{
        result["versions"]=json!((0..entries.len()).map(|i|row(&route,slot,i,entries)).collect::<Vec<_>>());
    }
    if scope.load()?!=route{return Err("The production route changed during the artifact read.".into());}
    Ok(result)
}
