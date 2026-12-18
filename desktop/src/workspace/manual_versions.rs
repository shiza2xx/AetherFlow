//! Exact manual asset version import; never an automatic approval.
use super::*;
use crate::{assets_catalog, characters, glb, projects, viewer_inspect};
use serde_json::{Value, json};

const MAX_RETURN: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ManualVersion {
    pub(crate) asset_id: String,
    pub(crate) baseline_sha256: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) static_transform: Option<super::static_transform::Receipt>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(crate) static_join: Option<super::static_join::Receipt>,
}

impl ManualVersion {
    pub(super) fn valid(&self) -> bool {
        assets_catalog::valid_id(&self.asset_id) && characters::valid_digest(&self.baseline_sha256)
            && self.static_transform.as_ref().is_none_or(|receipt|receipt.valid())
            && self.static_join.as_ref().is_none_or(|receipt|receipt.valid())
            && !(self.static_join.is_some() && self.static_transform.is_some())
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
}

pub(crate) fn stage(root: &Path, project: &str, req: Request) -> Result<Value, String> {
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
    let origin = ManualVersion {asset_id: req.id.clone(), baseline_sha256: current.id().into(),static_transform:None,static_join:None};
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
    if size==0 || size>MAX_RETURN {
        return Err("Use a nonempty inbox GLB no larger than 64 MiB.".into());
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
