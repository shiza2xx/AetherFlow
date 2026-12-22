//! Scoped reads of saved Review slots. No live viewer command is sent.
use crate::{
    assets_catalog, characters, glb, projects,
    workspace::{ARCHIVE_LIMIT, Review, Revision, Slot},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::Metadata,
    io,
    path::{Path, PathBuf},
};

const MAX_DETAIL: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Card {
    Asset {
        id: String,
        name: String,
        path: PathBuf,
        gltf_origin: Option<assets_catalog::GltfImport>,
    },
    Character {
        id: String,
        name: String,
        path: PathBuf,
    },
}

impl Card {
    fn open(root: &Path, id: &str) -> Result<Self, String> {
        if assets_catalog::valid_id(id) {
            let catalog = projects::open_regular_member(root, Path::new(assets_catalog::INDEX))
                .and_then(assets_catalog::Catalog::from_stream)
                .map_err(|_| "Cannot read the saved asset catalog.")?;
            let a = catalog
                .get(id)
                .ok_or("Asset card not found in this project.")?;
            Ok(Self::Asset {
                id: a.id.clone(),
                name: a.name.clone(),
                path: a.path(root),
                gltf_origin: a.gltf_import.clone(),
            })
        } else if characters::valid_id(id) {
            let catalog = projects::open_regular_member(root, Path::new(characters::INDEX))
                .and_then(characters::Catalog::from_stream)
                .map_err(|_| "Cannot read the saved character catalog.")?;
            let c = catalog
                .get(id)
                .ok_or("Character card not found in this project.")?;
            Ok(Self::Character {
                id: c.id.clone(),
                name: c.name.clone(),
                path: c.path(root),
            })
        } else {
            Err("Use a native asset or character card ID.".into())
        }
    }
    fn relative<'a>(&'a self, root: &Path) -> Result<&'a Path, String> {
        let path = match self {
            Self::Asset { path, .. } | Self::Character { path, .. } => path,
        };
        path.strip_prefix(root)
            .map_err(|_| "Review card is outside the project.".into())
    }
    fn label(&self) -> (&str, &str, &str) {
        match self {
            Self::Asset { id, name, .. } => (id, name, "asset"),
            Self::Character { id, name, .. } => (id, name, "character"),
        }
    }
}

pub(crate) fn review(root: &Path, card: &Path) -> Result<Review, String> {
    let relative = card
        .strip_prefix(root)
        .map_err(|_| "Review card is outside the project.")?
        .join(crate::workspace::INDEX);
    let saved = match projects::checked(root, &relative)? {
        None => Review::default(),
        Some(_) => Review::from_stream(projects::open_regular_member(root, &relative)?)?,
    };
    if [Slot::Current, Slot::Candidate, Slot::Previous].into_iter()
        .filter_map(|slot|saved.get(slot)).chain(saved.archived())
        .filter_map(|r|r.manual_version.as_ref()).any(|r|root.join("assets").join(&r.asset_id)!=card)
    {
        return Err("A saved manual version belongs to another asset card.".into());
    }
    Ok(saved)
}

fn is_current_project(root: &Path, project_id: &str) -> bool {
    projects::inspect_project(root)
        .is_ok_and(|(active_root, info)| active_root == root && info.id == project_id)
}

pub(crate) fn check_card_path(
    root: &Path,
    project_id: &str,
    card_id: &str,
    folder: &Path,
) -> Result<(), String> {
    if is_current_project(root, project_id)
        && root.join(Card::open(root, card_id)?.relative(root)?) == folder
    {
        Ok(())
    } else {
        Err("The review project or card changed. Reopen its archive.".into())
    }
}

fn recorded(root: &Path, card: &Card) -> Result<Review, String> {
    review(root, &root.join(card.relative(root)?))
        .map_err(|_| "Cannot read the saved Review index.".into())
}

