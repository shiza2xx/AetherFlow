//! Portable, project-owned Character request attachments. Produced from the
//! exact persisted brush/Color proof, never a supplied path or a texture edit.
use super::*;

pub(super) const MAX_PACKAGES:usize=8;
const MAX_TOTAL:u64=100*1024*1024+256*1024;

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(super) struct MaskedRequest {
    /// Intent omits the ephemeral route counter and includes the exact source,
    /// draft bytes, map binding, approved Color pins and normalized issue.
    pub(super) intent_sha256:String,
    pub(super) source_sha256:String,
    pub(super) map_sha256:String,
    pub(super) original:Artifact,
    pub(super) marked:Artifact,
    pub(super) mask:Artifact,
    pub(super) manifest:Artifact,
    pub(super) request:Artifact,
}
impl MaskedRequest {
    pub(super) fn valid(&self)->bool {
        let shape=|a:&Artifact, ext:&str, name:&str| groups::artifact_shape(a,ext)
            && a.original==name && a.triangles.is_none();
        valid_digest(&self.intent_sha256) && valid_digest(&self.source_sha256)
            && valid_digest(&self.map_sha256) && self.original.sha256==self.map_sha256
            && (shape(&self.original,"png","map-01-original.png") || shape(&self.original,"jpg","map-01-original.jpg"))
            && shape(&self.marked,"png","map-01-marked.png")
            && shape(&self.mask,"png","map-01-mask.png")
            && shape(&self.manifest,"json","texture-repair-manifest.json") && self.manifest.bytes<=48*1024
            && shape(&self.request,"md","request.md") && self.request.bytes<=48*1024
            && self.artifacts().iter().try_fold(0u64,|sum,a|sum.checked_add(a.bytes))
                .is_some_and(|bytes|bytes<=MAX_TOTAL)
    }
    pub(super) fn artifacts(&self)->[&Artifact;5] {
        [&self.original,&self.marked,&self.mask,&self.manifest,&self.request]
    }
}

