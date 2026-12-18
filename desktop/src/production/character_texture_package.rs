//! Native Character brush delivery scratch proof, anchored to one current
//! approved Stage 14 BLEND and the actual packed image read by Workbench.
use super::{rig::RigMcpScope, *};
use crate::{
    workbench,
    workbench_brush::{self, Stroke},
    workbench_markup_export::{ExactTextureMatte, render_character_matte},
};
use serde_json::{Value, json};

enum Location {
    Scratch(tempfile::TempDir),
    Saved(PathBuf),
}

pub(crate) struct CharacterTexturePackage {
    // The scratch path is removed on drop. A confirmed export is independent
    // of the project and remains at its freshly allocated destination.
    location: Location,
    pub(crate) manifest: Value,
}
impl CharacterTexturePackage {
    pub(crate) fn folder(&self) -> &Path {
        match &self.location {
            Location::Scratch(scratch) => scratch.path(),
            Location::Saved(path) => path,
        }
    }
}

pub(crate) fn save_character_texture_map(
    root: &Path, project: &str, character: &str, revision: u64, artifact: &str,
    material: &str, role: workbench::MapRole, map: &str, strokes: &[Stroke],
    destination: &Path,
) -> R<CharacterTexturePackage> {
    build(root,project,character,revision,artifact,material,role,map,strokes,Some(destination),None,None)
}

pub(crate) fn prepare_character_texture_map(
    root: &Path,
    project: &str,
    character: &str,
    revision: u64,
    artifact: &str,
    material: &str,
    role: workbench::MapRole,
    expected_packed_map: &str,
    strokes: &[Stroke],
) -> R<CharacterTexturePackage> {
    build(root,project,character,revision,artifact,material,role,expected_packed_map,strokes,None,None,None)
}

pub(crate) fn save_saved_character_texture_map(
    root:&Path,project:&str,character:&str,revision:u64,artifact:&str,
    material:&str,role:workbench::MapRole,map:&str,
    drafts:&super::character_brush_book::CharacterBrushBook,destination:&Path,
)->R<CharacterTexturePackage> {
    if !drafts.matches(root,project,character,revision,artifact,material,role,map) {
        return Err("Reopen the exact saved brush draft for this Character map.".into());
    }
    drafts.with_index_guard(||Ok(()))?;
    build(root,project,character,revision,artifact,material,role,map,drafts.strokes(),
        Some(destination),Some(drafts),None)
}

pub(crate) fn save_character_marked_request(
    root:&Path,project:&str,character:&str,revision:u64,artifact:&str,
    material:&str,role:workbench::MapRole,map:&str,
    drafts:&super::character_brush_book::CharacterBrushBook,note:&str,destination:&Path,
)->R<CharacterTexturePackage> {
    if !drafts.matches(root,project,character,revision,artifact,material,role,map) {
        return Err("Reopen the exact saved Character draft before preparing its request.".into());
    }
    drafts.with_index_guard(||Ok(()))?;
    build(root,project,character,revision,artifact,material,role,map,drafts.strokes(),
        Some(destination),Some(drafts),Some(note))
}