fn card_binding(card: &Card) -> Value {
    // IDs and the card kind are enough to identify this binding. Do not copy
    // mutable freeform card labels or unrelated provenance fields.
    let (id, _, kind) = card.label();
    json!({"id":id,"kind":kind})
}

fn revision_metadata(slot: &str, rev: &Revision) -> Value {
    let mut data=json!({"slot":slot,"sha256":rev.id(),"name":rev.display_name()});
    if let Some(version)=&rev.manual_version {
        data["manualVersion"]=json!({"assetId":version.asset_id,"parentArtifactId":version.baseline_sha256,
            "provenance":if version.static_join.is_some(){"native-static-assembly-join"}
                else if version.static_transform.is_some(){"native-static-node-transform"}
                else if version.fbx_source.is_some(){"project-inbox-binary-fbx"}
                else if version.obj_source.is_some(){"project-inbox-loose-obj"}
                else if version.gltf_source.is_some(){"project-inbox-loose-gltf"}
                else if version.zip_source.is_some(){"project-inbox-single-model-zip"}else{"project-inbox-glb"},
            "productionAuditRecorded":false});
        if let Some(fbx)=&version.fbx_source {
            data["manualVersion"]["sourceSha256"]=json!(fbx.source_sha256);
        }
        if let Some(obj)=&version.obj_source {
            data["manualVersion"]["sourceSha256"]=json!(obj.originals.iter()
                .find(|a|a.original==obj.original && a.extension=="obj").map(|a|&a.sha256));
            data["manualVersion"]["sourceFileCount"]=json!(obj.originals.len());
        }
        if let Some(zip)=&version.zip_source {
            data["manualVersion"]["sourceSha256"]=json!(zip.archive_sha256);
            data["manualVersion"]["memberSha256"]=json!(zip.member_sha256);
            data["manualVersion"]["memberFormat"]=json!(crate::production::asset_zip_model_format(&zip.entry));
        }
        if let Some(transform)=&version.static_transform {
            data["manualVersion"]["transformReceipt"]=json!(transform);
        }
        if let Some(join)=&version.static_join{
            data["manualVersion"]["joinReceipt"]=json!(join);
        }
    }
    data
}

pub(crate) fn list_versions(root: &Path, project_id: &str, id: &str) -> Result<Value, String> {
    let card = Card::open(root, id)?;
    let saved = recorded(root, &card)?;
    if !is_current_project(root, project_id)
        || Card::open(root, id)? != card
        || recorded(root, &card)? != saved
    {
        return Err("The project, card, or Review slots changed during the read.".into());
    }
    let slots: Vec<_> = [Slot::Current, Slot::Candidate, Slot::Previous]
        .into_iter()
        .filter_map(|slot| {
            saved
                .get(slot)
                .map(|rev| revision_metadata(slot.label(), rev))
        })
        .collect();
    let archived: Vec<_> = saved
        .archived()
        .iter()
        .map(|r| revision_metadata("archived", r))
        .collect();
    Ok(json!({
        "scope":"savedReviewSlots","projectId":project_id,"card":card_binding(&card),
        "history":"currentCandidatePreviousAndApprovedArchive","slots":slots,
        "archived":archived,"archiveLimit":ARCHIVE_LIMIT,"byteVerification":"notChecked",
    }))
}

pub(crate) fn same_object(before: &Metadata, after: &Metadata) -> bool {
    #[cfg(unix)]
    let same_identity = {
        use std::os::unix::fs::MetadataExt;
        (
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
    };
    #[cfg(not(unix))]
    let same_identity = before
        .created()
        .is_ok_and(|t| after.created().is_ok_and(|u| t == u));
    same_identity
        && before.len() == after.len()
        && before
            .modified()
            .is_ok_and(|t| after.modified().is_ok_and(|u| t == u))
}

#[derive(Clone, Copy)]
pub(crate) enum ManifestSlot {
    Live(Slot),
    Archived,
}

impl ManifestSlot {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        if text == "archived" {
            Some(Self::Archived)
        } else {
            Slot::parse(text).map(Self::Live)
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Live(slot) => slot.label(),
            Self::Archived => "archived",
        }
    }

    fn resolve(self, review: &Review, digest: &str) -> Result<Revision, String> {
        let rev = match self {
            Self::Live(slot) => review.get(slot).ok_or("That review slot is empty.")?,
            Self::Archived => review
                .archived()
                .iter()
                .find(|r| r.id() == digest)
                .ok_or("That SHA-256 is not a registered archive revision on this card.")?,
        };
        if rev.id() != digest {
            return Err("The requested slot does not match this revision SHA-256.".into());
        }
        Ok(rev.clone())
    }
}

