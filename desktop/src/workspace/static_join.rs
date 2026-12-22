//! Adopt a bounded static join as a separate native Asset Review Candidate.
use super::*;
use crate::{assets_catalog,characters,projects,viewer_inspect,workbench_asset};
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use std::io::{self,Write};

const STORE:&str="static-join";
const BLEND:&str="joined.blend";
const REPORT:&str="audit.json";
const MAX_BLEND:u64=128*1024*1024;
const MAX_REPORT:u64=2*1024*1024;
type R<T>=Result<T,String>;

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct Receipt {
    pub request_sha256:String,
    pub blend_sha256:String,
    pub report_sha256:String,
    pub triangles:u64,
}

impl Receipt {
    pub(crate) fn valid(&self)->bool {
        [&self.request_sha256,&self.blend_sha256,&self.report_sha256].iter()
            .all(|d|characters::valid_digest(d)) && (1..=150_000).contains(&self.triangles)
    }
    pub(crate) fn paths(&self,folder:&Path,artifact:&str)->R<[(PathBuf,&str);2]>{
        if !self.valid() || !characters::valid_digest(artifact){
            return Err("Invalid saved static join provenance.".into());
        }
        let dir=folder.join(STORE).join(artifact);
        Ok([(dir.join(BLEND),self.blend_sha256.as_str()),(dir.join(REPORT),self.report_sha256.as_str())])
    }
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct StageRequest{
    project_id:String,
    id:String,
    expected_current_sha256:String,
    objects:Vec<String>,
}

fn hash(data:&[u8])->String{format!("{:x}",Sha256::digest(data))}
fn io_error(e:io::Error)->String{e.to_string()}

fn verify_pack(root:&Path,asset:&Path,artifact:&str,receipt:&Receipt)->R<()>{
    let rows=receipt.paths(asset,artifact)?;
    let parent=rows[0].0.parent().ok_or("Static join package folder missing.")?;
    if projects::directory(parent)?!=parent || fs::read_dir(parent).map_err(io_error)?.count()!=2{
        return Err("The saved static join package is missing or changed.".into());
    }
    for (file,sha) in rows{
        let rel=file.strip_prefix(root).map_err(|e|e.to_string())?;
        let (stream,len)=projects::checked_file(root,rel)?;
        let limit=if file.ends_with(REPORT){MAX_REPORT}else{MAX_BLEND};
        if !(16..=limit).contains(&len) || projects::stream(stream,io::sink(),len)?.1!=sha{
            return Err("Static join editable output or proof changed.".into());
        }
    }
    Ok(())
}

fn publish_pack(root:&Path,asset:&Path,artifact:&str,receipt:&Receipt,
    blend:&[u8],report:&[u8])->R<()>{
    use crate::production::CheckedCopyDirectory;
    let parent=asset.join(STORE); let target=parent.join(artifact);
    let relative=target.strip_prefix(root).map_err(|e|e.to_string())?;
    if projects::checked(root,relative)?.is_some(){
        return verify_pack(root,asset,artifact,receipt);
    }
    match fs::create_dir(&parent){
        Ok(())=>(),Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>(),Err(e)=>return Err(io_error(e)),
    }
    if projects::directory(&parent)?!=parent{return Err("Static join storage is not a regular project folder.".into());}
    let pinned=CheckedCopyDirectory::open(parent.clone(),true).map_err(io_error)?;
    let temp=tempfile::Builder::new().prefix(".pending-join-").tempdir_in(pinned.anchored()).map_err(io_error)?;
    let visible=parent.join(temp.path().file_name().ok_or("Static join stage name missing.")?);
    let stage=CheckedCopyDirectory::open(temp.path().into(),false).map_err(io_error)?;
    stage.current(&visible).map_err(io_error)?;
    for (name,bytes) in [(BLEND,blend),(REPORT,report)]{
        let mut f=fs::OpenOptions::new().write(true).create_new(true).open(stage.anchored().join(name)).map_err(io_error)?;
        f.write_all(bytes).and_then(|_|f.sync_all()).map_err(io_error)?;
        let expected=if name==BLEND{&receipt.blend_sha256}else{&receipt.report_sha256};
        let rel=visible.strip_prefix(root).map_err(|e|e.to_string())?.join(name);
        let (file,size)=projects::checked_file(root,&rel)?;
        if size!=bytes.len() as u64 || projects::stream(file,io::sink(),size)?.1!=*expected{
            return Err("Staged static join package changed during verification.".into());
        }
    }
    projects::sync_dir(&visible);
    let parent_stamp=pinned.current(&parent).map_err(io_error)?;
    stage.current(&visible).map_err(io_error)?;
    crate::production::publish_reference_folder_checked(&visible,&target,&parent_stamp)
        .map_err(|_|"The saved static join package could not be published without replacing files.")?;
    let _=temp.keep();
    projects::sync_dir(&parent);
    verify_pack(root,asset,artifact,receipt)
}

pub(crate) fn stage(root:&Path,project:&str,req:StageRequest)->R<Value>{
    if req.project_id!=project{return Err("The requested project does not match this session.".into());}
    if !assets_catalog::valid_id(&req.id) || !characters::valid_digest(&req.expected_current_sha256){
        return Err("Use the exact Current native Asset card and its SHA-256.".into());
    }
    let request=workbench_asset::Request{root:root.into(),asset:req.id,
        slot:Slot::Current,digest:req.expected_current_sha256};
    let (open,scene)=request.open()?;
    drop(scene);
    let asset=open.request.folder();
    let snapshot=viewer_inspect::review(root,&asset)?;
    let request_sha=hash(&serde_json::to_vec(&req.objects).map_err(|e|e.to_string())?);
    let respond=|artifact:&str,receipt:&Receipt,replayed:bool|json!({
        "projectId":project,"assetId":open.request.asset,"parentArtifactId":open.request.digest,
        "artifactId":artifact,"status":"pending-review","approved":false,"idempotent":replayed,
        "triangles":receipt.triangles,"joinReceipt":receipt,
        "editableBundle":format!("assets/{}/{STORE}/{artifact}",open.request.asset)
    });
    if let Some(candidate)=&snapshot.candidate{
        let proof=candidate.manual_version.as_ref()
            .filter(|m|m.baseline_sha256==open.request.digest)
            .and_then(|m|m.static_join.as_ref()).filter(|r|r.request_sha256==request_sha)
            .ok_or("Resolve the existing Candidate before preparing another static join.")?;
        return open.with_note_target(||{
            if viewer_inspect::review(root,&asset)?!=snapshot{return Err("Review changed while checking existing join.".into());}
            let member=candidate.path(Path::new("assets").join(&open.request.asset).as_path());
            let (file,len)=projects::checked_file(root,&member)?;
            if len==0 || len>MAX_BLEND || projects::stream(file,io::sink(),len)?.1!=candidate.id(){
                return Err("The saved joined GLB changed.".into());
            }
            verify_pack(root,&asset,candidate.id(),proof)?;
            Ok(respond(candidate.id(),proof,true))
        });
    }
    open.check_approved_current()?;
    let joined=crate::production::static_join::verified_static_join(open.encoded(),&open.request.digest,&req.objects)?;
    let artifact=hash(&joined.glb);
    if artifact==open.request.digest || snapshot.previous.as_ref().is_some_and(|r|r.id()==artifact)
        || snapshot.archived().iter().any(|r|r.id()==artifact){
        return Err("This exact joined GLB already exists in the saved history.".into());
    }
    let report=serde_json::to_vec_pretty(&joined.proof).map_err(|e|e.to_string())?;
    if report.len() as u64>MAX_REPORT{return Err("The static join proof is oversized.".into());}
    let receipt=Receipt{request_sha256:request_sha,blend_sha256:hash(&joined.blend),
        report_sha256:hash(&report),triangles:joined.proof["triangles"].as_u64().unwrap_or(0)};
    if !receipt.valid(){return Err("The static join report is invalid.".into());}
    open.with_note_target(||{
        open.check_approved_current()?;
        if viewer_inspect::review(root,&asset)?!=snapshot {
            return Err("Review changed while the join was running; nothing was adopted.".into());
        }
        publish_pack(root,&asset,&artifact,&receipt,&joined.blend,&report)?;
        let revision=Revision{id:artifact.clone(),name:"Joined static asset.glb".into(),
            prop_return:None,texture_edit:None,geometry_edit:None,
            manual_version:Some(manual_versions::ManualVersion{asset_id:open.request.asset.clone(),
                baseline_sha256:open.request.digest.clone(),static_transform:None,static_join:Some(receipt.clone()),fbx_source:None,obj_source:None,gltf_source:None,zip_source:None})};
        snapshot.stage_audited_candidate_locked(&asset,&joined.glb,revision)?;
        Ok(respond(&artifact,&receipt,false))
    })
}
