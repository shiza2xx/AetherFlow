//! Headless native registration of a byte-pinned model or single-model archive.
use super::*;
use crate::{production, projects, viewer_inspect, workspace::Slot};
use serde_json::{Value, json};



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
        return Err("Supply the exact inbox file SHA-256 and a nonempty idempotency key.".into());
    }
    let extension = Path::new(&req.relative_path).extension();
    let zip = extension.is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let fbx = extension.is_some_and(|e| e.eq_ignore_ascii_case("fbx"));
    let relative = if zip { production::inbox_model_path(&req.relative_path, "zip")? }
        else if fbx { production::inbox_model_path(&req.relative_path, "fbx")? }
        else { production::inbox_glb_path(&req.relative_path)? };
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
        if receipt.request_sha256!=fingerprint || (!zip && !fbx && receipt.original_sha256!=req.expected_sha256) {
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
        if zip {
            let archive = asset.zip_import.as_ref().filter(|origin|
                origin.archive_sha256 == req.expected_sha256 && origin.model_sha256 == receipt.original_sha256)
                .ok_or("The saved ZIP no longer matches the original Asset registration.")?;
            let file = projects::open_regular_member(root, &archive.archive_path(member))?;
            if file.metadata().map_err(|e|e.to_string())?.len() != archive.archive_bytes
                || projects::stream(file, std::io::sink(), archive.archive_bytes)?.1 != archive.archive_sha256 {
                return Err("The registered ZIP archive changed. Nothing was recreated.".into());
            }
        } else if fbx {
            let source = asset.fbx_import.as_ref().filter(|origin|
                origin.source_sha256 == req.expected_sha256 && origin.model_sha256 == receipt.original_sha256)
                .ok_or("The saved FBX no longer matches the original Asset registration.")?;
            let file = projects::open_regular_member(root, &source.source_path(member))?;
            if file.metadata().map_err(|e|e.to_string())?.len() != source.source_bytes
                || projects::stream(file, std::io::sink(), source.source_bytes)?.1 != source.source_sha256 {
                return Err("The registered source FBX changed. Nothing was recreated.".into());
            }
        }
        let file=projects::open_regular_member(root,&exact.path(member))?;
        let len=file.metadata().map_err(|e|e.to_string())?.len();
        let max_model_bytes = if zip || fbx { 384 * 1024 * 1024 } else { glb::ASSET_INBOX_FILE };
        if len==0 || len>max_model_bytes
            || projects::stream(file,std::io::sink(),len)?.1!=receipt.original_sha256
            || scope()?!=catalog || viewer_inspect::review(root,&folder)?!=saved {
            return Err("The registered Asset, its model or saved Review changed. Nothing was recreated.".into());
        }
        return Ok(receipt_reply(project,receipt,true));
    }
    if catalog.entries.len()>=MAX_ENTRIES {
        return Err("This catalog can contain up to 200 assets.".into());
    }
    let (scene, source) = if zip {
        let (source, scene) = production::AssetZipSnapshot::from_inbox(
            root, relative, MAX_BATCH_BYTES, &req.expected_sha256,
        )?;
        (scene, Some(SourceSnapshot::Zip(source)))
    } else if fbx {
        let source = production::FbxSourceSnapshot::from_inbox(
            root, relative, MAX_BATCH_BYTES, &req.expected_sha256,
        )?;
        (source.scene()?, Some(SourceSnapshot::Fbx(source)))
    } else {
        let file=projects::open_regular_member(root,relative)?;
        let size=file.metadata().map_err(|e|e.to_string())?.len();
        if size==0 || size>glb::ASSET_INBOX_FILE {
            return Err("Use a nonempty inbox GLB no larger than 128 MiB.".into());
        }
        let bytes=glb::sized_verified_bytes(file,size,&req.expected_sha256)?;
        (glb::parse_staged_bytes(pending.path.clone(),bytes)?, None)
    };
    if scene.triangles==0 {
        return Err("The registered GLB has no renderable triangles.".into());
    }
    let original_sha256 = if zip || fbx { hash(&scene.bytes) } else { req.expected_sha256 };
    let pin=Pin{project_id:project.to_owned(),key:key.clone(),request_sha256:fingerprint,original_sha256,prepared:Some((scene, source))};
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
    prepared: Option<(glb::Scene, Option<SourceSnapshot>)>,
}

impl Pin {
    pub(super) fn take_prepared(&mut self) -> Option<(glb::Scene, Option<SourceSnapshot>)> { self.prepared.take() }
}

fn receipt_reply(project:&str,receipt:&Receipt,replayed:bool)->Value {
    json!({"projectId":project,"assetId":receipt.asset_id,"originalSha256":receipt.original_sha256,
        "created":!replayed,"replayed":replayed,"exportApprovalChanged":false,"selectionChanged":false})
}