pub(crate) fn get_manifest(
    root: &Path,
    project_id: &str,
    id: &str,
    slot: ManifestSlot,
    digest: &str,
) -> Result<Value, String> {
    get_manifest_snapshot(root,project_id,id,slot,digest,false)
}

fn verified_registered_sources(
    root:&Path, card:&Path, revision:&Revision, gltf:Option<&assets_catalog::GltfImport>,
)->Result<(Value,Vec<(PathBuf,Metadata)>),String>{
    let mut files=Vec::<(PathBuf,&str,u64,&str)>::new();
    let gltf=revision.manual_version.as_ref().and_then(|o|o.gltf_source.as_ref()).or(gltf);
    let kind=if let Some(gltf)=gltf.filter(|g| g.model_sha256 == revision.id()) {
        files.extend(gltf.originals.iter().map(|a|(
            assets_catalog::GltfImport::path_for(card,a),a.sha256.as_str(),a.bytes,a.extension.as_str()
        )));
        "loose-gltf"
    } else if let Some(fbx)=revision.manual_version.as_ref().and_then(|o|o.fbx_source.as_ref()) {
        files.push((fbx.source_path(card),&fbx.source_sha256,fbx.source_bytes,"binary-fbx"));
        "binary-fbx"
    } else if let Some(obj)=revision.manual_version.as_ref().and_then(|o|o.obj_source.as_ref()) {
        files.extend(obj.originals.iter().map(|a|(
            assets_catalog::ObjImport::path_for(card,a),a.sha256.as_str(),a.bytes,a.extension.as_str()
        )));
        "loose-obj"
    } else if let Some(zip)=revision.manual_version.as_ref().and_then(|o|o.zip_source.as_ref()) {
        files.push((zip.archive_path(card),&zip.archive_sha256,zip.archive_bytes,"zip"));
        if let Some(fbx)=zip.fbx_path(card){
            files.push((fbx,&zip.member_sha256,zip.member_bytes,"binary-fbx"));
        }
        files.extend(zip.obj_originals.iter().map(|a|(
            assets_catalog::ObjImport::path_for(card,a),a.sha256.as_str(),a.bytes,a.extension.as_str()
        )));
        "single-model-zip"
    } else {
        return Err("This revision has no exact managed FBX, OBJ, glTF or ZIP origin to verify.".into());
    };
    let mut result=Vec::with_capacity(files.len());
    let mut stamps=Vec::with_capacity(files.len());
    let mut checked=std::collections::BTreeMap::<PathBuf,(&str,u64)>::new();
    for (path,sha,len,format) in files {
        if let Some((old_sha,old_len))=checked.get(&path){
            if *old_sha!=sha || *old_len!=len {
                return Err("Conflicting source pins in the saved version.".into());
            }
        } else {
            let f=projects::open_regular_member(root,&path)
                .map_err(|_|"The exact original source is missing or is not a regular project file.")?;
            let stamp=f.metadata().map_err(|_|"Cannot read the original source metadata.")?;
            if stamp.len()!=len || projects::stream(f,io::sink(),len)
                .map_err(|_|"Cannot verify the original source bytes.")?.1!=sha
            {
                return Err("The original source no longer matches this version's saved checksum.".into());
            }
            checked.insert(path.clone(),(sha,len));
            stamps.push((path,stamp));
        }
        result.push(json!({"format":format,"sha256":sha,"sizeBytes":len}));
    }
    Ok((json!({"kind":kind,"byteVerification":"sha256Matched","files":result}),stamps))
}