fn build(
    root: &Path, project: &str, character: &str, revision: u64, artifact: &str,
    material: &str, role: workbench::MapRole, expected_packed_map: &str,
    strokes: &[Stroke], destination: Option<&Path>,
    drafts:Option<&super::character_brush_book::CharacterBrushBook>, request_note:Option<&str>,
) -> R<CharacterTexturePackage> {
    let mut destination=destination.map(|chosen|{
        let chosen=crate::projects::directory(chosen)?;
        if chosen.starts_with(root) || crate::projects::reserved_storage(&chosen) {
            return Err("Choose a folder outside projects and backups.".into());
        }
        let stamp=fs::symlink_metadata(&chosen).map_err(err)?;
        Ok::<_,String>((chosen,stamp))
    }).transpose()?;
    if !valid_digest(expected_packed_map) || !(1..=workbench_brush::MAX_STROKES).contains(&strokes.len()) {
        return Err("Supply one exact packed map digest and a nonempty bounded brush draft.".into());
    }
    let scope=RigMcpScope::new(root,project,character,revision)?;
    let (references,route)=scope.load()?;
    let (base,_)=route.texture_base().ok_or("Missing Character Texture repair BLEND.")?;
    if route.character_workbench_source_id()!=Some(artifact)
        || route.pending_character_correction().is_some()
    {
        return Err("Select the exact active Texture repair BLEND with no pending correction.".into());
    }
    let (ctx, reads)=crate::projects::capture_project_reads(root, || {
        character_workbench_context(root,project,character,revision,artifact)
    })?;
    let color=request_note.map(|note|
        super::character_workbench_brief::masked_texture_context(root,project,character,revision,artifact,note)
    ).transpose()?;
    let checked=super::inspect_character_workbench(root,project,character,revision,artifact)?;
    let mut matching=checked.inspection.materials.iter().enumerate().filter(|(_, m)|m.name==material);
    let (m, row)=matching.next().ok_or("The selected material is not present on the approved BLEND.")?;
    if matching.next().is_some() {
        return Err("The selected material name is ambiguous.".into());
    }
    let all:Vec<_>=row.bindings.iter().enumerate().filter(|(_, b)|b.channel==role).collect();
    let [(j, binding)]=all.as_slice() else {
        return Err("The material has no unique binding for this channel.".into());
    };
    if binding.status!=workbench::MapStatus::Verified
        || binding.payload_sha256.as_deref()!=Some(expected_packed_map)
    {
        return Err("The selected map changed or does not have a verified packed UV binding.".into());
    }
    let req=workbench::MapRequest::from_inspection(&checked.inspection,m,*j)
        .ok_or("The exact packed map is outside the supported inspection limits.")?;
    let mut stage=tempfile::Builder::new();
    stage.prefix(".Character-Texture-Markup-");
    let scratch = if let Some((parent, original)) = &mut destination {
        let before=fs::symlink_metadata(&*parent).map_err(err)?;
        if !crate::viewer_inspect::same_object(original,&before) {
            return Err("The selected export destination changed.".into());
        }
        let path=stage.tempdir_in(&*parent).map_err(err)?;
        let staged_parent=fs::symlink_metadata(&*parent).map_err(err)?;
        // Allocating our own staging directory changes the destination's
        // timestamps. Refresh them only if this is still the same directory.
        if !directory_identity(&before,&staged_parent) {
            return Err("The selected export directory was replaced while staging.".into());
        }
        *original=staged_parent;
        path
    } else {
        stage.tempdir().map_err(err)?
    };
    let source_stamp=scope.verify(base,io::sink(),"source Character BLEND")?;
    let out:ExactTextureMatte=render_character_matte(scratch.path(),&checked.source,&req,strokes)?;
    reads.recheck(root).map_err(|_| "The original Character source or approved evidence changed.")?;
    scope.recheck(&references,&route,&[(base,source_stamp)])?;
    let uv:Vec<_>=binding.uv.iter().map(|v|json!({"mesh":v.mesh,"sampling":v.sampling,"tangent":v.tangent})).collect();
    let mut body=json!({"format":1,"projectId":project,"characterId":character,
        "workflowRevision":revision,"stageKey":"texture-repair","source":ctx["source"],
        "material":material,"role":role,"mapSha256":expected_packed_map,"width":req.width,"height":req.height,
        "image":req.image,"colorSpace":req.color_space,"uvBinding":uv,"strokeCount":strokes.len(),
        "selectedPixels":out.selected,"original":out.original,"marked":out.marked,"mask":out.mask,
        "readOnlyProject":true,"startsAgent":false,"stageAdvanced":false,"modelChanged":false});
    if let Some((context,_))=&color {
        let record=json!({"repairTarget":body,"referenceContext":context});
        let json=serde_json::to_string_pretty(&record).map_err(err)?;
        let markdown=format!("# Character texture repair request\n\nWork only on the named packed map. White mask pixels select the work. Keep all black-mask pixels, alpha, image dimensions, UV, rig and the original BLEND unchanged. The marked preview is a guide. Submit a separate Workbench candidate for review. Nothing was authorized or sent by preparing this text.\n\nThe original image and mask are in this folder. Color references are verified project-relative files; open them from the original project, not from this export folder.\n\n```json\n{json}\n```\n");
        let bytes=markdown.as_bytes();
        if bytes.len()>48*1024 {return Err("The combined marked repair request exceeds its document limit.".into());}
        let path=scratch.path().join("request.md");
        fs::OpenOptions::new().create_new(true).write(true).open(&path)
            .and_then(|mut f|{io::Write::write_all(&mut f,bytes)?;f.sync_all()}).map_err(err)?;
        if fs::read(&path).map_err(err)?!=bytes {return Err("The prepared repair request changed before verification.".into());}
        body["repairRequest"]=json!({"path":"request.md","bytes":bytes.len(),"sha256":digest(bytes)});
    }
    let doc=serde_json::to_vec_pretty(&body).map_err(err)?;
    fs::OpenOptions::new().create_new(true).write(true).open(scratch.path().join("texture-repair-manifest.json"))
        .and_then(|mut file| {io::Write::write_all(&mut file,&doc)?;file.sync_all()}).map_err(err)?;
    let location = match destination {
        None => Location::Scratch(scratch),
        Some((parent,stamp)) => {
            let proof=super::staged_return::Scope::new(root,project,project,character,revision,&references)?;
            let _guard=proof.lock_for_commit(&route)?;
            reads.recheck(root).map_err(|_| "Character or saved source evidence changed before export.")?;
            if let Some((_,pins))=&color {
                pins.recheck(root).map_err(|_| "The approved Color reference set changed before publication.")?;
            }
            scope.recheck(&references,&route,&[])?;
            if crate::projects::directory(&parent)?!=parent || crate::projects::reserved_storage(&parent) {
                return Err("The selected export destination changed.".into());
            }
            let name=scratch.path().file_name().and_then(|n|n.to_str())
                .ok_or("The staged texture folder name is not valid.")?.trim_start_matches('.');
            let saved=parent.join(name);
            let publish=||super::manual_view_prompts::publish_reference_folder_checked(scratch.path(),&saved,&stamp)
                .map_err(err);
            if let Some(drafts)=drafts {drafts.with_index_guard(publish)?;} else {publish()?;}
            let _=scratch.keep();
            // Best effort directory fsync where directory handles are permitted.
            if let Ok(dir)=fs::File::open(&parent) { let _=dir.sync_all(); }
            Location::Saved(saved)
        }
    };
    Ok(CharacterTexturePackage{location,manifest:body})
}


pub(super) fn directory_identity(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    if !before.is_dir() || !after.is_dir()
       || !crate::projects::ordinary(before) || !crate::projects::ordinary(after) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (before.dev(),before.ino())==(after.dev(),after.ino())
    }
    #[cfg(not(unix))]
    {
        before.created().is_ok_and(|ts|after.created().is_ok_and(|other|ts==other))
    }
}