use super::character_brush_book::{CharacterBrushQuery, resolve_current_draft};
use crate::{projects,workbench::MapRequest};
use serde_json::{Value,json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct PrepareCharacterMasked {
    project_id:String,
    character_id:String,
    expected_revision:u64,
    artifact_id:String,
    draft_sha256:String,
    note:String,
}

fn relative_summary(r:&MaskedRequest,folder:&Path,project:&str,character:&str,revision:u64,replayed:bool)->R<Value> {
    Ok(json!({
        "scope":"localCharacterTextureRepair", "projectId":project,"characterId":character,
        "workflowRevision":revision,"artifactId":r.source_sha256,"mapSha256":r.map_sha256,
        "requestId":r.intent_sha256,"request":attachment_summary(&r.request,folder)?,
        "manifest":attachment_summary(&r.manifest,folder)?,"mask":attachment_summary(&r.mask,folder)?,
        "original":attachment_summary(&r.original,folder)?,"marked":attachment_summary(&r.marked,folder)?,
        "replayed":replayed,"status":if replayed {"already-intact"}else{"prepared-only"},
        "repairPerformed":false,"sendsToProvider":false,"stageAdvanced":false,"sourceChanged":false,
        "startsAgent":false,"usesLocalBlenderInspection":!replayed
    }))
}

fn attachment_summary(a:&Artifact,folder:&Path)->R<Value> {
    let f=a.path(folder);
    let text=f.to_str().ok_or("Invalid managed repair attachment path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"file":text,"sha256":a.sha256,"bytes":a.bytes,"name":a.original}))
}

fn from_bytes(name:&str,extension:&str,bytes:&[u8])->Artifact {
    Artifact{sha256:digest(bytes),original:name.into(),extension:extension.into(),bytes:bytes.len() as u64,triangles:None}
}

fn read_scratch_image(root:&Path,record:&Value,name:&str,second:Option<&str>)->R<(Artifact,Vec<u8>)> {
    let leaf=record["path"].as_str().filter(|v|*v==name||second==Some(*v))
        .ok_or("The temporary mask package did not provide the expected image.")?;
    let ext=if leaf.ends_with(".jpg"){"jpg"}else{"png"};
    let bytes=record["bytes"].as_u64().filter(|n|(1..=MAX_TOTAL).contains(n))
        .ok_or("A temporary mask attachment is outside the byte limit.")?;
    let src=projects::open_regular_member(root,Path::new(leaf))?;
    if src.metadata().map_err(err)?.len()!=bytes{return Err("The temporary mask attachment changed size.".into());}
    let mut data=Vec::new(); let (_,hash)=projects::stream(src,&mut data,bytes)?;
    if record["sha256"]!=hash {return Err("The temporary map attachment changed bytes.".into());}
    let f=from_bytes(leaf,ext,&data);
    Ok((f,data))
}

pub(crate) fn prepare_character_masked(root:&Path,project:&str,q:PrepareCharacterMasked)->R<Value>{
    if q.project_id!=project || !valid_digest(&q.draft_sha256) {
        return Err("Use the exact native Character brush draft in this project.".into());
    }
    let note=q.note.trim();
    let query=CharacterBrushQuery{
        project_id:project.into(),character_id:q.character_id.clone(),expected_revision:q.expected_revision,
        artifact_id:q.artifact_id.clone(),draft_sha256:Some(q.draft_sha256.clone()),offset:0,limit:1,
        stroke_offset:None,stroke_limit:None,
    };
    let book=resolve_current_draft(root,project,&query)?;
    let (refs,route)=super::rig::RigMcpScope::new(root,project,&q.character_id,q.expected_revision)?.load()?;
    let (color,pins)=super::character_workbench_brief::masked_texture_context(
        root,project,&q.character_id,q.expected_revision,&q.artifact_id,note)?;
    let guard=super::staged_return::Scope::new(root,project,project,&q.character_id,q.expected_revision,&refs)?;
    let folder=Path::new("characters").join(&q.character_id);
    let dir=root.join(&folder);
    let map: &MapRequest=book.map_request();
    // Exclude workflow/book counters; identical current source+draft+refs/issue
    // should recover the same registered artifact even after refresh.
    let intent=json!({"format":1,"context":color,"map":map,"strokes":book.strokes()});
    let intent_sha256=digest(&serde_json::to_vec(&intent).map_err(err)?);
    if let Some(existing)=route.masked_requests.iter().find(|r|r.intent_sha256==intent_sha256) {
        let _live=guard.lock_for_commit(&route)?;
        return book.with_index_guard(||{
            pins.recheck(root)?;
            for a in existing.artifacts() {
                check_artifact(&dir,a).map_err(|_|"The existing Character request is incomplete or changed; nothing was overwritten.")?;
            }
            relative_summary(existing,&folder,project,&q.character_id,route.revision,true)
        });
    }
    if route.masked_requests.len()>=MAX_PACKAGES {
        return Err("This Character has reached its saved masked repair request limit.".into());
    }
    let staged=super::character_texture_package::prepare_character_texture_map(
        root,project,&q.character_id,q.expected_revision,&q.artifact_id,&map.material,map.channel,&map.payload_sha256,book.strokes()
    )?;
    let (original,original_bytes)=read_scratch_image(staged.folder(),&staged.manifest["original"],"map-01-original.png",Some("map-01-original.jpg"))?;
    let (marked,marked_bytes)=read_scratch_image(staged.folder(),&staged.manifest["marked"],"map-01-marked.png",None)?;
    let (mask,mask_bytes)=read_scratch_image(staged.folder(),&staged.manifest["mask"],"map-01-mask.png",None)?;
    let payload=json!({"format":1,"kind":"projectCharacterMaskedTextureRequest","intentSha256":intent_sha256,
        "source":color["source"],"colorContext":color,"map":map,
        "selectedPixels":staged.manifest["selectedPixels"],
        "original":attachment_summary(&original,&folder)?, "marked":attachment_summary(&marked,&folder)?,
        "mask":attachment_summary(&mask,&folder)?,
        "stageAdvanced":false,"startsAgent":false,"appliesRepair":false});
    let manifest_bytes=serde_json::to_vec_pretty(&payload).map_err(err)?;
    let manifest=from_bytes("texture-repair-manifest.json","json",&manifest_bytes);
    let pretty=std::str::from_utf8(&manifest_bytes).map_err(err)?;
    let text=format!("# Character texture repair request

Only the named map is selected. White mask pixels select the repair; keep black-mask pixels and alpha unchanged. All attachment and Color paths are relative to the managed project root. Do not change the source BLEND. Submit an independently verified candidate for human review. This file does not start or authorize an agent.

```json
{pretty}
```
");
    let request=from_bytes("request.md","md",text.as_bytes());
    let record=MaskedRequest {intent_sha256,source_sha256:q.artifact_id.clone(),map_sha256:map.payload_sha256.clone(),
        original,marked,mask,manifest,request};
    if !record.valid(){
        return Err("The generated exact Character repair package exceeds its format or byte budget.".into());
    }
    let mut next=route.clone();
    next.masked_requests.push(record);
    next.validate()?;
    if serde_json::to_vec_pretty(&next).map_err(err)?.len() as u64>MAX_INDEX{
        return Err("The production index has no room for another Character repair request.".into());
    }
    let _live=guard.lock_for_commit(&route)?;
    book.with_index_guard(||{
        pins.recheck(root).map_err(|_|"The approved Color context changed; no request was registered.")?;
        let record=next.masked_requests.last().ok_or("The prepared repair package was not indexed.")?;
        let artifacts=record.artifacts();
        let payloads=[original_bytes.as_slice(),marked_bytes.as_slice(),mask_bytes.as_slice(),manifest_bytes.as_slice(),text.as_bytes()];
        // Refuse any damaged existing content-addressed file before writing a
        // new part, then register only after all five outputs are complete.
        for a in &artifacts {
            if projects::checked(root,&a.path(&folder))?.is_some() {check_artifact(&dir,a)?;}
        }
        for (a,bytes) in artifacts.into_iter().zip(payloads) {
            store_bytes(&dir,a,bytes)?;
            check_artifact(&dir,a)?;
        }
        next.save(&dir)?;
        let saved=next.masked_requests.last().ok_or("The saved repair package is missing.")?;
        relative_summary(saved,&folder,project,&q.character_id,next.revision,false)
    })
}