fn get_manifest_snapshot(
    root: &Path, project_id: &str, id: &str, slot: ManifestSlot,
    digest: &str, verify_source: bool,
) -> Result<Value,String> {
    if !characters::valid_digest(digest) {
        return Err("Pass the exact 64-character revision SHA-256.".into());
    }
    let card = Card::open(root, id)?;
    let revision = slot.resolve(&recorded(root, &card)?, digest)?;
    let member=card.relative(root)?;
    let relative = revision.path(member);
    let open = || {
        projects::open_regular_member(root, &relative)
            .map_err(|_| "Cannot open the saved Review object as a regular project file.")
    };
    let stream = open()?;
    let old = stream
        .metadata()
        .map_err(|_| "Cannot read Review object metadata.")?;
    if old.len() == 0 || old.len() > glb::MAX_FILE {
        return Err("Review object size is outside the supported range.".into());
    }
    let (bytes, verified) = projects::stream(stream, io::sink(), old.len())
        .map_err(|_| "Cannot verify the saved Review object bytes.")?;
    if verified != digest {
        return Err("The saved Review object does not match its SHA-256.".into());
    }
    let gltf=match &card { Card::Asset { gltf_origin, .. } => gltf_origin.as_ref(), _ => None };
    let source=if verify_source{Some(verified_registered_sources(root,member,&revision,gltf)?)}else{None};
    if let Some((_,stamps))=&source{
        for (path,stamp) in stamps{
            let f=projects::open_regular_member(root,path)
                .map_err(|_|"An original source changed during verification.")?;
            if !same_object(stamp,&f.metadata().map_err(|_|"Cannot recheck an original source.")?){
                return Err("An original source changed during verification.".into());
            }
        }
    }
    if !is_current_project(root, project_id)
        || Card::open(root, id)? != card
        || slot.resolve(&recorded(root, &card)?, digest).ok().as_ref() != Some(&revision)
        || !same_object(
            &old,
            &open()?
                .metadata()
                .map_err(|_| "Cannot recheck Review object metadata.")?,
        )
    {
        return Err("The card, slot, or object changed during verification.".into());
    }

    let mut result=json!({
        "scope":"savedReviewRevision","projectId":project_id,"card":card_binding(&card),
        "revision":revision_metadata(slot.label(),&revision),
        "object":{"format":"glb","sizeBytes":bytes,"byteVerification":"sha256Matched"},
    });
    if let Some((verified,_))=source{
        result["verifiedOriginalSource"]=verified;
    }
    Ok(result)
}

