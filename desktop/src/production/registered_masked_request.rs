//! Portable, project-owned Character request attachments. Produced from the
//! exact persisted brush/Color proof, never a supplied path or a texture edit.
use super::*;

pub(super) const MAX_PACKAGES:usize=8;
const MAX_TOTAL:u64=100*1024*1024+256*1024;
const MAX_MAPS:usize=8;
const MAX_BATCH_PIXELS:u64=32*1024*1024;

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
struct PackageMap {
    map_sha256:String,
    original:Artifact,
    marked:Artifact,
    mask:Artifact,
}
impl PackageMap {
    fn validate(&self,n:usize)->bool {
        let prefix=format!("map-{n:02}");
        let shape=|a:&Artifact, ext:&str, name:&str| groups::artifact_shape(a,ext)
            && a.original==format!("{prefix}-{name}.{ext}") && a.triangles.is_none();
        valid_digest(&self.map_sha256) && self.original.sha256==self.map_sha256
            && (shape(&self.original,"png","original") || shape(&self.original,"jpg","original"))
            && shape(&self.marked,"png","marked") && shape(&self.mask,"png","mask")
    }
    fn artifacts(&self)->[&Artifact;3]{[&self.original,&self.marked,&self.mask]}
}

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
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    extra_maps:Vec<PackageMap>,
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
            && self.extra_maps.len()<MAX_MAPS
            && self.extra_maps.iter().enumerate().all(|(i,map)|map.validate(i+2))
            && self.artifacts().try_fold(0u64,|sum,a|sum.checked_add(a.bytes))
                .is_some_and(|bytes|bytes<=MAX_TOTAL)
    }
    pub(super) fn artifacts(&self)->impl Iterator<Item=&Artifact> {
        [&self.original,&self.marked,&self.mask].into_iter()
            .chain(self.extra_maps.iter().flat_map(PackageMap::artifacts))
            .chain([&self.manifest,&self.request])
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
    draft_sha256:Option<String>,
    draft_sha256s:Option<Vec<String>>,
    note:String,
}

fn relative_summary(r:&MaskedRequest,folder:&Path,project:&str,character:&str,revision:u64,replayed:bool)->R<Value> {
    let mut result=json!({
        "scope":"localCharacterTextureRepair", "projectId":project,"characterId":character,
        "workflowRevision":revision,"artifactId":r.source_sha256,"mapSha256":r.map_sha256,
        "requestId":r.intent_sha256,"request":attachment_summary(&r.request,folder)?,
        "manifest":attachment_summary(&r.manifest,folder)?,"mask":attachment_summary(&r.mask,folder)?,
        "original":attachment_summary(&r.original,folder)?,"marked":attachment_summary(&r.marked,folder)?,
        "replayed":replayed,"status":if replayed {"already-intact"}else{"prepared-only"},
        "repairPerformed":false,"sendsToProvider":false,"stageAdvanced":false,"sourceChanged":false,
        "startsAgent":false,"usesLocalBlenderInspection":!replayed
    });
    if !r.extra_maps.is_empty(){
        let mut rows=vec![json!({"mapSha256":r.map_sha256,"original":result["original"],
            "marked":result["marked"],"mask":result["mask"]})];
        for m in &r.extra_maps {
            rows.push(json!({"mapSha256":m.map_sha256,"original":attachment_summary(&m.original,folder)?,
                "marked":attachment_summary(&m.marked,folder)?,"mask":attachment_summary(&m.mask,folder)?}));
        }
        result["maps"]=json!(rows);
    }
    Ok(result)
}

