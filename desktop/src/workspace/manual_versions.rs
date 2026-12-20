//! Exact manual asset version import; never an automatic approval.
use super::*;
use crate::{assets_catalog, characters, glb, projects, viewer_inspect};
use serde_json::{Value, json};



#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ManualVersion {
    pub(crate) asset_id: String,
    pub(crate) baseline_sha256: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) static_transform: Option<super::static_transform::Receipt>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) static_join: Option<super::static_join::Receipt>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) fbx_source: Option<assets_catalog::FbxImport>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) obj_source: Option<assets_catalog::ObjImport>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) zip_source: Option<assets_catalog::ZipImport>,
}

impl ManualVersion {
    pub(super) fn valid(&self) -> bool {
        assets_catalog::valid_id(&self.asset_id) && characters::valid_digest(&self.baseline_sha256)
            && self.static_transform.as_ref().is_none_or(|receipt|receipt.valid())
            && self.static_join.as_ref().is_none_or(|receipt|receipt.valid())
            && !(self.static_join.is_some() && self.static_transform.is_some())
            && self.fbx_source.as_ref().is_none_or(|fbx|fbx.valid()
                && self.static_join.is_none() && self.static_transform.is_none())
            && self.obj_source.as_ref().is_none_or(|obj|obj.valid()
                && self.fbx_source.is_none() && self.static_join.is_none() && self.static_transform.is_none())
            && self.zip_source.as_ref().is_none_or(|zip|zip.valid() && self.fbx_source.is_none()
                && self.obj_source.is_none() && self.static_join.is_none() && self.static_transform.is_none())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Request {
    project_id: String,
    id: String,
    parent_artifact_id: String,
    relative_path: String,
    expected_sha256: String,
    expected_sidecars: Option<Vec<Sidecar>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Sidecar {
    relative_path: String,
    expected_sha256: String,
}

pub(crate) fn stage(root: &Path, project: &str, req: Request) -> Result<Value, String> {
    let extension = Path::new(&req.relative_path).extension();
    if extension.is_some_and(|e|e.eq_ignore_ascii_case("obj")) {
        return stage_obj(root,project,req);
    }
    if req.expected_sidecars.is_some() {
        return Err("expectedSidecars is only supported for a loose OBJ.".into());
    }
    if extension.is_some_and(|e|e.eq_ignore_ascii_case("zip")) {
        return stage_zip(root,project,req);
    }
    if extension.is_some_and(|e|e.eq_ignore_ascii_case("fbx")) {
        return stage_binary_fbx(root,project,req);
    }
    if req.project_id != project
        || !assets_catalog::valid_id(&req.id)
        || !characters::valid_digest(&req.parent_artifact_id)
        || !characters::valid_digest(&req.expected_sha256)
    {
        return Err("Use one exact asset, project, Current and returned GLB SHA-256.".into());
    }
    if req.parent_artifact_id == req.expected_sha256 {
        return Err("The returned GLB is identical to Current.".into());
    }
    let member = crate::production::inbox_glb_path(&req.relative_path)?;
    let asset_folder = Path::new("assets").join(&req.id);
    let folder = root.join(&asset_folder);
    let scope = || viewer_inspect::check_card_path(root, project, &req.id, &folder);
    scope()?;
    let catalog = projects::open_regular_member(root, Path::new(assets_catalog::INDEX))
        .and_then(assets_catalog::Catalog::from_stream)?;
    let saved = viewer_inspect::review(root, &folder)?;
    let current = saved.current.as_ref().filter(|r| r.id() == req.parent_artifact_id)
        .ok_or("Current changed; refresh the exact parent artifact.")?;
    let origin = ManualVersion {asset_id: req.id.clone(), baseline_sha256: current.id().into(),static_transform:None,static_join:None,fbx_source:None,obj_source:None,zip_source:None};
    let replay = saved.candidate.as_ref().is_some_and(|c| c.id()==req.expected_sha256
        && c.manual_version.as_ref()==Some(&origin));
    if saved.candidate.is_some() && !replay {
        return Err("Resolve the existing Candidate before registering another version.".into());
    }
    if saved.previous.as_ref().is_some_and(|r| r.id()==req.expected_sha256) ||
        saved.archived().iter().any(|r|r.id()==req.expected_sha256) {
        return Err("That version already exists in Review history. Restore it explicitly.".into());
    }
    let read = |p: &Path| projects::open_regular_member(root,p)
        .map_err(|_| "The selected file is missing or is not a regular project-local member.".to_owned());
    let current_path = current.path(&asset_folder);
    let baseline = read(&current_path)?;
    let baseline_stamp = baseline.metadata().map_err(|e|e.to_string())?;
    if baseline_stamp.len()==0 || baseline_stamp.len()>glb::MAX_FILE ||
        projects::stream(baseline, std::io::sink(), baseline_stamp.len())?.1 != current.id() {
        return Err("The saved Current GLB is changed or oversized.".into());
    }
    let source = read(member)?;
    let stamp = source.metadata().map_err(|e|e.to_string())?;
    let size = stamp.len();
    if size==0 || size>glb::ASSET_INBOX_FILE {
        return Err("Use a nonempty inbox GLB no larger than 128 MiB.".into());
    }
    let bytes = glb::sized_verified_bytes(source,size,&req.expected_sha256)?;
    let scene = glb::parse_staged_bytes(PathBuf::from("Returned model.glb"),bytes.clone())?;
    if scene.triangles==0 {
        return Err("The returned GLB has no renderable triangles.".into());
    }
    drop(scene);
    let _catalog = projects::lease(root,".assets.lock")?;
    let live_catalog=projects::open_regular_member(root,Path::new(assets_catalog::INDEX))
        .and_then(assets_catalog::Catalog::from_stream)?;
    if live_catalog!=catalog {
        return Err("The asset catalog changed before registration.".into());
    }
    let _review = saved.lock(&folder)?;
    scope()?;
    if viewer_inspect::review(root,&folder)?!=saved
        || !viewer_inspect::same_object(&baseline_stamp,&read(&current_path)?.metadata().map_err(|e|e.to_string())?)
        || !viewer_inspect::same_object(&stamp,&read(member)?.metadata().map_err(|e|e.to_string())?) {
        return Err("The asset, Current or selected inbox GLB changed. Reload before registering.".into());
    }
    if replay {
        let existing = read(&saved.candidate.as_ref().expect("exact replay").path(&asset_folder))?;
        if projects::stream(existing,std::io::sink(),size)?.1!=req.expected_sha256 {
            return Err("The saved Candidate no longer matches its exact checksum.".into());
        }
    } else {
        let version = Revision {id:req.expected_sha256.clone(),
            name:member.file_name().and_then(|n| n.to_str()).unwrap_or("Returned model.glb").chars().take(160).collect(),
            prop_return:None,texture_edit:None,geometry_edit:None,manual_version:Some(origin)};
        saved.stage_audited_candidate_locked(&folder,&bytes,version)?;
    }
    Ok(json!({"projectId":project,"assetId":req.id,"parentArtifactId":req.parent_artifact_id,
        "artifactId":req.expected_sha256,"slot":"candidate","status":"pending-review",
        "idempotent":replay,"approved":false,"productionAuditRecorded":false}))
}


fn verify_model_member(root:&Path,path:&Path,len:u64,sha:&str,label:&str)->Result<(),String>{
    let file=projects::open_regular_member(root,path)?;
    if file.metadata().map_err(|e|e.to_string())?.len()!=len
        || projects::stream(file,std::io::sink(),len)?.1!=sha {
        return Err(format!("The exact {label} bytes have changed."));
    }
    Ok(())
}

fn stage_binary_fbx(root:&Path,project:&str,req:Request)->Result<Value,String>{
    use sha2::{Digest,Sha256};
    use crate::production::FbxSourceSnapshot;
    if req.project_id!=project || !assets_catalog::valid_id(&req.id)
        || !characters::valid_digest(&req.parent_artifact_id)
        || !characters::valid_digest(&req.expected_sha256) {
        return Err("Use an exact Asset, Current and binary inbox FBX checksum.".into());
    }
    let member=crate::production::inbox_model_path(&req.relative_path,"fbx")?;
    let name=member.file_name().and_then(|n|n.to_str()).ok_or("Missing valid FBX source name.")?;
    let card=Path::new("assets").join(&req.id);
    let folder=root.join(&card);
    let scope=||viewer_inspect::check_card_path(root,project,&req.id,&folder);
    let catalog=||projects::open_regular_member(root,Path::new(assets_catalog::INDEX))
        .and_then(assets_catalog::Catalog::from_stream);
    scope()?;
    let before_catalog=catalog()?;
    let saved=viewer_inspect::review(root,&folder)?;
    let current=saved.current.as_ref().filter(|r|r.id()==req.parent_artifact_id)
        .ok_or("Current changed; refresh the exact parent artifact.")?;
    let baseline=current.path(&card);
    let opened=projects::open_regular_member(root,&baseline)?;
    let len=opened.metadata().map_err(|e|e.to_string())?.len();
    if len==0 || len>glb::MAX_FILE || projects::stream(opened,std::io::sink(),len)?.1!=current.id(){
        return Err("The saved Current GLB is changed or oversized.".into());
    }
    let recheck=||->Result<(),String>{
        scope()?;
        if catalog()?!=before_catalog || viewer_inspect::review(root,&folder)?!=saved {
            return Err("The asset catalog or Review changed. Refresh before registering.".into());
        }
        verify_model_member(root,&baseline,len,current.id(),"Current GLB")
    };
    let reply=|origin:&assets_catalog::FbxImport,replayed:bool|json!({
        "projectId":project,"assetId":req.id,"parentArtifactId":req.parent_artifact_id,
        "artifactId":origin.model_sha256,"sourceFormat":"fbx","sourceSha256":origin.source_sha256,
        "slot":"candidate","status":"pending-review","idempotent":replayed,
        "approved":false,"productionAuditRecorded":false
    });
    if let Some(candidate)=saved.candidate.as_ref(){
        let origin=candidate.manual_version.as_ref()
            .filter(|o|o.asset_id==req.id && o.baseline_sha256==req.parent_artifact_id)
            .and_then(|o|o.fbx_source.as_ref())
            .filter(|f|f.model_sha256==candidate.id() && f.source_sha256==req.expected_sha256 && f.original==name)
            .ok_or("Resolve the existing Candidate before registering a different version.")?;
        verify_model_member(root,&origin.source_path(&card),origin.source_bytes,&origin.source_sha256,"saved original FBX")?;
        verify_model_member(root,&candidate.path(&card),origin.model_bytes,candidate.id(),"saved Candidate GLB")?;
        recheck()?;
        return Ok(reply(origin,true));
    }
    let snapshot=FbxSourceSnapshot::from_inbox(root,member,crate::production::STATIC_FBX_BYTES,&req.expected_sha256)?;
    let scene=snapshot.scene()?;
    let model_sha=format!("{:x}",Sha256::digest(&*scene.bytes));
    if scene.triangles==0 || scene.bytes.is_empty() || scene.bytes.len()>384*1024*1024 {
        return Err("The derived FBX preview is empty or exceeds the supported model budget.".into());
    }
    if model_sha==current.id() {
        return Err("The derived FBX model is identical to Current.".into());
    }
    if saved.previous.as_ref().is_some_and(|r|r.id()==model_sha)
        || saved.archived().iter().any(|r|r.id()==model_sha) {
        return Err("That derived version already exists in Review history. Restore it explicitly.".into());
    }
    let origin=assets_catalog::FbxImport{
        original:name.into(), source_sha256:snapshot.original.sha256.clone(),
        source_bytes:snapshot.original.bytes, model_sha256:model_sha.clone(), model_bytes:scene.bytes.len() as u64,
    };
    if !origin.valid(){return Err("The exact FBX Candidate receipt is invalid.".into());}
    let _catalog=projects::lease(root,".assets.lock")?;
    let _review=saved.lock(&folder)?;
    recheck()?;
    snapshot.check_source()?;
    let original=origin.source_path(&card);
    let sources=original.parent().ok_or("Missing managed source directory.")?;
    let known=projects::checked(root,sources)?;
    if known.as_ref().is_some_and(|m|!m.is_dir()){
        return Err("The managed source folder is not a regular directory.".into());
    }
    if known.is_none(){fs::create_dir(root.join(sources)).map_err(|e|e.to_string())?;}
    if !projects::checked(root,sources)?.is_some_and(|m|m.is_dir()){
        return Err("The managed source folder changed.".into());
    }
    let mut installed=false;
    if projects::checked(root,&original)?.is_none(){
        let temp=tempfile::Builder::new().prefix(".af-fbx-candidate-").tempdir_in(root.join(sources))
            .map_err(|e|e.to_string())?;
        let frozen=temp.path().join("original.fbx");
        snapshot.copy_original(&frozen)?;
        snapshot.check_source()?;
        fs::hard_link(&frozen,root.join(&original)).map_err(|e|format!("Cannot retain the original FBX safely: {e}"))?;
        installed=true;
    }
    let result=(||{
        verify_model_member(root,&original,origin.source_bytes,&origin.source_sha256,"retained original FBX")?;
        recheck()?;
        snapshot.check_source()?;
        let revision=Revision{id:model_sha,name:name.into(),prop_return:None,texture_edit:None,geometry_edit:None,
            manual_version:Some(ManualVersion{asset_id:req.id.clone(),baseline_sha256:req.parent_artifact_id.clone(),
                static_transform:None,static_join:None,fbx_source:Some(origin.clone()),obj_source:None,zip_source:None})};
        saved.stage_audited_candidate_locked(&folder,&scene.bytes,revision)?;
        Ok(reply(&origin,false))
    })();
    if result.is_err() && installed
        && verify_model_member(root,&original,origin.source_bytes,&origin.source_sha256,"new source FBX").is_ok() {
        let _=fs::remove_file(root.join(&original));
    }
    result
}

fn stage_obj(root: &Path, project: &str, req: Request) -> Result<Value, String> {
    use crate::production::ObjSourceSnapshot;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::io::Write;

    if req.project_id != project || !assets_catalog::valid_id(&req.id)
        || !characters::valid_digest(&req.parent_artifact_id)
        || !characters::valid_digest(&req.expected_sha256)
    {
        return Err("Use an exact Asset, Current and inbox OBJ checksum.".into());
    }
    let member = crate::production::inbox_model_path(&req.relative_path, "obj")?;
    let name = member.file_name().and_then(|n| n.to_str()).ok_or("Invalid inbox OBJ name.")?;
    let sidecars = req.expected_sidecars.as_ref().ok_or("OBJ requires expectedSidecars, including an empty list if it has none.")?;
    if sidecars.len() > 31 { return Err("Use at most 31 OBJ sidecars.".into()); }
    let mut manifest = BTreeMap::from([(name.to_owned(), req.expected_sha256.clone())]);
    for file in sidecars {
        if manifest.insert(file.relative_path.clone(), file.expected_sha256.clone()).is_some() {
            return Err("The OBJ source or a sidecar path was declared twice.".into());
        }
    }
    ObjSourceSnapshot::check_inbox_manifest(member, &manifest)?;
    let card = Path::new("assets").join(&req.id);
    let folder = root.join(&card);
    let scope = || viewer_inspect::check_card_path(root, project, &req.id, &folder);
    let catalog = || projects::open_regular_member(root, Path::new(assets_catalog::INDEX))
        .and_then(assets_catalog::Catalog::from_stream);
    scope()?;
    let before_catalog = catalog()?;
    let saved = viewer_inspect::review(root, &folder)?;
    let current = saved.current.as_ref().filter(|r| r.id() == req.parent_artifact_id)
        .ok_or("Current changed; refresh the exact parent artifact.")?;
    let baseline = current.path(&card);
    let len = projects::open_regular_member(root, &baseline)?.metadata().map_err(|e|e.to_string())?.len();
    if len == 0 || len > glb::MAX_FILE { return Err("The saved Current GLB is empty or oversized.".into()); }
    verify_model_member(root, &baseline, len, current.id(), "Current GLB")?;
    let recheck = || -> Result<(), String> {
        scope()?;
        if catalog()? != before_catalog || viewer_inspect::review(root, &folder)? != saved {
            return Err("The asset catalog or Review changed. Refresh before registering.".into());
        }
        verify_model_member(root, &baseline, len, current.id(), "Current GLB")
    };
    let reply = |origin: &assets_catalog::ObjImport, replayed: bool| json!({
        "projectId":project,"assetId":req.id,"parentArtifactId":req.parent_artifact_id,
        "artifactId":origin.model_sha256,"sourceFormat":"obj","sourceSha256":req.expected_sha256,
        "sidecarCount":origin.originals.len()-1,"slot":"candidate","status":"pending-review",
        "idempotent":replayed,"approved":false,"productionAuditRecorded":false
    });
    if let Some(candidate) = &saved.candidate {
        let origin = candidate.manual_version.as_ref()
            .filter(|o| o.asset_id == req.id && o.baseline_sha256 == req.parent_artifact_id)
            .and_then(|o|o.obj_source.as_ref())
            .filter(|o|o.original == name && o.model_sha256 == candidate.id()
                && o.originals.len() == manifest.len()
                && o.originals.iter().all(|a|manifest.get(&a.original)==Some(&a.sha256)))
            .ok_or("Resolve the existing Candidate before registering a different version.")?;
        for a in &origin.originals {
            verify_model_member(root, &assets_catalog::ObjImport::path_for(&card,a), a.bytes, &a.sha256, "saved OBJ or sidecar")?;
        }
        verify_model_member(root, &candidate.path(&card), origin.model_bytes, candidate.id(), "saved Candidate GLB")?;
        recheck()?;
        return Ok(reply(origin, true));
    }
    let snapshot = ObjSourceSnapshot::from_inbox(root, member, 1024*1024*1024, manifest)?;
    let scene = snapshot.scene()?;
    let model_sha = format!("{:x}", Sha256::digest(&*scene.bytes));
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() > 384*1024*1024 {
        return Err("The derived OBJ preview is empty or exceeds the supported model budget.".into());
    }
    if model_sha == current.id() || saved.previous.as_ref().is_some_and(|r|r.id()==model_sha)
        || saved.archived().iter().any(|r|r.id()==model_sha)
    {
        return Err("That derived OBJ version already exists in Review.".into());
    }
    let origin = assets_catalog::ObjImport{
        original: name.into(), originals: snapshot.originals().map(|(a,_)|a.clone()).collect(),
        model_sha256: model_sha.clone(), model_bytes: scene.bytes.len() as u64,
    };
    if !origin.valid() {return Err("The exact OBJ Candidate receipt is invalid.".into());}
    let _catalog = projects::lease(root, ".assets.lock")?;
    let _review = saved.lock(&folder)?;
    recheck()?;
    snapshot.check_input_members()?;
    let sources = card.join(assets_catalog::SOURCES);
    let known = projects::checked(root, &sources)?;
    if known.as_ref().is_some_and(|m|!m.is_dir()){return Err("The managed source folder is not a regular directory.".into());}
    if known.is_none(){fs::create_dir(root.join(&sources)).map_err(|e|e.to_string())?;}
    if !projects::checked(root, &sources)?.is_some_and(|m|m.is_dir()){return Err("The managed source folder changed.".into());}
    let temp = tempfile::Builder::new().prefix(".af-obj-candidate-").tempdir_in(root.join(&sources)).map_err(|e|e.to_string())?;
    let mut installed = Vec::new();
    let result = (||{
        for (a,bytes) in snapshot.originals(){
            let target = assets_catalog::ObjImport::path_for(&card,a);
            if projects::checked(root,&target)?.is_none(){
                let mut staged=tempfile::NamedTempFile::new_in(temp.path()).map_err(|e|e.to_string())?;
                staged.write_all(bytes).and_then(|_|staged.as_file().sync_all()).map_err(|e|e.to_string())?;
                // Install a regular copy before running the project member verifier:
                // the temporary name must no longer share its inode.
                drop(staged.persist_noclobber(root.join(&target))
                    .map_err(|e|format!("Cannot retain an original OBJ member safely: {e}"))?);
                installed.push((target.clone(),a.bytes,a.sha256.clone()));
            }
            verify_model_member(root,&target,a.bytes,&a.sha256,"retained OBJ or sidecar")?;
        }
        recheck()?;
        snapshot.check_input_members()?;
        let revision=Revision{id:model_sha,name:name.into(),prop_return:None,texture_edit:None,geometry_edit:None,
            manual_version:Some(ManualVersion{asset_id:req.id.clone(),baseline_sha256:req.parent_artifact_id.clone(),
                static_transform:None,static_join:None,fbx_source:None,obj_source:Some(origin.clone()),zip_source:None})};
        saved.stage_audited_candidate_locked(&folder,&scene.bytes,revision)?;
        Ok(reply(&origin,false))
    })();
    if result.is_err() {
        for (path,len,sha) in installed {
            if verify_model_member(root,&path,len,&sha,"new OBJ member").is_ok(){
                let _=fs::remove_file(root.join(&path));
            }
        }
    }
    result
}

fn verify_retained_zip(root:&Path,card:&Path,origin:&assets_catalog::ZipImport)->Result<(),String>{
    verify_model_member(root,&origin.archive_path(card),origin.archive_bytes,&origin.archive_sha256,"saved ZIP archive")?;
    if let Some(fbx)=origin.fbx_path(card){
        verify_model_member(root,&fbx,origin.member_bytes,&origin.member_sha256,"saved ZIP FBX member")?;
    }
    for file in &origin.obj_originals {
        verify_model_member(root,&assets_catalog::ObjImport::path_for(card,file),file.bytes,&file.sha256,"saved ZIP OBJ member or sidecar")?;
    }
    Ok(())
}

fn stage_zip(root:&Path,project:&str,req:Request)->Result<Value,String>{
    use crate::production::AssetZipSnapshot;
    use sha2::{Digest,Sha256};
    use std::io::Write;
    if req.project_id!=project || !assets_catalog::valid_id(&req.id)
        || !characters::valid_digest(&req.parent_artifact_id) || !characters::valid_digest(&req.expected_sha256)
    {
        return Err("Use an exact Asset, Current and inbox ZIP checksum.".into());
    }
    let member=crate::production::inbox_model_path(&req.relative_path,"zip")?;
    let name=member.file_name().and_then(|n|n.to_str()).ok_or("Invalid inbox ZIP name.")?;
    let card=Path::new("assets").join(&req.id);
    let folder=root.join(&card);
    let scope=||viewer_inspect::check_card_path(root,project,&req.id,&folder);
    let catalog=||projects::open_regular_member(root,Path::new(assets_catalog::INDEX))
        .and_then(assets_catalog::Catalog::from_stream);
    scope()?;
    let before_catalog=catalog()?;
    let saved=viewer_inspect::review(root,&folder)?;
    let current=saved.current.as_ref().filter(|r|r.id()==req.parent_artifact_id)
        .ok_or("Current changed; refresh the exact parent artifact.")?;
    let baseline=current.path(&card);
    let len=projects::open_regular_member(root,&baseline)?.metadata().map_err(|e|e.to_string())?.len();
    if len==0 || len>glb::MAX_FILE {return Err("The saved Current GLB is empty or oversized.".into());}
    verify_model_member(root,&baseline,len,current.id(),"Current GLB")?;
    let recheck=||->Result<(),String>{
        scope()?;
        if catalog()?!=before_catalog || viewer_inspect::review(root,&folder)?!=saved {
            return Err("The asset catalog or Review changed. Refresh before registering.".into());
        }
        verify_model_member(root,&baseline,len,current.id(),"Current GLB")
    };
    let reply=|origin:&assets_catalog::ZipImport,idempotent:bool|json!({
        "projectId":project,"assetId":req.id,"parentArtifactId":req.parent_artifact_id,
        "artifactId":origin.model_sha256,"sourceFormat":"zip","sourceSha256":origin.archive_sha256,
        "memberSha256":origin.member_sha256,"memberFormat":crate::production::asset_zip_model_format(&origin.entry),
        "slot":"candidate","status":"pending-review","idempotent":idempotent,"approved":false,"productionAuditRecorded":false
    });
    if let Some(candidate)=&saved.candidate{
        let origin=candidate.manual_version.as_ref().filter(|o|o.asset_id==req.id && o.baseline_sha256==req.parent_artifact_id)
            .and_then(|o|o.zip_source.as_ref())
            .filter(|z|z.archive_sha256==req.expected_sha256 && z.model_sha256==candidate.id() && candidate.name==name)
            .ok_or("Resolve the existing Candidate before registering a different version.")?;
        verify_retained_zip(root,&card,origin)?;
        verify_model_member(root,&candidate.path(&card),origin.model_bytes,candidate.id(),"saved Candidate GLB")?;
        recheck()?;
        return Ok(reply(origin,true));
    }
    let (snapshot,scene)=AssetZipSnapshot::from_inbox(root,member,1024*1024*1024,&req.expected_sha256)?;
    let model_sha=format!("{:x}",Sha256::digest(&*scene.bytes));
    if scene.triangles==0 || scene.bytes.is_empty() || scene.bytes.len()>384*1024*1024 {
        return Err("The ZIP preview is empty or exceeds the supported model budget.".into());
    }
    if model_sha==current.id() || saved.previous.as_ref().is_some_and(|r|r.id()==model_sha)
        || saved.archived().iter().any(|r|r.id()==model_sha) {
        return Err("That ZIP model already exists in Review.".into());
    }
    let origin=assets_catalog::ZipImport{
        entry:snapshot.entry.clone(), archive_sha256:snapshot.archive_sha256.clone(),
        archive_bytes:snapshot.bytes().len() as u64, member_sha256:snapshot.member_sha256.clone(), member_bytes:snapshot.member_bytes,
        model_sha256:model_sha.clone(),model_bytes:scene.bytes.len() as u64,
        obj_originals:snapshot.obj.as_ref().map_or_else(Vec::new,|obj|obj.originals().map(|(a,_)|a.clone()).collect()),
    };
    if !origin.valid(){return Err("The exact ZIP Candidate receipt is invalid.".into());}
    let _catalog=projects::lease(root,".assets.lock")?;
    let _review=saved.lock(&folder)?;
    recheck()?;
    snapshot.check_inbox_source()?;
    let sources=card.join(assets_catalog::SOURCES);
    let known=projects::checked(root,&sources)?;
    if known.as_ref().is_some_and(|m|!m.is_dir()){return Err("The managed source folder is not a regular directory.".into());}
    if known.is_none(){fs::create_dir(root.join(&sources)).map_err(|e|e.to_string())?;}
    if !projects::checked(root,&sources)?.is_some_and(|m|m.is_dir()){return Err("The managed source folder changed.".into());}
    let temp=tempfile::Builder::new().prefix(".af-zip-candidate-").tempdir_in(root.join(&sources)).map_err(|e|e.to_string())?;
    let mut installed=Vec::new();
    let result=(||{
        let mut keep=|target:PathBuf,bytes:&[u8],sha:&str|->Result<(),String>{
            let len=bytes.len() as u64;
            if projects::checked(root,&target)?.is_none(){
                let mut copy=tempfile::NamedTempFile::new_in(temp.path()).map_err(|e|e.to_string())?;
                copy.write_all(bytes).and_then(|_|copy.as_file().sync_all()).map_err(|e|e.to_string())?;
                drop(copy.persist_noclobber(root.join(&target)).map_err(|e|format!("Cannot retain a ZIP source safely: {e}"))?);
                installed.push((target.clone(),len,sha.to_owned()));
            }
            verify_model_member(root,&target,len,sha,"retained ZIP source")
        };
        keep(origin.archive_path(&card),snapshot.bytes(),&origin.archive_sha256)?;
        if let Some(fbx)=&snapshot.fbx {
            keep(origin.fbx_path(&card).ok_or("Missing exact ZIP FBX receipt.")?,fbx,&origin.member_sha256)?;
        }
        if let Some(obj)=&snapshot.obj{
            for (a,bytes) in obj.originals(){keep(assets_catalog::ObjImport::path_for(&card,a),bytes,&a.sha256)?;}
        }
        recheck()?;
        snapshot.check_inbox_source()?;
        let revision=Revision{id:model_sha,name:name.into(),prop_return:None,texture_edit:None,geometry_edit:None,
            manual_version:Some(ManualVersion{asset_id:req.id.clone(),baseline_sha256:req.parent_artifact_id.clone(),
                static_transform:None,static_join:None,fbx_source:None,obj_source:None,zip_source:Some(origin.clone())})};
        saved.stage_audited_candidate_locked(&folder,&scene.bytes,revision)?;
        Ok(reply(&origin,false))
    })();
    if result.is_err(){
        for (path,len,sha) in installed{
            if verify_model_member(root,&path,len,&sha,"new ZIP source").is_ok(){let _=fs::remove_file(root.join(&path));}
        }
    }
    result
}