/// Retained native Asset version family. Only the explicit manual import
/// receipt creates an edge; slot order or byte-identical other cards cannot.
pub(crate) fn native_asset_family(
    root: &Path, project_id: &str, id: &str, artifact: &str,
    query: &str, offset: usize, limit: usize,
) -> Result<Value,String> {
    use std::collections::{BTreeMap,BTreeSet};
    if !crate::assets_catalog::valid_id(id) || !characters::valid_digest(artifact)
        || !(1..=100).contains(&limit) || offset>512 || query.chars().count()>100
    {
        return Err("Supply the exact saved Asset card and artifact SHA-256 with a bounded page.".into());
    }
    let card=Card::open(root,id)?;
    let saved=recorded(root,&card)?;
    let mut versions=BTreeMap::new();
    for (slot,rev) in [Slot::Current,Slot::Candidate,Slot::Previous].into_iter()
        .filter_map(|slot|saved.get(slot).map(|r|(slot.label(),r)))
        .chain(saved.archived().iter().map(|r|("archived",r)))
    {
        match versions.entry(rev.id()){
            std::collections::btree_map::Entry::Vacant(e)=>{e.insert((slot,rev));},
            std::collections::btree_map::Entry::Occupied(e)=>{
                let (_,already):&(&str,&Revision)=e.get();
                if already.manual_version!=rev.manual_version {
                    return Err("One retained artifact has ambiguous native version provenance.".into());
                }
            }
        }
    }
    let trace=|digest:&str|->Result<(String,usize,bool),String>{
        let mut at=digest.to_owned();
        let mut seen=BTreeSet::new();
        while let Some((_,revision))=versions.get(at.as_str()){
            if !seen.insert(at.clone()) {return Err("A retained version has a circular parent receipt.".into());}
            let Some(parent)=revision.manual_version.as_ref() else {
                return Ok((at,seen.len()-1,true));
            };
            if parent.asset_id!=id{return Err("A version parent belongs to another card.".into());}
            if !versions.contains_key(parent.baseline_sha256.as_str()){
                // Do not treat a shared but unknown ancestor as a retained artifact
                // or group additional histories through that missing parent.
                return Ok((at,seen.len()-1,false));
            }
            at=parent.baseline_sha256.clone();
        }
        Err("That artifact is not a retained version on the Asset card.".into())
    };
    let (family,_,complete)=trace(artifact)?;
    let query=query.trim().to_lowercase();
    let mut rows=Vec::new();
    for (sha,(slot,revision)) in &versions{
        let (key,depth,_)=trace(sha)?;
        if key==family && revision.display_name().to_lowercase().contains(&query){
            rows.push((depth,*sha,revision_metadata(slot,revision)));
        }
    }
    rows.sort_unstable_by(|a,b|(a.0,a.1).cmp(&(b.0,b.1)));
    if !is_current_project(root,project_id) || Card::open(root,id)?!=card || recorded(root,&card)?!=saved{
        return Err("The project, asset or version index changed during the read.".into());
    }
    let total=rows.len();
    let page=rows.into_iter().skip(offset).take(limit).map(|(_,_,r)|r).collect::<Vec<_>>();
    Ok(json!({"scope":"retainedNativeAssetFamily","projectId":project_id,"card":card_binding(&card),
        "artifactId":artifact,"retainedRootArtifactId":family,"lineageComplete":complete,
        "versions":page,"total":total,"offset":offset,"limit":limit,"byteVerification":"notChecked"}))
}

/// Verify the selected GLB and report its recorded manual provenance, if any.
/// The parent edge is receipt metadata and never claims a second file audit.
pub(crate) fn native_asset_manifest(
    root:&Path,project_id:&str,id:&str,slot:ManifestSlot,artifact:&str,verify_source:bool,
)->Result<Value,String>{
    if !crate::assets_catalog::valid_id(id){return Err("Supply the exact native Asset card ID.".into());}
    let mut result=get_manifest_snapshot(root,project_id,id,slot,artifact,verify_source)?;
    result["scope"]=json!("nativeAssetArtifactManifest");
    result["artifactId"]=json!(artifact);
    let origin=&result["revision"]["manualVersion"];
    let role=if origin.get("joinReceipt").is_some(){"joinBaseline"}
        else if origin.get("transformReceipt").is_some(){"transformBaseline"}else{"importBaseline"};
    result["dependencies"]=origin["parentArtifactId"].as_str()
        .map(|sha|vec![json!({"kind":role,"sha256":sha,"byteVerification":"notChecked"})])
        .map_or_else(||json!([]),|rows|json!(rows));
    Ok(result)
}

