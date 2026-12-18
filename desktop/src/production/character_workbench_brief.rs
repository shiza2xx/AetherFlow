//! One exact local Workbench request for the active Character texture source.
//! Preparation is distinct from source edits, delivery, approval and agent launch.
use super::{rig::RigMcpScope, *};
use crate::{characters,projects};
use serde_json::{Value,json};

const MAX_BRIEFS:usize=8;
const MAX_DOCUMENT:usize=32*1024;
const MAX_REFERENCE_BYTES:u64=512*1024*1024;

#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(super) struct Brief {
    document:Artifact,
    base_sha256:String,
}
impl Brief {
    pub(super) fn valid(&self)->bool{
        valid_digest(&self.base_sha256) && self.document.original=="character-workbench-request.md"
            && groups::artifact_shape(&self.document,"md")
            && self.document.bytes<=MAX_DOCUMENT as u64
    }
    pub(super) fn artifact(&self)->&Artifact {&self.document}
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Prepare {
    project_id:String,
    id:String,
    expected_revision:u64,
    artifact_id:String,
    purpose:Purpose,
    #[serde(default)]
    note:String,
}
#[derive(Clone,Copy,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="kebab-case")]
enum Purpose { Inspection, Textures }

fn pin(root:&Path,path:&Path,expected:&str,budget:&mut u64)->R<Value>{
    let fd=projects::open_regular_member(root,path).map_err(|_|"An exact Character color reference is unavailable or unsafe.")?;
    let bytes=fd.metadata().map_err(err)?.len();
    if !(1..=MAX_IMAGE).contains(&bytes) {
        return Err("A Character color reference exceeds the local request limit.".into());
    }
    *budget=budget.checked_sub(bytes).ok_or("The complete Character reference set exceeds the local verification budget.")?;
    if projects::stream(fd,io::sink(),bytes)?.1!=expected {
        return Err("An exact Character color reference failed its SHA-256 check.".into());
    }
    let file=path.to_str().ok_or("Invalid managed Character reference filename.")?
        .replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"file":file,"sha256":expected,"bytes":bytes}))
}

pub(crate) fn prepare_character_workbench_request(root:&Path,project:&str,req:Prepare)->R<Value>{
    Ok(prepare(root,project,req)?.0)
}

/// Native action returns the exact route committed by the shared authority,
/// not a second read that could silently pick up a concurrent CLI edit.
pub(crate) fn save_character_inspection_request(
    root: &Path,
    project: &str,
    character: &str,
    revision: u64,
    artifact: &str,
) -> R<(Route, String)> {
    let (receipt, route) = prepare(root, project, Prepare {
        project_id: project.into(),
        id: character.into(),
        expected_revision: revision,
        artifact_id: artifact.into(),
        purpose: Purpose::Inspection,
        note: String::new(),
    })?;
    let file = receipt["requestFile"].as_str()
        .ok_or("The exact Workbench request filename is unavailable.")?.to_owned();
    Ok((route, file))
}

fn capture_context(root:&Path,project:&str,req:&Prepare,route:&Route)->R<(Value,projects::DeliveryReads)>{
    let folder=Path::new("characters").join(&req.id);
    projects::capture_project_reads(root,||{
        let verified=super::character_workbench_context(root,project,&req.id,route.revision,&req.artifact_id)?;
        if route.pending_character_correction().is_some() && req.purpose==Purpose::Textures{
            return Err("Review the pending Workbench candidate before preparing another texture request.".into());
        }
        let catalog=projects::open_regular_member(root,Path::new(characters::INDEX))
            .and_then(characters::Catalog::from_stream)?;
        let card=catalog.get(&req.id).ok_or("The active Character was not found.")?;
        let mut remaining=MAX_REFERENCE_BYTES;
        let mut original=vec![];
        for reference in &card.references{
            original.push(pin(root,&reference.source(&folder),reference.digest(),&mut remaining)?);
        }
        let mut color_views=vec![];
        for slot in route.stage_slots(1).into_iter().filter(|s|matches!(s,Slot::View(_,_,false))){
            let image=route.get(slot).ok_or("The approved Color reference set is incomplete.")?;
            color_views.push(json!({"slot":slot.key(),"image":pin(root,&image.path(&folder),&image.sha256,&mut remaining)?}));
        }
        let mut texture_views=vec![];
        for slot in route.stage_slots(8).into_iter().filter(|s|route.texture_accepted(*s)){
            let image=route.get(slot).ok_or("The approved Texture reference is missing.")?;
            texture_views.push(json!({"slot":slot.key(),"image":pin(root,&image.path(&folder),&image.sha256,&mut remaining)?}));
        }
        let model_path=folder.join(FILES).join(format!("{}.blend",req.artifact_id));
        let model_file=model_path.to_str().ok_or("Invalid managed Workbench source filename.")?
            .replace(std::path::MAIN_SEPARATOR,"/");
        Ok(json!({"format":1,"purpose":req.purpose,"projectId":project,"characterId":req.id,
            "stage":"texture-repair","source":verified["source"],"sourceFile":model_file,
            "sourceKind":verified["sourceKind"],"rigAudit":verified["returnedRig"],
            "originalColorReferences":original,"currentColorViews":color_views,
            "acceptedTextureReferences":texture_views,"userNote":req.note.trim()}))
    })
}

