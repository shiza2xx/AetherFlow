//! Headless native counterpart of registering a new GLB Asset.
use super::*;
use crate::{production, projects, viewer_inspect, workspace::Slot};
use serde_json::{Value, json};

const MAX_INBOX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub(super) asset_id: String,
    pub(super) request_sha256: String,
    pub(super) original_sha256: String,
}

impl Receipt {
    pub(super) fn valid(&self) -> bool {
        valid_id(&self.asset_id) && valid_digest(&self.request_sha256)
            && valid_digest(&self.original_sha256)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Request {
    project_id: String,
    relative_path: String,
    expected_sha256: String,
    kind: Kind,
    name: Option<String>,
    idempotency_key: String,
}

pub(crate) fn register(root:&Path, project:&str, req:Request) -> Result<Value, String> {
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_digest(&req.expected_sha256) || !(8..=160).contains(&req.idempotency_key.len())
        || req.idempotency_key.trim()!=req.idempotency_key || req.idempotency_key.chars().any(char::is_control) {
        return Err("Supply the exact GLB SHA-256 and a nonempty idempotency key.".into());
    }
    let relative=production::inbox_glb_path(&req.relative_path)?;
    let mut pending=PendingAsset::from_path(root.join(relative),req.kind)?;
    if let Some(name)=&req.name {pending.rename(name)?;}
    let key=hash(req.idempotency_key.as_bytes());
    let fingerprint=hash(&serde_json::to_vec(&(relative,&pending.name,req.kind,&req.expected_sha256)).map_err(|e|e.to_string())?);
    let scope=|| {
        let (actual,info)=projects::inspect_project(root)?;
        if actual!=root || info.id!=project {
            return Err("The asset project changed before registration.".to_owned());
        }
        open_catalog(root)
    };
    let catalog=scope()?;
    if let Some(receipt)=catalog.registered_imports.get(&key) {
        if receipt.request_sha256!=fingerprint || receipt.original_sha256!=req.expected_sha256 {
            return Err("The idempotency key belongs to a different exact Asset import.".into());
        }
        let asset=catalog.get(&receipt.asset_id).ok_or("The original Asset card is missing.")?;
        let folder=asset.path(root);
        viewer_inspect::check_card_path(root,project,&asset.id,&folder)?;
        let saved=viewer_inspect::review(root,&folder)?;
        let exact=[Slot::Current,Slot::Previous].into_iter().filter_map(|s|saved.get(s))
            .chain(saved.archived()).find(|r|r.id()==receipt.original_sha256)
            .ok_or("The registered import no longer has that original Review revision.")?;
        let member=folder.strip_prefix(root).map_err(|_|"The registered Asset is outside this project.")?;
        let file=projects::open_regular_member(root,&exact.path(member))?;
        let len=file.metadata().map_err(|e|e.to_string())?.len();
        if len==0 || len>MAX_INBOX_BYTES
            || projects::stream(file,std::io::sink(),len)?.1!=receipt.original_sha256
            || scope()?!=catalog || viewer_inspect::review(root,&folder)?!=saved {
            return Err("The registered Asset, its model or saved Review changed. Nothing was recreated.".into());
        }
        return Ok(receipt_reply(project,receipt,true));
    }
    if catalog.entries.len()>=MAX_ENTRIES {
        return Err("This catalog can contain up to 200 assets.".into());
    }
    let file=projects::open_regular_member(root,relative)?;
    let size=file.metadata().map_err(|e|e.to_string())?.len();
    if size==0 || size>MAX_INBOX_BYTES {
        return Err("Use a nonempty inbox GLB no larger than 64 MiB.".into());
    }
    let bytes=glb::sized_verified_bytes(file,size,&req.expected_sha256)?;
    let scene=glb::parse_staged_bytes(pending.path.clone(),bytes)?;
    if scene.triangles==0 {
        return Err("The registered GLB has no renderable triangles.".into());
    }
    let pin=Pin{project_id:project.to_owned(),key:key.clone(),request_sha256:fingerprint,original_sha256:req.expected_sha256,scene:Some(scene)};
    let (next,_)=catalog.import_batch_scoped(root,&[pending],Some(pin))?;
    let receipt=next.registered_imports.get(&key).ok_or("The Asset registration receipt was not saved.")?;
    Ok(receipt_reply(project,receipt,false))
}

pub(super) fn open_catalog(root:&Path)->Result<Catalog,String>{
    match projects::checked(root,Path::new(INDEX))? {
        Some(_)=>projects::open_regular_member(root,Path::new(INDEX)).and_then(Catalog::from_stream),
        None=>Ok(Catalog::default()),
    }
}

fn hash(bytes:&[u8])->String {format!("{:x}",Sha256::digest(bytes))}

pub(super) struct Pin {
    pub(super) project_id: String,
    pub(super) key: String,
    pub(super) request_sha256: String,
    pub(super) original_sha256: String,
    scene: Option<glb::Scene>,
}

impl Pin {
    pub(super) fn take_scene(&mut self) -> Option<glb::Scene> { self.scene.take() }
}

fn receipt_reply(project:&str,receipt:&Receipt,replayed:bool)->Value {
    json!({"projectId":project,"assetId":receipt.asset_id,"originalSha256":receipt.original_sha256,
        "created":!replayed,"replayed":replayed,"exportApprovalChanged":false,"selectionChanged":false})
}
