//! A whole-model guide for a current, independently approved shared Geometry return.
use super::*;
use super::partition::{PartitionGuidePin, is_partition_geometry, partition_guide_pin};
use crate::asset_studio_jobs::catalog::image_roles::module_return::{ModuleGuidePin, module_guide_pin};

pub(crate) const GUIDE_STORE: &str = "asset-studio-shared-guides";
const GUIDE: &str = "guide.png";
const RECEIPT: &str = "receipt.json";
const MAX_GUIDES: usize = 256;
const MAX_PNG: u64 = 2 * 1024 * 1024;
const MAX_RECEIPT: u64 = 32 * 1024;

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct GuideOperations(Vec<Operation>);

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Operation {
    body: Receipt,
    receipt_sha256: String,
    receipt_bytes: u64,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    schema_version: u32,
    operation_id: Uuid,
    binding: GuideBinding,
    report_sha256: String,
    png_sha256: String,
    png_bytes: u64,
    foreground_pixels: u32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum GuideBinding {
    Shared(Pin),
    Module(ModuleGuidePin),
    Partition(PartitionGuidePin),
}

impl GuideBinding {
    fn job_id(&self) -> &str {
        match self { Self::Shared(p) => &p.job_id, Self::Module(p) => &p.job_id, Self::Partition(p) => &p.job_id }
    }

    fn source_sha256(&self) -> &str {
        match self { Self::Shared(p) => &p.source_sha256, Self::Module(p) => &p.source_sha256, Self::Partition(p) => &p.source_sha256 }
    }

    fn key(&self) -> (u8, &str, Uuid) {
        match self {
            Self::Shared(pin) => (0, &pin.job_id, pin.shared_source_id),
            Self::Module(pin) => (1, &pin.job_id, pin.geometry_id),
            Self::Partition(pin) => (2, &pin.job_id, pin.partition_geometry_id),
        }
    }

    fn binds(&self, drafts: &[&Draft], operation_id: Uuid) -> bool {
        match self {
            Self::Shared(pin) => ![pin.shared_source_id,pin.artifact_id,pin.sheet_artifact_id].contains(&operation_id)
                && drafts.iter().any(|d| d.id == pin.job_id && d.shared_sources.0.iter()
                    .any(|row| row.id == pin.shared_source_id && Pin::for_accepted(d,row).as_ref() == Some(pin))),
            Self::Module(pin) => ![pin.item_id,pin.geometry_id].contains(&operation_id)
                && drafts.iter().any(|draft| pin.binds(draft)),
            Self::Partition(pin) => ![pin.item_id,pin.partition_geometry_id].contains(&operation_id)
                && drafts.iter().any(|draft| pin.binds(draft)),
        }
    }
}

impl GuideOperations {
    pub(crate) fn is_empty(&self) -> bool { self.0.is_empty() }

    pub(crate) fn valid(&self, drafts: &[&Draft]) -> bool {
        let mut ids = HashSet::new();
        let mut owners = HashSet::new();
        self.0.len() <= MAX_GUIDES && self.0.iter().all(|op| {
            let r = &op.body;
            let id = r.operation_id;
            r.schema_version == 1 && !id.is_nil() && ids.insert(id)
                && owners.insert(r.binding.key())
                && valid_digest(&r.report_sha256) && valid_digest(&r.png_sha256)
                && valid_digest(&op.receipt_sha256)
                && (1..=MAX_RECEIPT).contains(&op.receipt_bytes)
                && (1..=MAX_PNG).contains(&r.png_bytes)
                && (32..512*512).contains(&r.foreground_pixels)
                && r.binding.binds(drafts, id)
        })
    }

    pub(crate) fn backup_files(&self, root: &Path) -> R<Vec<(PathBuf, String)>> {
        let mut files = Vec::new();
        for op in &self.0 {
            op.verify(root)?;
            let dir = op.dir();
            files.push((dir.join(GUIDE), op.body.png_sha256.clone()));
            files.push((dir.join(RECEIPT), op.receipt_sha256.clone()));
        }
        Ok(files)
    }
}

impl Operation {
    fn dir(&self) -> PathBuf {
        Path::new(GUIDE_STORE).join(self.body.binding.job_id())
            .join(self.body.operation_id.to_string())
    }

    fn verify(&self, root: &Path) -> R<()> {
        let dir = self.dir();
        let receipt = read_entry(root, &dir.join(RECEIPT), self.receipt_bytes, &self.receipt_sha256)?;
        if serde_json::from_slice::<Receipt>(&receipt).ok().as_ref() != Some(&self.body) {
            return Err("The shared guide receipt no longer matches its saved result.".into());
        }
        let png = read_entry(root, &dir.join(GUIDE), self.body.png_bytes, &self.body.png_sha256)?;
        if crate::production::verify_orthographic_png(&png, "guide")? != self.body.foreground_pixels {
            return Err("The saved guide foreground no longer matches its receipt.".into());
        }
        Ok(())
    }

    fn reply(&self, project: &str, rev: u64, reused: bool) -> Value {
        let r = &self.body;
        let job = r.binding.job_id();
        let dir = format!("{GUIDE_STORE}/{job}/{}",r.operation_id);
        let mut reply = json!({
            "projectId":project,"jobId":job,"workflowRevision":rev,"mode":"guide",
            "operationId":r.operation_id,"sourceSha256":r.binding.source_sha256(),"reportSha256":r.report_sha256,
            "receiptSha256":self.receipt_sha256,"reused":reused,
            "outputs":[{"format":"png","path":format!("{dir}/{GUIDE}"),"sha256":r.png_sha256,
                "width":512,"height":512,"bytes":r.png_bytes,"foregroundPixels":r.foreground_pixels}],
        });
        match &r.binding {
            GuideBinding::Shared(pin) => { reply["sharedSourceId"] = json!(pin.shared_source_id); }
            GuideBinding::Module(pin) => {
                reply["itemId"] = json!(pin.item_id);
                reply["sourceArtifactId"] = json!(pin.geometry_id);
            }
            GuideBinding::Partition(pin) => {
                reply["itemId"] = json!(pin.item_id);
                reply["sourceArtifactId"] = json!(pin.partition_geometry_id);
            }
        }
        reply
    }
}

fn read_entry(root: &Path, path: &Path, bytes: u64, digest: &str) -> R<Vec<u8>> {
    let file = projects::open_regular_member(root, path).map_err(|_| "Cannot open the exact saved guide output.")?;
    let mut buffer = Vec::new();
    if projects::stream(file, &mut buffer, bytes)
        .map_or(true, |(size, actual)| size != bytes || actual != digest)
    {
        return Err("The saved guide output failed its size or SHA-256 check.".into());
    }
    Ok(buffer)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GuideRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: String,
    shared_source_id: Option<String>,
    item_id: Option<Uuid>,
    source_artifact_id: Option<Uuid>,
    expected_source_sha256: Option<String>,
}

pub(crate) fn run_guide(root: &Path, project: &str, req: GuideRequest) -> R<Value> {
    if req.project_id != project || req.mode != "guide" {
        return Err("The requested project or guide mode does not match this session.".into());
    }
    let resolve = |book: &Book, draft: &Draft| -> R<(GuideBinding, std::fs::File, u64)> {
        match (req.shared_source_id.as_deref(), req.item_id, req.source_artifact_id, req.expected_source_sha256.as_deref()) {
            (Some(shared), None, None, None) => {
                let (model, pin) = accepted_source(root, project, book, draft, exact_uuid(shared)?)?;
                model.verify(root)?;
                Ok((GuideBinding::Shared(pin), model.open(root)?, model.bytes))
            }
            (None, Some(item), Some(id), Some(sha)) if !item.is_nil() && !id.is_nil() && valid_digest(sha) => {
                if is_partition_geometry(draft, id) {
                    let (pin, file) = partition_guide_pin(root, project, book, draft, item, id, sha)?;
                    let bytes = pin.source_bytes;
                    return Ok((GuideBinding::Partition(pin), file, bytes));
                }
                let pin = module_guide_pin(root, project, draft, item, id, sha)?;
                let (file, bytes) = (pin.file(root)?, pin.source_bytes);
                Ok((GuideBinding::Module(pin), file, bytes))
            }
            _ => Err("Supply either the accepted shared source ID or one item, approved geometry ID and SHA-256.".into()),
        }
    };
    check_project(root, project)?;
    let index = Book::load(root)?;
    let draft = geometry(&index, project, &req.id, req.expected_revision)?;
    let (pin, input, input_bytes) = resolve(&index, draft)?;
    if let Some(old) = index.shared_guides.0.iter().find(|row| row.body.binding == pin) {
        old.verify(root)?;
        let latest = Book::load(root)?;
        let reopened = geometry(&latest, project, &req.id, req.expected_revision)?;
        if resolve(&latest, reopened)?.0 != pin || &latest != &index {
            return Err("The job changed before reopening the saved guide.".into());
        }
        check_project(root, project)?;
        return Ok(old.reply(project, req.expected_revision, true));
    }
    if index.shared_guides.0.len() >= MAX_GUIDES {
        return Err("This project reached its shared guide history limit.".into());
    }
    let image = crate::production::render_guide(input, input_bytes, pin.source_sha256())?;
    let receipt = Receipt {
        schema_version: 1, operation_id: Uuid::new_v4(), binding: pin.clone(),
        report_sha256: image.report_sha256, png_sha256: image.png_sha256,
        png_bytes: image.png.len() as u64, foreground_pixels: image.foreground_pixels,
    };
    let bytes = serde_json::to_vec(&receipt).map_err(err)?;
    let row = Operation { body:receipt, receipt_sha256:format!("{:x}", Sha256::digest(&bytes)),
                         receipt_bytes:bytes.len() as u64 };
    let (_lease, mut current, fresh) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    let recheck = |book: &Book, draft_after: &Draft| -> R<()> {
        let (after, _, size) = resolve(book, draft_after)?;
        if draft_after != draft || after != pin || size != input_bytes {
            return Err("The reviewed source changed before saving the guide.".into());
        }
        check_project(root, project)
    };
    recheck(&current, &fresh)?;
    if let Some(old) = current.shared_guides.0.iter().find(|r| r.body.binding == pin) {
        old.verify(root)?;
        return Ok(old.reply(project, req.expected_revision, true));
    }
    let previous = serde_json::to_vec(&current).map_err(err)?;
    let dir = row.dir();
    if projects::checked(root, &dir)?.is_some() {
        return Err("The new guide result directory already exists.".into());
    }
    let reply = row.reply(project, req.expected_revision, false);
    current.shared_guides.0.push(row);
    if !current.shared_guides.valid(&current.owned_drafts().collect::<Vec<_>>()) {
        return Err("Cannot register invalid or over-limit guide evidence.".into());
    }
    current.check_size()?;
    candidate::with_candidate_file(root, &dir.join(GUIDE), &image.png, || {
        candidate::with_candidate_file(root, &dir.join(RECEIPT), &bytes, || {
            current.shared_guides.0.last().ok_or("Missing staged guide.")?.verify(root)?;
            let latest = Book::load(root)?;
            if serde_json::to_vec(&latest).map_err(err)? != previous {
                return Err("The job index changed before publishing the shared guide.".into());
            }
            recheck(&latest, geometry(&latest, project, &req.id, req.expected_revision)?)?;
            current.save(root)
        })
    })?;
    Ok(reply)
}