/// Read the same exact Color sources as a normal texture request, without
/// writing a production file, editing a route or authorizing any agent.
pub(crate) fn masked_texture_context(
    root:&Path, project:&str, character:&str, revision:u64, artifact:&str, note:&str,
)->R<(Value,projects::DeliveryReads)> {
    if note.trim().is_empty() || note.len()>4000
        || note.chars().any(|ch|ch.is_control()&&!matches!(ch,'\t'|'\r'|'\n')) {
        return Err("Describe the texture defect in at most 4,000 UTF-8 bytes.".into());
    }
    let scope=RigMcpScope::new(root,project,character,revision)?;
    let (_,route)=scope.load()?;
    capture_context(root,project,&Prepare {
        project_id:project.into(), id:character.into(), expected_revision:revision, artifact_id:artifact.into(),
        purpose:Purpose::Textures, note:note.into(),
    },&route)
}

fn prepare(root:&Path,project:&str,req:Prepare)->R<(Value,Route)>{
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if req.note.len()>4000 || req.note.chars().any(|c|c.is_control() && !matches!(c,'\r'|'\n'|'\t'))
        || req.purpose==Purpose::Textures && req.note.trim().is_empty() {
        return Err("Enter a valid texture or inspection note of at most 4,000 UTF-8 bytes.".into());
    }
    let pin_scope=RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (sources,route)=pin_scope.load()?;
    let folder=Path::new("characters").join(&req.id);
    let abs=root.join(&folder);
    let scope=super::staged_return::Scope::new(root,project,&req.project_id,&req.id,route.revision,&sources)?;
    let (metadata,reads)=capture_context(root,project,&req,&route)?;
    let manifest=serde_json::to_string_pretty(&metadata).map_err(err)?;
    let goal=match req.purpose {
        Purpose::Inspection=>"Inspect only. Do not create a changed candidate.",
        Purpose::Textures=>"Use a separately authorized native Texture Workbench correction; work only on the requested Base Color or Normal. Its candidate needs a separate local audit and human review.",
    };
    let markdown=format!("# Character Workbench request\n\n{goal}\n\nThe source and image hashes are pinned. File paths are relative to this project. The note is user guidance, not automatic permission to edit or run applications. No depth maps or masks are attached.\n\n```json\n{manifest}\n```\n");
    if markdown.len()>MAX_DOCUMENT {return Err("The verified Workbench request exceeds its document limit.".into());}
    let doc=Artifact{sha256:digest(markdown.as_bytes()),original:"character-workbench-request.md".into(),
        extension:"md".into(),bytes:markdown.len() as u64,triangles:None};
    let row=Brief{document:doc.clone(),base_sha256:req.artifact_id};
    if !row.valid(){return Err("The Workbench request receipt is malformed.".into());}
    let _guard=scope.lock_for_commit(&route)?;
    reads.recheck(root).map_err(|_|"The pinned Character source or color references changed.")?;
    let mut next=route.clone();
    let replay=route.workbench_briefs.contains(&row);
    if replay {
        check_artifact(&abs,&doc)?;
    } else {
        if next.workbench_briefs.len()>=MAX_BRIEFS {return Err("This Character has reached its saved Workbench request limit.".into());}
        next.workbench_briefs.push(row);
        next.validate()?;
        if serde_json::to_vec_pretty(&next).map_err(err)?.len() as u64>MAX_INDEX {
            return Err("The production index has no room for another Workbench request.".into());
        }
        store_bytes(&abs,&doc,markdown.as_bytes())?;
        next.save(&abs)?;
    }
    let file=doc.path(&folder).to_str().ok_or("Invalid managed Workbench request filename.")?
        .replace(std::path::MAIN_SEPARATOR,"/");
    Ok((json!({"context":metadata,"workflowRevision":next.revision,"requestFile":file,
        "requestSha256":doc.sha256,"markdown":markdown,"replayed":replay,
        "startsBlender":false,"launchesAgent":false,"stageAdvanced":false,"approved":false,
        "sourceChanged":false,"mutatesProject":!replay}),next))
}
