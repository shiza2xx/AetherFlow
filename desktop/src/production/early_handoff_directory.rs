//! Native managed directory for the exact current mesh/segmentation handoff.
//! Preparing these bytes is not permission to advance the production stage.
use super::{Artifact, Route, STEPS, R, digest, err, early_handoff_slots, groups::*, owned_dir, sync_dir, valid_digest};
use super::{rig::RigMcpScope, staged_return::Scope};
use crate::projects;
use serde::Deserialize;
use serde_json::{Value,json};
use super::view_pairing::{recheck_view_sources,verified_view_sources};
use std::{fs,io::{self,Write},path::Path};

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct Request {
    project_id:String,
    id:String,
    expected_revision:u64,
    expected_receipt_sha256:String,
}

struct Member<'a>{slot:String, filename:String, artifact:&'a Artifact}
struct Spec<'a>{files:Vec<Member<'a>>, manifest:Vec<u8>, sha256:String}

impl<'a> Spec<'a>{
    fn new(route:&'a Route,references:&[String])->R<Self>{
        let slots=early_handoff_slots(route.completed).ok_or("Open the exact active mesh or segmentation handoff.")?;
        let mut files=Vec::with_capacity(slots.len());
        for slot in slots{
            let artifact=route.get(slot).ok_or("A required handoff input is missing.")?;
            let role=slot.key();
            let filename=format!("{role}.{}",artifact.extension);
            files.push(Member{slot:role,filename,artifact});
        }
        let bound=files.iter().map(|m|json!({"slot":m.slot,"path":m.filename,
            "sha256":m.artifact.sha256,"bytes":m.artifact.bytes})).collect::<Vec<_>>();
        let manifest=serde_json::to_vec_pretty(&json!({"format":1,"step":STEPS[route.completed].0,
            "orderedSourceSha256s":references,"files":bound})).map_err(err)?;
        let sha256=digest(&manifest);
        Ok(Self{files,manifest,sha256})
    }

    fn verify(&self,root:&Path,dir:&Path)->R<()>{
        let relative=dir.strip_prefix(root).map_err(err)?;
        if projects::directory(dir)?!=dir || fs::read_dir(dir).map_err(err)?.count()!=self.files.len()+1 {
            return Err("The managed early handoff is not its exact verified directory.".into());
        }
        let check=|name:&str,bytes:u64,sha:&str|->R<()>{
            let (file,size)=projects::checked_file(root,&relative.join(name))?;
            if size!=bytes || projects::stream(file,io::sink(),bytes)?.1!=sha{
                return Err("A managed early handoff file does not match its saved bytes.".into());
            }
            Ok(())
        };
        for m in &self.files{ check(&m.filename,m.artifact.bytes,&m.artifact.sha256)?; }
        check("handoff.json",self.manifest.len() as u64,&self.sha256)
    }

    fn response_files(&self)->Vec<Value>{
        self.files.iter().map(|m|json!({"slot":m.slot,"name":m.filename,
            "sha256":m.artifact.sha256,"bytes":m.artifact.bytes})).collect()
    }
}

pub(super) fn prepare_arguments(project:&str, id:&str, route:&Route,references:&[String])->R<Value>{
    let spec=Spec::new(route,references)?;
    Ok(json!({"mode":"early","projectId":project,"id":id,
        "expectedRevision":route.revision,"expectedReceiptSha256":spec.sha256}))
}

pub(crate) fn export_current(root:&Path,session:&str,req:Request)->R<Value>{
    if req.project_id!=session{return Err("The requested project does not match this session.".into());}
    if !valid_digest(&req.expected_receipt_sha256){return Err("Use the exact prepared early handoff receipt SHA-256.".into());}
    let bound=RigMcpScope::new(root,session,&req.id,req.expected_revision)?;
    let (references,route)=bound.load()?;
    let spec=Spec::new(&route,&references)?;
    if spec.sha256!=req.expected_receipt_sha256 {
        return Err("The prepared early handoff receipt no longer matches the active route.".into());
    }
    let local=Scope::new(root,session,&req.project_id,&req.id,req.expected_revision,&references)?;
    let guards=local.lock_for_commit(&route)?;
    let mut stamps=Vec::with_capacity(spec.files.len());
    for m in &spec.files {stamps.push((m.artifact,bound.verify(m.artifact,io::sink(),&m.slot)?));}
    let depth=if route.completed==3 {route.verified_depth_views(&local.folder)?}else{Vec::new()};
    let source=if route.completed==3{Some(verified_view_sources(&local,&req.id,&references)?)}else{None};
    let recheck=||->R<()>{
        bound.recheck(&references,&route,&stamps)?;
        if let Some(source)=&source{recheck_view_sources(&local,source)?;}
        for stamp in &depth{
            stamp.recheck(&local.folder).map_err(|_|"A Color or Depth input changed while exporting the package.")?;
        }
        Ok(())
    };
    let parent=local.folder.join("early-handoffs");
    let directory=parent.join(&spec.sha256);
    let relative=directory.strip_prefix(root).map_err(err)?;
    let existed=projects::checked(root,relative)?.is_some();
    if existed{
        spec.verify(root,&directory).map_err(|_|"The existing early handoff directory is not exact; no file was overwritten.")?;
        recheck()?;
    }else{
        owned_dir(&parent,true)?;
        let work=tempfile::Builder::new().prefix(".early-handoff-").tempdir_in(&parent).map_err(err)?;
        for m in &spec.files{
            copy_checked(&m.artifact.path(&local.folder),&work.path().join(&m.filename),m.artifact)?;
        }
        let mut file=fs::OpenOptions::new().write(true).create_new(true).open(work.path().join("handoff.json")).map_err(err)?;
        file.write_all(&spec.manifest).and_then(|_|file.sync_all()).map_err(err)?;
        drop(file);
        spec.verify(root,work.path())?;
        sync_dir(work.path());
        recheck()?;
        owned_dir(&parent,false)?;
        super::publish_reference_folder(work.path(),&directory).map_err(err)?;
        sync_dir(&parent);
        spec.verify(root,&directory)?;
    }
    drop(guards);
    let path=relative.to_str().ok_or("Invalid managed handoff path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":session,"characterId":req.id,"revision":route.revision,"scope":"activeEarlyHandoff",
        "receiptSha256":spec.sha256,"packageDirectory":path,"files":spec.response_files(),
        "status":if existed{"already-intact"}else{"materialized-exact"},
        "stageAdvanced":false,"newReceiptRegistered":false,"startsBlender":false}))
}