pub(crate) fn inspect(
    root: &Path,
    project_id: &str,
    id: &str,
    slot: Slot,
    digest: &str,
) -> Result<Value, String> {
    if !characters::valid_digest(digest) {
        return Err("Pass the exact 64-character revision SHA-256.".into());
    }
    let card = Card::open(root, id)?;
    let relative = card.relative(root)?;
    let saved = review(root, &root.join(relative))?;
    let revision = saved.get(slot).ok_or("That review slot is empty.")?;
    if revision.id() != digest {
        return Err(
            "The requested slot does not match this revision SHA-256. Read its current binding."
                .into(),
        );
    }
    let rel_model = revision.path(relative);
    let stream = projects::open_regular_member(root, &rel_model)?;
    let scene = glb::load_verified_stream(PathBuf::from(&revision.name), stream, digest)?;
    if !is_current_project(root, project_id)
        || Card::open(root, id)? != card
        || review(root, &root.join(relative))?.get(slot) != Some(revision)
    {
        return Err("The card or revision changed during inspection.".into());
    }
    let (id, name, kind) = card.label();
    Ok(json!({
        "scope": "savedReviewRevision", "projectId": project_id,
        "card":{"id":id,"name":name,"kind":kind},
        "revision":{"slot":slot.label(),"sha256":digest,"name":revision.name},
        "geometry":diagnostics(&scene)?,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Limited<T> {
    count: usize,
    entries: Vec<T>,
    truncated: bool,
}
impl<T> Limited<T> {
    fn new(count: usize, entries: Vec<T>) -> Self {
        Self {
            truncated: count > entries.len(),
            count,
            entries,
        }
    }
}

fn label(name: Option<&str>, fallback: &str) -> String {
    name.map(|s| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(96)
            .collect::<String>()
    })
    .filter(|s| !s.trim().is_empty())
    .unwrap_or_else(|| fallback.to_owned())
}

fn diagnostics(scene: &glb::Scene) -> Result<Value, String> {
    let container = gltf::binary::Glb::from_slice(&scene.bytes)
        .map_err(|_| "Cannot read the verified GLB container.")?;
    let doc = gltf::Gltf::from_slice(&container.json)
        .map_err(|_| "Cannot read verified GLB metadata.")?
        .document;
    let used = scene.parts.iter().map(|p| p.mat).collect::<BTreeSet<_>>();
    let mats = doc
        .materials()
        .take(MAX_DETAIL)
        .map(|m| {
            let pbr = m.pbr_metallic_roughness();
            json!({"index":m.index(),"name":label(m.name(),"Material"),
            "used":m.index().is_some_and(|i| used.contains(&i)),
            "doubleSided":m.double_sided(),
            "channels":{"baseColor":pbr.base_color_texture().is_some(),
                "metallicRoughness":pbr.metallic_roughness_texture().is_some(),
                "normal":m.normal_texture().is_some(),"occlusion":m.occlusion_texture().is_some(),
                "emissive":m.emissive_texture().is_some()}})
        })
        .collect();
    let parts = scene
        .parts
        .iter()
        .take(MAX_DETAIL)
        .enumerate()
        .map(|(i, p)| {
            json!({"index":i,"vertexCount":p.verts.len(),"triangleCount":p.tris.len(),
            "materialIndex":(p.mat<doc.materials().len()).then_some(p.mat)})
        })
        .collect();
    let clips=doc.animations().take(MAX_DETAIL).map(|clip|
        json!({"index":clip.index(),"name":label(clip.name(),"Clip"),"channelCount":clip.channels().count()})).collect();
    Ok(json!({
        "triangleCount":scene.triangles,
        "vertexCount":scene.parts.iter().map(|p| p.verts.len()).sum::<usize>(),
        "jointCount":scene.bones,
        "imageCount":scene.images.len(),
        "bounds":{"unit":"m","space":"default scene at rest","min":scene.min.to_array(),
            "max":scene.max.to_array(),"size":(scene.max-scene.min).to_array()},
        "primitiveParts":Limited::new(scene.parts.len(),parts),
        "meshNodes":Limited::new(scene.nodes.len(),scene.nodes.iter().take(MAX_DETAIL).cloned().collect()),
        "materials":Limited::new(doc.materials().len(),mats),
        "usesDefaultMaterial":used.contains(&doc.materials().len()),
        "declaredClips":Limited::new(doc.animations().len(),clips),
        "playbackVerified":false
    }))
}