fn attachment_summary(a:&Artifact,folder:&Path)->R<Value> {
    let f=a.path(folder);
    let text=f.to_str().ok_or("Invalid managed repair attachment path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"file":text,"sha256":a.sha256,"bytes":a.bytes,"name":a.original}))
}

fn from_bytes(name:&str,extension:&str,bytes:&[u8])->Artifact {
    Artifact{sha256:digest(bytes),original:name.into(),extension:extension.into(),bytes:bytes.len() as u64,triangles:None}
}

fn read_scratch_image(root:&Path,record:&Value,name:&str,second:Option<&str>,ordinal:usize,budget:&mut u64)->R<(Artifact,Vec<u8>)> {
    let leaf=record["path"].as_str().filter(|v|*v==name||second==Some(*v))
        .ok_or("The temporary mask package did not provide the expected image.")?;
    let ext=if leaf.ends_with(".jpg"){"jpg"}else{"png"};
    let bytes=record["bytes"].as_u64().filter(|n|(1..=*budget).contains(n))
        .ok_or("A temporary mask attachment is outside the byte limit.")?;
    let src=projects::open_regular_member(root,Path::new(leaf))?;
    if src.metadata().map_err(err)?.len()!=bytes{return Err("The temporary mask attachment changed size.".into());}
    let mut data=Vec::new(); let (_,hash)=projects::stream(src,&mut data,bytes)?;
    if record["sha256"]!=hash {return Err("The temporary map attachment changed bytes.".into());}
    *budget-=bytes;
    let output_name=leaf.replacen("map-01-",&format!("map-{ordinal:02}-"),1);
    let f=from_bytes(&output_name,ext,&data);
    Ok((f,data))
}

pub(crate) fn prepare_character_masked(root:&Path,project:&str,q:PrepareCharacterMasked)->R<Value>{
    let tokens=match (q.draft_sha256.as_ref(),q.draft_sha256s.as_ref()) {
        (Some(one),None)=>std::slice::from_ref(one),
        (None,Some(many)) if (2..=MAX_MAPS).contains(&many.len())=>many.as_slice(),
        _=>return Err("Select one draft receipt or two to eight distinct draft receipts.".into()),
    };
    let unique:std::collections::BTreeSet<_>=tokens.iter().collect();
    if q.project_id!=project || unique.len()!=tokens.len() || tokens.iter().any(|id|!valid_digest(id)) {
        return Err("Use distinct exact native Character brush drafts in this project.".into());
    }
    let note=q.note.trim();
    let mut books=Vec::with_capacity(tokens.len());
    for token in tokens {
        let query=CharacterBrushQuery{
            project_id:project.into(),character_id:q.character_id.clone(),expected_revision:q.expected_revision,
            artifact_id:q.artifact_id.clone(),draft_sha256:Some(token.clone()),offset:0,limit:1,
            stroke_offset:None,stroke_limit:None,
        };
        books.push(resolve_current_draft(root,project,&query)?);
    }
    let key=|map:&MapRequest| -> R<Vec<u8>> {serde_json::to_vec(map).map_err(err)};
    let mut books=books.into_iter().map(|book|Ok((key(book.map_request())?,book))).collect::<R<Vec<_>>>()?;
    books.sort_by(|a,b|a.0.cmp(&b.0));
    let book=&books[0].1;
    if books.iter().any(|(_,b)|!book.shares_index_snapshot(b)) {
        return Err("The saved Character brush book changed. Refresh all draft receipts.".into());
    }
    let physical_images=books.iter().map(|(_,b)|b.map_request().image.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if physical_images.len()!=books.len() {
        return Err("Choose only one draft per packed image. Multiple bindings of the same image cannot carry conflicting masks.".into());
    }
    if books.iter().map(|(_,b)|b.map_request()).any(|m|
            !crate::workbench_markup_export::character_mask_size_supported(m.width,m.height))
        || books.iter().map(|(_,b)|b.map_request()).map(|m|u64::from(m.width)*u64::from(m.height)).sum::<u64>()>MAX_BATCH_PIXELS {
        return Err("Select distinct supported map bindings within the full-size mask pixel budget.".into());
    }
    let (refs,route)=super::rig::RigMcpScope::new(root,project,&q.character_id,q.expected_revision)?.load()?;
    let (color,pins)=super::character_workbench_brief::masked_texture_context(
        root,project,&q.character_id,q.expected_revision,&q.artifact_id,note)?;
    let guard=super::staged_return::Scope::new(root,project,project,&q.character_id,q.expected_revision,&refs)?;
    let folder=Path::new("characters").join(&q.character_id);
    let dir=root.join(&folder);
    // Exclude workflow/book counters; identical current source+draft+refs/issue
    // should recover the same registered artifact even after refresh.
    let intent=if books.len()==1 {json!({"format":1,"context":color,"map":book.map_request(),"strokes":book.strokes()})}
        else {json!({"format":2,"context":color,"targets":books.iter().map(|(_,b)|
            json!({"map":b.map_request(),"strokes":b.strokes()})).collect::<Vec<_>>()})};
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
    let mut map_records=Vec::with_capacity(books.len());
    let mut map_payloads=Vec::with_capacity(books.len()*3);
    let mut targets=Vec::with_capacity(books.len());
    let mut bytes_budget=MAX_TOTAL;
    for (i,(_,draft)) in books.iter().enumerate() {
        let map=draft.map_request();let n=i+1;
        let staged=super::character_texture_package::prepare_character_texture_map(
            root,project,&q.character_id,q.expected_revision,&q.artifact_id,&map.material,map.channel,&map.payload_sha256,draft.strokes()
        )?;
        let (original,original_bytes)=read_scratch_image(staged.folder(),&staged.manifest["original"],"map-01-original.png",Some("map-01-original.jpg"),n,&mut bytes_budget)?;
        let (marked,marked_bytes)=read_scratch_image(staged.folder(),&staged.manifest["marked"],"map-01-marked.png",None,n,&mut bytes_budget)?;
        let (mask,mask_bytes)=read_scratch_image(staged.folder(),&staged.manifest["mask"],"map-01-mask.png",None,n,&mut bytes_budget)?;
        targets.push(json!({"map":map,"uvBinding":staged.manifest["uvBinding"],
            "selectedPixels":staged.manifest["selectedPixels"],"original":attachment_summary(&original,&folder)?,
            "marked":attachment_summary(&marked,&folder)?,"mask":attachment_summary(&mask,&folder)?}));
        map_records.push(PackageMap{map_sha256:map.payload_sha256.clone(),original,marked,mask});
        map_payloads.extend([original_bytes,marked_bytes,mask_bytes]);
    }
    let mut payload=json!({"format":if targets.len()==1{1}else{2},"kind":"projectCharacterMaskedTextureRequest","intentSha256":intent_sha256,
        "source":color["source"],"colorContext":color,
        "stageAdvanced":false,"startsAgent":false,"appliesRepair":false});
    if targets.len()==1 {
        let target=targets.pop().unwrap();
        for k in ["map","selectedPixels","original","marked","mask"] {payload[k]=target[k].clone();}
    }else{payload["targets"]=json!(targets);}
    let manifest_bytes=serde_json::to_vec_pretty(&payload).map_err(err)?;
    let manifest=from_bytes("texture-repair-manifest.json","json",&manifest_bytes);
    let pretty=std::str::from_utf8(&manifest_bytes).map_err(err)?;
    let scope_line=if books.len()==1 {"Only the named map is selected."}
        else {"Only the named maps are selected. Use each map's own mask; do not reuse one map's mask for another."};
    let text=format!("# Character texture repair request

{scope_line} White mask pixels select the repair; keep black-mask pixels and alpha unchanged. All attachment and Color paths are relative to the managed project root. Do not change the source BLEND. Submit an independently verified candidate for human review. This file does not start or authorize an agent.

```json
{pretty}
```
");
    let request=from_bytes("request.md","md",text.as_bytes());
    let mut iter=map_records.into_iter();
    let first=iter.next().ok_or("The repair package has no maps.")?;
    let record=MaskedRequest {intent_sha256,source_sha256:q.artifact_id.clone(),map_sha256:first.map_sha256,
        original:first.original,marked:first.marked,mask:first.mask,manifest,request,extra_maps:iter.collect()};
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
        let payloads=map_payloads.iter().map(Vec::as_slice).chain([manifest_bytes.as_slice(),text.as_bytes()]);
        // Refuse any damaged existing content-addressed file before writing a
        // new part, then register only after all five outputs are complete.
        for a in record.artifacts() {
            if projects::checked(root,&a.path(&folder))?.is_some() {check_artifact(&dir,a)?;}
        }
        for (a,bytes) in artifacts.zip(payloads) {
            store_bytes(&dir,a,bytes)?;
            check_artifact(&dir,a)?;
        }
        next.save(&dir)?;
        let saved=next.masked_requests.last().ok_or("The saved repair package is missing.")?;
        relative_summary(saved,&folder,project,&q.character_id,next.revision,false)
    })
}
