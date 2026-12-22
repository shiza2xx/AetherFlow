//! Register a closed return and stage its own material Pending only after
//! a guarded Legacy verify-preview. MCP cannot approve geometry or material.
use super::{
    texture_handoff::{Group, material_inputs},
    *,
};
use crate::{
    asset_studio_jobs::catalog::image_roles::model_inbox::InboxGlb,
    glb,
    production::{MaterialAudit, MaterialBaseline, MaterialSummary, verify_material_return},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(crate) const MATERIAL_SOURCES_STORE: &str = "asset-studio-shared-material-sources";
pub(crate) const MATERIAL_RETURNS_STORE: &str = "asset-studio-shared-material-returns";
const SOURCE: &str = "source.glb";
const FBX_SOURCE: &str = "original.fbx";
const ZIP_SOURCE: &str = "original.zip";
const PREVIEW: &str = "preview.glb";
const RECEIPT: &str = "receipt.json";
const MAX_ROWS: usize = 1000;
const MAX_RECEIPT: u64 = 1024 * 1024;
const UNSAFE: &str = "Unsafe shared prop material project storage.";
const CHANGED: &str = "The shared prop material inputs changed. Read asset_job_get again.";
const LEFT: &str = "The selection changed. Reopen Geometry and choose the file again.";
#[path = "partition_material_review.rs"]
mod material_review;
pub(crate) use material_review::{
    MaterialReviewKey, MaterialReviewRow, material_review_rows, preview_prop_material,
    review_prop_material,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MaterialIntakeKey {
    pub(crate) item: Uuid,
    revision: u64,
    lineage: String,
}

pub(crate) enum LocalMaterialResult {
    Pending {
        draft: Draft,
        candidate: Uuid,
        reused: bool,
    },
    RegisteredOnly {
        error: String,
    },
}

struct Target<'a> {
    job: &'a str,
    revision: u64,
    item: Uuid,
}

struct InputGlb {
    name: String,
    sha256: String,
    stamp: fs::Metadata,
    bytes: Arc<Vec<u8>>,
    fbx: Option<(FbxOrigin,Vec<u8>)>,
    obj: Option<(ObjOrigin, Vec<Vec<u8>>)>,
    zip: Option<(ZipOrigin, Vec<u8>)>,
}

struct Registered {
    row: SourceRecord,
    created: bool,
}

struct Submitted {
    draft: Draft,
    candidate: Uuid,
    reused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MaterialRole {
    Material,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaterialRegisterRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: MaterialRole,
    item_id: String,
    paths: [String; 1],
    expected_sha256: String,
    #[serde(default)]
    expected_sidecars: Option<Vec<MaterialObjSidecar>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MaterialObjSidecar {
    relative_path: String,
    expected_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SingleMaterialMapRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: MaterialRole,
    item_id: String,
    artifact_ids: [String; 1],
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum MaterialMapRequest {
    Single(SingleMaterialMapRequest),
    Batch(MaterialSubmitRequest),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaterialSubmitRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: MaterialRole,
    assignments: Vec<Assignment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Assignment {
    artifact_id: String,
    item_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FilePin {
    bytes: u64,
    sha256: String,
}

impl FilePin {
    fn valid(&self, max: u64) -> bool {
        (1..=max).contains(&self.bytes) && valid_digest(&self.sha256)
    }
    fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        }
    }
    fn open(&self, root: &Path, member: &Path) -> R<fs::File> {
        let file = projects::open_regular_member(root, member).map_err(|_| UNSAFE)?;
        if file.metadata().map_err(|_| UNSAFE)?.len() != self.bytes {
            return Err("A saved material file failed its byte check.".into());
        }
        Ok(file)
    }
    fn read(&self, root: &Path, member: &Path, sink: impl Write) -> R<()> {
        if projects::stream(self.open(root, member)?, sink, self.bytes)
            .map_err(|_| "A saved material file failed verification.")?
            .1
            != self.sha256
        {
            return Err("A saved material file failed verification.".into());
        }
        Ok(())
    }
}

fn folder(store: &str, job: &str, item: Uuid, artifact: Uuid) -> PathBuf {
    Path::new(store)
        .join(job)
        .join(item.to_string())
        .join(artifact.to_string())
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FbxOrigin {
    name: String,
    pin: FilePin,
}

impl FbxOrigin {
    fn valid(&self)->bool {
        self.pin.valid(crate::production::STATIC_FBX_BYTES)
            && crate::production::inbox_model_path(&format!("production-model-inbox/{}",self.name),"fbx").is_ok()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObjMember {
    name: String,
    pin: FilePin,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObjOrigin {
    name: String,
    members: Vec<ObjMember>,
    bundle_sha256: String,
}

fn obj_filename(index: usize) -> String {
    format!("original-obj-{index:02}.bin")
}

impl ObjOrigin {
    fn capture<'a>(snapshot: &'a crate::production::ObjSourceSnapshot) -> R<(Self, Vec<&'a [u8]>)> {
        let mut raw: Vec<_> = snapshot.originals().collect();
        raw.sort_by(|a,b| a.0.original.cmp(&b.0.original));
        let mut result = Self { name: snapshot.name().into(), members: raw.iter().map(|(meta, _)| ObjMember {
            name: meta.original.clone(), pin: FilePin { bytes: meta.bytes, sha256: meta.sha256.clone() },
        }).collect(), bundle_sha256: String::new() };
        result.bundle_sha256 = result.digest().ok_or("Cannot pin the OBJ package.")?;
        if !result.valid() { return Err("Invalid OBJ package provenance.".into()); }
        Ok((result, raw.into_iter().map(|(_, bytes)| bytes).collect()))
    }

    fn digest(&self) -> Option<String> {
        serde_json::to_vec(&(&self.name, &self.members))
            .ok().map(|bytes| format!("{:x}", Sha256::digest(bytes)))
    }

    fn valid(&self) -> bool {
        let files: Vec<_> = self.members.iter().map(|m| {
            let extension = m.name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default();
            crate::production::Artifact {
                extension: if extension == "jpeg" { "jpg".into() } else { extension },
                original: m.name.clone(), bytes: m.pin.bytes, sha256: m.pin.sha256.clone(), triangles: None,
            }
        }).collect();
        self.members.len() <= 32
            && self.members.windows(2).all(|pair| pair[0].name < pair[1].name)
            && files.iter().any(|f| f.extension == "obj" && f.original == self.name)
            && files.iter().map(|f| f.original.to_ascii_lowercase()).collect::<HashSet<_>>().len() == files.len()
            && crate::production::valid_obj_originals(&files)
            && self.digest().as_deref() == Some(self.bundle_sha256.as_str())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ZipOrigin {
    name: String,
    pin: FilePin,
    entry: String,
    member: FilePin,
}

impl ZipOrigin {
    fn valid(&self) -> bool {
        self.pin.valid(crate::production::ASSET_ZIP_BYTES)
            && self.member.valid(glb::MAX_FILE)
            && crate::production::inbox_model_path(&format!("production-model-inbox/{}", self.name), "zip").is_ok()
            && self.entry.len() <= 240
            && !self.entry.chars().any(|c| c.is_control() || c == '\\' || c == ':')
            && self.entry.split('/').all(|x| !x.is_empty() && x != "." && x != "..")
            && crate::production::asset_zip_model_format(&self.entry).is_some()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SourceRecord {
    id: Uuid,
    job_id: String,
    item_id: Uuid,
    original_name: String,
    original: FilePin,
    #[serde(default,skip_serializing_if="Option::is_none")]
    fbx: Option<FbxOrigin>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    obj: Option<ObjOrigin>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    zip: Option<ZipOrigin>,
    lineage_sha256: String,
    binding: Group,
}

impl SourceRecord {
    fn folder(&self) -> PathBuf {
        folder(MATERIAL_SOURCES_STORE, &self.job_id, self.item_id, self.id)
    }
    fn original(&self) -> PathBuf {
        self.folder().join(SOURCE)
    }
    fn key(&self) -> (&str, Uuid, &str, &str, Option<&str>) {
        (
            &self.job_id,
            self.item_id,
            &self.lineage_sha256,
            &self.original.sha256,
            self.fbx.as_ref().map(|f|f.pin.sha256.as_str()).or_else(|| self.obj.as_ref().map(|o| o.bundle_sha256.as_str())).or_else(|| self.zip.as_ref().map(|z| z.pin.sha256.as_str())),
        )
    }
    fn check_dir(&self,root:&Path,dir:&Path)->R<()> {
        let obj_names: Vec<_> = self.obj.iter().flat_map(|o| (0..o.members.len()).map(obj_filename)).collect();
        let mut members = vec![SOURCE];
        if self.fbx.is_some() { members.push(FBX_SOURCE); }
        if self.zip.is_some() { members.push(ZIP_SOURCE); }
        members.extend(obj_names.iter().map(String::as_str));
        exact_files(root,dir,&members)?;
        self.original.read(root,&dir.join(SOURCE),std::io::sink())?;
        if let Some(fbx)=&self.fbx {
            fbx.pin.read(root,&dir.join(FBX_SOURCE),std::io::sink())?;
        }
        if let Some(zip) = &self.zip { zip.pin.read(root, &dir.join(ZIP_SOURCE), std::io::sink())?; }
        if let Some(obj) = &self.obj {
            for (member, name) in obj.members.iter().zip(obj_names) {
                member.pin.read(root, &dir.join(name), std::io::sink())?;
            }
        }
        Ok(())
    }
    fn check(&self, root: &Path) -> R<()> {
        self.check_dir(root,&self.folder())
    }
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct SharedMaterialSources(Vec<SourceRecord>);

impl SharedMaterialSources {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::asset_studio_jobs) fn valid(&self, book: &Book) -> bool {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        let mut candidates = HashSet::new();
        self.0.len() <= MAX_ROWS
            && self.0.iter().all(|s| {
                !s.id.is_nil()
                    && !s.item_id.is_nil()
                    && ids.insert(s.id)
                    && keys.insert(s.key())
                    && s.original.valid(glb::MAX_FILE)
                    && s.fbx.as_ref().is_none_or(FbxOrigin::valid)
                    && s.obj.as_ref().is_none_or(ObjOrigin::valid)
                    && s.zip.as_ref().is_none_or(ZipOrigin::valid)
                    && [s.fbx.is_some(), s.obj.is_some(), s.zip.is_some()].into_iter().filter(|v| *v).count() <= 1
                    && s.binding.item() == s.item_id
                    && crate::production::inbox_glb_path(&format!(
                        "production-model-inbox/{}",
                        s.original_name
                    ))
                    .is_ok()
                    && s.binding
                        .fingerprint()
                        .is_ok_and(|sha| sha == s.lineage_sha256)
                    && book
                        .owned_drafts()
                        .find(|d| d.id == s.job_id)
                        .is_some_and(|d| s.binding.historical_binding(book, d))
            })
            && book.owned_drafts().all(|d| {
                d.shared_material_returns.0.len() <= MAX_ROWS
                    && d.shared_material_returns.valid_review_state()
                    && d.shared_material_returns.0.iter().all(|c| {
                        !c.id.is_nil()
                            && candidates.insert(c.id)
                            && !ids.contains(&c.id)
                            && c.receipt.valid(MAX_RECEIPT)
                            && c.preview.valid(glb::MAX_FILE)
                            && c.summary.valid()
                            && self
                                .0
                                .iter()
                                .find(|s| s.id == c.source_id && s.job_id == d.id)
                                .is_some_and(|s| c.matches_source(s))
                    })
            })
    }

    pub(in crate::asset_studio_jobs) fn backup_files(
        &self,
        root: &Path,
        book: &Book,
    ) -> R<Vec<(PathBuf, String)>> {
        let mut out = Vec::new();
        for source in &self.0 {
            source.check(root)?;
            out.push((source.original(), source.original.sha256.clone()));
            if let Some(fbx)=&source.fbx {
                out.push((source.folder().join(FBX_SOURCE),fbx.pin.sha256.clone()));
            }
            if let Some(zip) = &source.zip {
                out.push((source.folder().join(ZIP_SOURCE), zip.pin.sha256.clone()));
            }
            if let Some(obj) = &source.obj {
                for (i, member) in obj.members.iter().enumerate() {
                    out.push((source.folder().join(obj_filename(i)), member.pin.sha256.clone()));
                }
            }
        }
        for draft in book.owned_drafts() {
            for row in &draft.shared_material_returns.0 {
                let source = self
                    .0
                    .iter()
                    .find(|s| s.id == row.source_id && s.job_id == draft.id)
                    .ok_or("The material candidate's registered source is missing.")?;
                let path = row.folder(&draft.id);
                row.read(root, &path, draft, source)?;
                out.push((path.join(RECEIPT), row.receipt.sha256.clone()));
                out.push((path.join(PREVIEW), row.preview.sha256.clone()));
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct SharedMaterialReturns(Vec<MaterialReturn>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextureCorrection {
    parent_candidate_id: Uuid,
    parent_source_sha256: String,
    operation_id: Uuid,
    manifest_sha256: String,
    working_sha256: String,
    channel: crate::workbench::MapRole,
    original_map_sha256: String,
    edited_map_sha256: String,
    changed_decoded_rgb_pixels: usize,
}

impl TextureCorrection {
    fn valid(&self) -> bool {
        !self.parent_candidate_id.is_nil() && !self.operation_id.is_nil()
            && (1..=16_777_216).contains(&self.changed_decoded_rgb_pixels)
            && self.original_map_sha256 != self.edited_map_sha256
            && [&self.parent_source_sha256,&self.manifest_sha256,&self.working_sha256,
                &self.original_map_sha256,&self.edited_map_sha256].iter().all(|hash| valid_digest(hash))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MaterialReturn {
    id: Uuid,
    role: MaterialRole,
    item_id: Uuid,
    source_id: Uuid,
    source_sha256: String,
    baseline_candidate_id: Uuid,
    baseline_sha256: String,
    lineage_sha256: String,
    status: ReturnStatus,
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
    receipt: FilePin,
    preview: FilePin,
    summary: MaterialSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    correction: Option<TextureCorrection>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    schema_version: u8,
    job_id: String,
    workflow_id: String,
    role: MaterialRole,
    candidate_id: Uuid,
    source_id: Uuid,
    binding: Group,
    original: FilePin,
    preview: FilePin,
    proof: MaterialAudit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    correction: Option<TextureCorrection>,
}

impl SharedMaterialReturns {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn summary(&self) -> Value {
        json!(self.0)
    }

    fn valid_review_state(&self) -> bool {
        let (mut current_lineages, mut active, mut accepted) =
            (HashSet::new(), HashSet::new(), HashSet::new());
        let mut correction_pending = HashSet::new();
        self.0.iter().enumerate().all(|(i,r)| {
            if let Some(proof) = &r.correction {
                let parent = self.0[..i].iter().find(|p| p.id == proof.parent_candidate_id);
                if !proof.valid() || r.source_sha256 == proof.parent_source_sha256 || !parent.is_some_and(|p|
                    p.item_id==r.item_id && p.status==ReturnStatus::Accepted && p.lineage_sha256==r.lineage_sha256
                    && p.source_sha256==proof.parent_source_sha256
                    && p.baseline_candidate_id==r.baseline_candidate_id && p.baseline_sha256==r.baseline_sha256
                    )
                {
                    return false;
                }
            }
            let human = r.review.as_ref().is_some_and(|d| d.reviewed_at_unix_ms > 0);
            match r.status {
                ReturnStatus::Pending => {
                    !r.active
                        && r.review.is_none()
                        && if r.correction.is_some() {
                            correction_pending.insert((r.item_id,&r.lineage_sha256))
                        } else {
                            current_lineages.insert((r.item_id, &r.lineage_sha256))
                        }
                }
                ReturnStatus::Rejected => !r.active && human,
                ReturnStatus::Accepted => {
                    accepted.insert(r.item_id);
                    human
                        && (!r.active
                            || (active.insert(r.item_id)
                                && current_lineages.insert((r.item_id, &r.lineage_sha256))))
                }
            }
        }) && accepted == active
    }
}

impl MaterialReturn {
    fn reviewable_or_current(&self) -> bool {
        self.status == ReturnStatus::Pending
            || (self.active && self.status == ReturnStatus::Accepted)
    }
    fn folder(&self, job: &str) -> PathBuf {
        folder(MATERIAL_RETURNS_STORE, job, self.item_id, self.id)
    }
    fn matches_source(&self, source: &SourceRecord) -> bool {
        let (baseline, _, sha) = source.binding.baseline();
        self.item_id == source.item_id
            && self.source_id == source.id
            && self.lineage_sha256 == source.lineage_sha256
            && self.source_sha256 == source.original.sha256
            && self.baseline_candidate_id == baseline
            && self.baseline_sha256 == sha
    }
    fn read(&self, root: &Path, path: &Path, draft: &Draft, source: &SourceRecord) -> R<()> {
        exact_files(root, path, &[RECEIPT, PREVIEW])?;
        self.verify_receipt(root,path,draft,source)?;
        self.preview.read(root,&path.join(PREVIEW),std::io::sink())
    }

    fn verify_receipt(&self,root:&Path,path:&Path,draft:&Draft,source:&SourceRecord)->R<()>{
        let mut raw = Vec::new();
        self.receipt.read(root, &path.join(RECEIPT), &mut raw)?;
        let receipt: Receipt =
            serde_json::from_slice(&raw).map_err(|_| "Malformed material return receipt.")?;
        if receipt.schema_version != 1
            || receipt.candidate_id != self.id
            || receipt.source_id != self.source_id
            || receipt.role != self.role
            || receipt.job_id != draft.id
            || receipt.workflow_id != draft.workflow_id
            || receipt.binding != source.binding
            || receipt.original != source.original
            || receipt.preview != self.preview
            || !self.matches_source(source)
            || receipt.correction != self.correction
            || receipt.proof.summary() != self.summary
            || !receipt.proof.valid(
                &self.source_sha256,
                &self.baseline_sha256,
                &self.preview.sha256,
            )
        {
            return Err("The saved material receipt does not match its exact input, preview and compatibility proof.".into());
        }
        Ok(())
    }
}

fn exact_files(root: &Path, path: &Path, names: &[&str]) -> R<()> {
    let absolute = root.join(path);
    if projects::directory(&absolute).ok().as_deref() != Some(absolute.as_path()) {
        return Err(UNSAFE.into());
    }
    let mut found = vec![false; names.len()];
    for next in fs::read_dir(absolute).map_err(|_| UNSAFE)? {
        let entry = next.map_err(|_| UNSAFE)?;
        let index = names
            .iter()
            .position(|name| entry.file_name() == *name)
            .ok_or(UNSAFE)?;
        if found[index] || !entry.file_type().map_err(|_| UNSAFE)?.is_file() {
            return Err(UNSAFE.into());
        }
        found[index] = true;
    }
    if found.contains(&false) {
        return Err("A saved material folder is incomplete.".into());
    }
    Ok(())
}

/// Reuse one checked publication path for the single registered original
/// and the paired receipt/preview. Newly owned scratch or failed files are
/// never an indexed candidate and cannot replace an earlier package.
fn publish<T>(
    root: &Path,
    relative: &Path,
    files: &[(&str, &[u8])],
    recheck: impl FnOnce(&Path) -> R<()>,
    save: impl FnOnce() -> R<T>,
) -> R<T> {
    if projects::checked(root, relative)
        .map_err(|_| UNSAFE)?
        .is_some()
    {
        return Err("The exact material folder already exists.".into());
    }
    let parent = relative.parent().ok_or(UNSAFE)?;
    let mut made = Vec::new();
    let publish = || -> R<T> {
        let mut path = PathBuf::new();
        for component in parent.components() {
            path.push(component);
            match projects::checked(root, &path).map_err(|_| UNSAFE)? {
                Some(meta) if meta.is_dir() => (),
                None => {
                    ensure_dir(root, &path).map_err(|_| UNSAFE)?;
                    made.push(path.clone());
                }
                Some(_) => return Err(UNSAFE.into()),
            }
        }
        let home = root.join(parent);
        let is_exact = || projects::directory(&home).ok().as_deref() == Some(home.as_path());
        if !is_exact() {
            return Err(UNSAFE.into());
        }
        let stage = tempfile::Builder::new()
            .prefix(".material-stage-")
            .tempdir_in(&home)
            .map_err(|_| "Cannot allocate checked material staging storage.")?;
        for (name, bytes) in files {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(stage.path().join(name))
                .and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all()))
                .map_err(|_| "Cannot write checked material data.")?;
        }
        projects::sync_dir(stage.path());
        recheck(stage.path().strip_prefix(root).map_err(|_| UNSAFE)?)?;
        if !is_exact() {
            return Err(UNSAFE.into());
        }
        let target = root.join(relative);
        crate::production::publish_reference_folder(stage.path(), &target)
            .map_err(|_| "Cannot publish the exact checked material files.")?;
        projects::sync_dir(&home);
        let result = save();
        if result.is_err() {
            for (name, _) in files {
                let _ = fs::remove_file(target.join(name));
            }
            let _ = fs::remove_dir(&target);
            projects::sync_dir(&home);
        }
        result
    }();
    if publish.is_err() {
        for path in made.into_iter().rev() {
            if fs::remove_dir(root.join(&path)).is_ok() {
                projects::sync_dir(&root.join(path.parent().unwrap_or(Path::new(""))));
            }
        }
    }
    publish
}

pub(crate) fn register_prop_material(
    root: &Path,
    project: &str,
    req: MaterialRegisterRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let item = exact_uuid(&req.item_id)?;
    let is_fbx=Path::new(&req.paths[0]).extension().and_then(|x|x.to_str())
        .is_some_and(|x|x.eq_ignore_ascii_case("fbx"));
    let fbx_member=if is_fbx{Some(crate::production::inbox_model_path(&req.paths[0],"fbx")?)}else{None};
    let is_zip = Path::new(&req.paths[0]).extension().and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("zip"));
    let zip_member = if is_zip { Some(crate::production::inbox_model_path(&req.paths[0], "zip")?) } else { None };
    let is_obj = Path::new(&req.paths[0]).extension().and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("obj"));
    let obj_member = if is_obj { Some(crate::production::inbox_model_path(&req.paths[0], "obj")?) } else { None };
    if !is_obj && req.expected_sidecars.is_some() { return Err("Expected sidecars are only valid for loose OBJ registration.".into()); }
    let glb_inbox=if is_fbx || is_zip || is_obj {None}else{Some(InboxGlb::new(&req.paths[0],&req.expected_sha256)?)};
    let target = Target {
        job: &req.id,
        revision: req.expected_revision,
        item,
    };
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, target.job, target.revision)?;
    let (binding, _) = material_inputs(root, project, &snapshot, draft, item)?;

    let Registered {row,created}=if let Some(member)=fbx_member {
        if !valid_digest(&req.expected_sha256){return Err("Supply the exact original FBX SHA-256.".into());}
        let stamp=projects::open_regular_member(root,member)?.metadata().map_err(|_|UNSAFE)?;
        let capture=crate::production::FbxSourceSnapshot::from_inbox(
            root,member,crate::production::STATIC_FBX_BYTES,&req.expected_sha256)?;
        let mut temporary=tempfile::tempfile().map_err(|_|"Cannot stage the exact original FBX.")?;
        capture.write_original(&mut temporary)?;
        std::io::Seek::rewind(&mut temporary).map_err(|_|UNSAFE)?;
        let mut original=Vec::new();
        std::io::Read::read_to_end(&mut temporary,&mut original).map_err(|_|UNSAFE)?;
        let origin=FbxOrigin{name:capture.original.original.clone(),pin:FilePin::from_bytes(&original)};
        if !origin.valid() || origin.pin.sha256!=req.expected_sha256 || origin.pin.bytes!=stamp.len(){
            return Err("The exact original FBX changed during capture.".into());
        }
        // An exact source replay must not run Blender or create a new candidate.
        let lineage=binding.fingerprint()?;
        if let Some(old)=snapshot.shared_material_sources.0.iter().find(|s|
            s.job_id==req.id && s.item_id==item && s.lineage_sha256==lineage && s.fbx.as_ref()==Some(&origin)){
            let (_lease,latest,row)=lock_geometry(root,project,target.job,target.revision)?;
            if latest!=snapshot || material_inputs(root,project,&latest,&row,item)?.0!=binding {
                return Err(CHANGED.into());
            }
            old.check(root)?;
            capture.check_source()?;
            let now=projects::open_regular_member(root,member)?.metadata().map_err(|_|UNSAFE)?;
            if !crate::viewer_inspect::same_object(&stamp,&now){return Err(CHANGED.into());}
            return material_registration_result(project,item,req.expected_revision,req.stage,old,false);
        } else {
            let scene=capture.scene()?;
            if scene.triangles==0 || scene.bytes.is_empty() || scene.bytes.len() as u64>glb::MAX_FILE{
                return Err("The converted material GLB is empty or exceeds its limit.".into());
            }
            let pin=FilePin::from_bytes(&scene.bytes);
            register_snapshot(root,project,target,&snapshot,binding,InputGlb{
                name:"converted-material.glb".into(),sha256:pin.sha256,stamp,bytes:scene.bytes,fbx:Some((origin,original)),obj:None,zip:None,
            },|expected|{
                capture.check_source()?;
                let now=projects::open_regular_member(root,member)?.metadata().map_err(|_|UNSAFE)?;
                Ok(crate::viewer_inspect::same_object(expected,&now))
            },||Ok(()))?
        }
    } else if let Some(member) = obj_member {
        let name = member.file_name().and_then(|x| x.to_str()).ok_or("Missing exact OBJ name.")?;
        let sidecars = req.expected_sidecars.as_ref().ok_or("OBJ needs exact expectedSidecars, including an empty list when none.")?;
        if sidecars.len() > 31 { return Err("Use at most 31 exact OBJ sidecar members.".into()); }
        let mut manifest = std::collections::BTreeMap::from([(name.to_owned(), req.expected_sha256.clone())]);
        for sidecar in sidecars {
            if manifest.insert(sidecar.relative_path.clone(), sidecar.expected_sha256.clone()).is_some() {
                return Err("An OBJ source or sidecar was declared twice.".into());
            }
        }
        let open = || projects::open_regular_member(root, member);
        let stamp = open()?.metadata().map_err(|_| UNSAFE)?;
        let capture = crate::production::ObjSourceSnapshot::from_inbox(root, member, 192 * 1024 * 1024, manifest)?;
        let (origin, files) = ObjOrigin::capture(&capture)?;
        let lineage = binding.fingerprint()?;
        if let Some(old) = snapshot.shared_material_sources.0.iter().find(|s|
            s.job_id == req.id && s.item_id == item && s.lineage_sha256 == lineage && s.obj.as_ref() == Some(&origin)) {
            let (_lease, latest, row) = lock_geometry(root, project, target.job, target.revision)?;
            if latest != snapshot || material_inputs(root, project, &latest, &row, item)?.0 != binding { return Err(CHANGED.into()); }
            old.check(root)?;
            capture.check_input_members()?;
            if !crate::viewer_inspect::same_object(&stamp, &open()?.metadata().map_err(|_| UNSAFE)?) { return Err(CHANGED.into()); }
            return material_registration_result(project, item, req.expected_revision, req.stage, old, false);
        }
        let scene = capture.scene()?;
        if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > glb::MAX_FILE {
            return Err("The derived OBJ GLB is empty or exceeds its limit.".into());
        }
        let pin = FilePin::from_bytes(&scene.bytes);
        register_snapshot(root,project,target,&snapshot,binding,InputGlb{
            name:"converted-material.glb".into(), sha256:pin.sha256, stamp, bytes:scene.bytes,
            fbx:None, obj:Some((origin,files.into_iter().map(|bytes| bytes.to_vec()).collect())), zip:None,
        }, |expected| {
            capture.check_input_members()?;
            Ok(crate::viewer_inspect::same_object(expected,&open()?.metadata().map_err(|_| UNSAFE)?))
        }, ||Ok(()))?
    } else if let Some(member) = zip_member {
        if !valid_digest(&req.expected_sha256) { return Err("Supply the exact original ZIP SHA-256.".into()); }
        let name = member.file_name().and_then(|x| x.to_str()).ok_or("Missing exact ZIP name.")?;
        let open = || projects::open_regular_member(root, member);
        let stamp = open()?.metadata().map_err(|_| UNSAFE)?;
        let lineage = binding.fingerprint()?;
        // Check the caller's exact archive even when replay can reuse the converted GLB.
        if let Some(old) = snapshot.shared_material_sources.0.iter().find(|s|
            s.job_id == req.id && s.item_id == item && s.lineage_sha256 == lineage &&
            s.zip.as_ref().is_some_and(|z| z.name == name && z.pin.sha256 == req.expected_sha256)) {
            let pinned = &old.zip.as_ref().ok_or(UNSAFE)?.pin;
            let (_lease, latest, row) = lock_geometry(root, project, target.job, target.revision)?;
            if latest != snapshot || material_inputs(root, project, &latest, &row, item)?.0 != binding { return Err(CHANGED.into()); }
            pinned.read(root, member, std::io::sink())?;
            old.check(root)?;
            if !crate::viewer_inspect::same_object(&stamp, &open()?.metadata().map_err(|_| UNSAFE)?) { return Err(CHANGED.into()); }
            return material_registration_result(project, item, req.expected_revision, req.stage, old, false);
        }
        let (capture, scene) = crate::production::AssetZipSnapshot::from_inbox(
            root, member, glb::MAX_FILE + crate::production::ASSET_ZIP_BYTES, &req.expected_sha256)?;
        let origin = ZipOrigin { name: name.into(), pin: FilePin::from_bytes(capture.bytes()),
            entry: capture.entry.clone(), member: FilePin { bytes: capture.member_bytes, sha256: capture.member_sha256.clone() } };
        if !origin.valid() || origin.pin.sha256 != req.expected_sha256 || origin.pin.bytes != stamp.len() {
            return Err("The exact original ZIP changed during capture.".into());
        }
        if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > glb::MAX_FILE {
            return Err("The material GLB inside or converted from the ZIP is empty or exceeds its limit.".into());
        }
        let pin = FilePin::from_bytes(&scene.bytes);
        register_snapshot(root,project,target,&snapshot,binding,InputGlb{
            name:"converted-material.glb".into(), sha256:pin.sha256, stamp, bytes:scene.bytes,
            fbx:None, obj:None, zip:Some((origin,capture.bytes().to_vec())),
        }, |expected| {
            capture.check_inbox_source()?;
            Ok(crate::viewer_inspect::same_object(expected,&open()?.metadata().map_err(|_| UNSAFE)?))
        }, ||Ok(()))?
    } else {
        let inbox = glb_inbox.ok_or("Missing exact GLB inbox source.")?;
        let (stamp,bytes)=inbox.read(root)?;
        register_snapshot(root,project,target,&snapshot,binding,InputGlb{
            name:inbox.name.to_owned(),sha256:req.expected_sha256.clone(),stamp,bytes,fbx:None,obj:None,zip:None,
        },|stamp|inbox.unchanged(root,stamp),||Ok(()))?
    };
    material_registration_result(project,item,req.expected_revision,req.stage,&row,created)
}

fn material_registration_result(project:&str,item:Uuid,revision:u64,stage:MaterialRole,row:&SourceRecord,created:bool)->R<Value>{
    let (baseline_id,_,baseline_sha)=row.binding.baseline();
    let mut result=json!({"projectId":project,"jobId":row.job_id,"itemId":item,"stage":stage,
        "workflowRevision":revision,"status":"registered","created":created,"pending":false,
        "source":{"id":row.id,"parentId":item,"sha256":row.original.sha256,
        "bytes":row.original.bytes,"lineageSha256":row.lineage_sha256,
        "baselineCandidateId":baseline_id,"baselineSha256":baseline_sha}});
    if let Some(fbx)=&row.fbx {
        result["source"]["sourceFormat"]=json!("fbx");
        result["source"]["originalName"]=json!(fbx.name);
        result["source"]["originalSha256"]=json!(fbx.pin.sha256);
        result["source"]["originalBytes"]=json!(fbx.pin.bytes);
    }
    if let Some(obj) = &row.obj {
        let source = obj.members.iter().find(|m| m.name == obj.name).ok_or("Missing original OBJ pin.")?;
        result["source"]["sourceFormat"] = json!("obj");
        result["source"]["originalName"] = json!(obj.name);
        result["source"]["originalSha256"] = json!(source.pin.sha256);
        result["source"]["originalFiles"] = json!(obj.members.len());
        result["source"]["originalManifestSha256"] = json!(obj.bundle_sha256);
    }
    if let Some(zip) = &row.zip {
        result["source"]["sourceFormat"] = json!("zip");
        result["source"]["originalName"] = json!(zip.name);
        result["source"]["originalSha256"] = json!(zip.pin.sha256);
        result["source"]["originalBytes"] = json!(zip.pin.bytes);
        result["source"]["archiveEntry"] = json!(zip.entry);
        result["source"]["archiveEntrySha256"] = json!(zip.member.sha256);
    }
    Ok(result)
}

fn register_snapshot(
    root: &Path,
    project: &str,
    target: Target<'_>,
    snapshot: &Book,
    binding: Group,
    input: InputGlb,
    unchanged: impl Fn(&fs::Metadata) -> R<bool>,
    running: impl Fn() -> R<()>,
) -> R<Registered> {
    running()?;
    let item = target.item;
    let lineage = binding.fingerprint()?;
    let (_lease, mut book, draft) = lock_geometry(root, project, target.job, target.revision)?;
    if &book != snapshot
        || material_inputs(root, project, &book, &draft, item)?.0 != binding
        || !unchanged(&input.stamp)?
    {
        return Err(CHANGED.into());
    }
    let key = (target.job, item, lineage.as_str(), input.sha256.as_str(),input.fbx.as_ref().map(|(f,_)|f.pin.sha256.as_str()).or_else(|| input.obj.as_ref().map(|(o,_)| o.bundle_sha256.as_str())).or_else(|| input.zip.as_ref().map(|(z,_)| z.pin.sha256.as_str())));
    if let Some(old) = book
        .shared_material_sources
        .0
        .iter()
        .find(|s| s.key() == key)
    {
        if old.fbx.as_ref()!=input.fbx.as_ref().map(|(origin,_)|origin)
            || old.obj.as_ref()!=input.obj.as_ref().map(|(origin,_)|origin)
            || old.zip.as_ref()!=input.zip.as_ref().map(|(origin,_)|origin) {
            return Err("Original model identity does not match the saved registration.".into());
        }
        old.check(root)?;
        if Book::load(root)? != book {
            return Err(CHANGED.into());
        }
        running()?;
        return Ok(Registered {
            row: old.clone(),
            created: false,
        });
    }
    if book.shared_material_sources.0.len() >= MAX_ROWS {
        return Err("The shared material source history is full.".into());
    }
    let source = SourceRecord {
        id: Uuid::new_v4(),
        job_id: target.job.to_owned(),
        item_id: item,
        original_name: input.name,
        original: FilePin {
            bytes: input.bytes.len() as u64,
            sha256: input.sha256,
        },
        fbx:input.fbx.as_ref().map(|(origin,_)|origin.clone()),
        obj:input.obj.as_ref().map(|(origin,_)|origin.clone()),
        zip:input.zip.as_ref().map(|(origin,_)|origin.clone()),
        lineage_sha256: lineage,
        binding,
    };
    let rel = source.folder();
    let pre = serde_json::to_vec(&book).map_err(|_| "Cannot pin the source registry.")?;
    book.shared_material_sources.0.push(source.clone());
    if !book.shared_material_sources.valid(&book) {
        return Err("The shared material source does not match the saved lineage.".into());
    }
    book.check_size()?;
    let mut files=vec![(SOURCE,input.bytes.as_slice())];
    if let Some((_,bytes))=&input.fbx {files.push((FBX_SOURCE,bytes.as_slice()));}
    if let Some((_,bytes))=&input.zip {files.push((ZIP_SOURCE,bytes.as_slice()));}
    let obj_names: Vec<_> = input.obj.iter().flat_map(|(_, bytes)| (0..bytes.len()).map(obj_filename)).collect();
    if let Some((_, originals)) = &input.obj {
        files.extend(obj_names.iter().zip(originals).map(|(name, bytes)| (name.as_str(), bytes.as_slice())));
    }
    publish(
        root,
        &rel,
        &files,
        |stage| {
            source.check_dir(root,stage)?;
            let latest = Book::load(root)?;
            if serde_json::to_vec(&latest).map_err(|_| CHANGED)? != pre
                || material_inputs(root, project, &latest, &draft, item)?.0 != source.binding
                || !unchanged(&input.stamp)?
            {
                return Err(CHANGED.into());
            }
            check_project(root, project)?;
            running()
        },
        || {
            running()?;
            book.save(root)?;
            Ok(Registered {
                row: source.clone(),
                created: true,
            })
        },
    )
}

fn scoped<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    item: Uuid,
    artifact: Uuid,
) -> R<(&'a SourceRecord, PathBuf)> {
    let source = book
        .shared_material_sources
        .0
        .iter()
        .find(|s| s.id == artifact && s.job_id == draft.id && s.item_id == item)
        .ok_or("Register a material GLB for this exact job and shared prop first.")?;
    let (actual, baseline) = material_inputs(root, project, book, draft, item)?;
    if actual != source.binding {
        return Err(CHANGED.into());
    }
    source.check(root)?;
    Ok((source, baseline))
}

// Single read-only authority for assembly. The reduced viewer proxy is checked
// as part of its recorded human review, but never used as a scene source.
pub(in crate::asset_studio_jobs) fn assembly_materials(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
    items: &[Uuid],
) -> R<std::collections::BTreeMap<Uuid, R<crate::asset_studio_jobs::assembly::Source>>> {
    use crate::asset_studio_jobs::assembly::Source;
    let mut live = texture_handoff::Live::for_assembly(root, project, book, draft)?;
    Ok(items.iter().map(|&item| {
        let checked = (|| -> R<Source> {
            let (binding, _) = live.material_group(item).map_err(|_|
                "Check the current shared sheet, accepted separated model and original Front in Geometry.")?;
            let lineage = binding.fingerprint()?;
            if draft.shared_geometry_returns.0.iter().any(|g|
                g.item_id == item && g.sheet_artifact_id == binding.sheet()
                && g.status == ReturnStatus::Pending
            ) {
                return Err("Review the pending separated model in Geometry.".into());
            }
            let rows = &draft.shared_material_returns.0;
            if rows.iter().any(|m| m.item_id == item && m.lineage_sha256 == lineage && m.status == ReturnStatus::Pending) {
                return Err("Review the pending textured return in Geometry.".into());
            }
            let row = rows.iter().find(|r| r.item_id == item && r.active
                && r.status == ReturnStatus::Accepted && r.lineage_sha256 == lineage)
                .ok_or("Accept a current textured shared-prop return in Geometry.")?;
            let source = book.shared_material_sources.0.iter().find(|s| s.job_id == draft.id
                && s.item_id == item && s.binding == binding && row.matches_source(s))
                .ok_or("The accepted material is missing its exact registered original.")?;
            source.check(root).and_then(|()| row.read(root, &row.folder(&draft.id), draft, source))
                .map_err(|_| "The accepted material original, preview or review evidence is missing or damaged.")?;
            Ok(Source {
                relative: source.original(),
                candidate: row.id,
                artifact: source.id,
                lineage,
                sha256: source.original.sha256.clone(),
                bytes: source.original.bytes,
                foliage: None,
            })
        })();
        (item, checked)
    }).collect())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct MaterialEditContextRequest {
    pub(crate) project_id: String,
    pub(crate) asset_job_id: String,
    pub(crate) asset_item_id: Uuid,
    pub(crate) expected_revision: u64,
    pub(crate) artifact_id: Uuid,
    pub(crate) expected_candidate_id: Uuid,
    pub(crate) expected_source_hash: String,
}

struct MaterialEditingPins {
    draft: Draft,
    row: MaterialReturn,
    source: SourceRecord,
}

fn resolve_material_edit(root: &Path, project: &str, req: &MaterialEditContextRequest) -> R<MaterialEditingPins> {
    if req.project_id != project || req.asset_item_id.is_nil() || req.artifact_id.is_nil()
        || req.expected_candidate_id.is_nil() || !valid_digest(&req.expected_source_hash)
    {
        return Err("Use this exact project, shared prop and accepted material source.".into());
    }
    let item = req.asset_item_id;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.asset_job_id, req.expected_revision)?;
    let mut sources = assembly_materials(root, project, &book, draft, &[item])?;
    let source = sources.remove(&item).ok_or("The exact accepted shared prop is missing.")??;
    if source.artifact != req.artifact_id || source.candidate != req.expected_candidate_id
        || source.sha256 != req.expected_source_hash
    {
        return Err("The requested source is not the exact active accepted material for this shared prop.".into());
    }
    let row = draft.shared_material_returns.0.iter().find(|r| r.id == source.candidate
        && r.item_id == item && r.active && r.status == ReturnStatus::Accepted && r.lineage_sha256 == source.lineage)
        .ok_or(CHANGED)?;
    let original = book.shared_material_sources.0.iter().find(|s| row.matches_source(s)
        && s.job_id == draft.id && s.original() == source.relative
        && s.original.bytes == source.bytes).ok_or(CHANGED)?;
    request::check_expected_read(root, project, draft)?;
    Ok(MaterialEditingPins {draft:draft.clone(), row:row.clone(), source:original.clone()})
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct MaterialPreviewRetryRequest {
    source: MaterialEditContextRequest,
    expected_preview_sha256: String,
}

fn current_preview_pins<'a>(
    root:&Path,project:&str,book:&'a Book,draft:&Draft,req:&MaterialPreviewRetryRequest,
)->R<(MaterialReturn,&'a SourceRecord,PathBuf)>{
    let ctx=&req.source;
    let item=ctx.asset_item_id;
    let (source,fbx)=scoped(root,project,book,draft,item,ctx.artifact_id)?;
    let row=draft.shared_material_returns.0.iter().find(|row|row.id==ctx.expected_candidate_id
        && row.item_id==item && row.active && row.status==ReturnStatus::Accepted
        && row.matches_source(source)).ok_or("Select the exact active accepted shared-prop material.")?;
    if req.expected_preview_sha256!=row.preview.sha256 || ctx.expected_source_hash!=row.source_sha256
        || draft.shared_material_returns.0.iter().any(|m|m.item_id==item && m.lineage_sha256==row.lineage_sha256
            && m.status==ReturnStatus::Pending)
        || draft.shared_geometry_returns.0.iter().any(|g|g.item_id==item
            && g.sheet_artifact_id==source.binding.sheet() && g.status==ReturnStatus::Pending)
    {
        return Err("The current material or preview hash changed. Review the active Geometry first.".into());
    }
    Ok((row.clone(),source,fbx))
}

/// Reproduce only a missing registered proxy. This is not a new candidate
/// and never modifies the accepted model, approval, or workflow snapshot.
pub(crate) fn retry_material_preview_mcp(root:&Path,project:&str,req:MaterialPreviewRetryRequest)->R<Value>{
    inspect_or_retry_material_preview(root, project, req, true)
}

impl MaterialPreviewRetryRequest {
    pub(crate) fn status_mcp(self, root: &Path, project: &str) -> R<Value> {
        inspect_or_retry_material_preview(root, project, self, false)
    }
}

fn inspect_or_retry_material_preview(
    root: &Path, project: &str, req: MaterialPreviewRetryRequest, restore_missing: bool,
) -> R<Value> {
    use std::io::Write;
    let ctx=&req.source;
    if ctx.project_id!=project || !valid_digest(&ctx.expected_source_hash)
        || !valid_digest(&req.expected_preview_sha256) || ctx.asset_item_id.is_nil()
        || ctx.expected_candidate_id.is_nil() || ctx.artifact_id.is_nil(){
        return Err("Use exact project, accepted shared prop, original GLB and saved preview hashes.".into());
    }
    check_project(root,project)?;
    let book=Book::load(root)?;
    let draft=geometry(&book,project,&ctx.asset_job_id,ctx.expected_revision)?;
    let ((row,source,fbx,present),reads)=projects::capture_project_reads(root,||{
        let (row,source,fbx)=current_preview_pins(root,project,&book,draft,&req)?;
        let folder=row.folder(&draft.id);
        let present=projects::checked(root,&folder.join(PREVIEW))?.is_some();
        if present {row.read(root,&folder,draft,source)?;}
        else {
            exact_files(root,&folder,&[RECEIPT])?;
            row.verify_receipt(root,&folder,draft,source)?;
            projects::open_regular_member(root,&fbx)?;
        }
        Ok((row,source,fbx,present))
    })?;
    let folder=row.folder(&draft.id);
    let response=|restored,blender| json!({
        "projectId":project,"assetJobId":draft.id,"assetItemId":row.item_id,
        "workflowRevision":ctx.expected_revision,"candidateId":row.id,"artifactId":source.id,
        "sourceHash":source.original.sha256,"previewSha256":row.preview.sha256,
        "previewBytes":row.preview.bytes,"restored":restored,"blenderRan":blender,
        "status":if restored {"restoredExactSavedPreview"}else{"verifiedSavedPreview"},
        "approvalChanged":false,"stageAdvanced":false,"candidateCreated":false,
    });
    if present || !restore_missing {
        reads.recheck(root)?;
        request::check_expected_read(root,project,draft)?;
        let mut output = response(false,false);
        if !present {
            output["status"] = json!("missingSavedPreview");
        }
        return Ok(output);
    }
    let (_,baseline_size,baseline_sha)=source.binding.baseline();
    let verified=verify_material_return(source.original.open(root,&source.original())?,
        source.original.bytes,&source.original.sha256,
        MaterialBaseline{file:projects::open_regular_member(root,&fbx)?,size:baseline_size,sha256:baseline_sha})
        .map_err(|_|"Blender could not reproduce the exact saved material preview. No file was replaced.")?;
    if FilePin::from_bytes(&verified.preview)!=row.preview
        || verified.audit.summary()!=row.summary
        || !verified.audit.valid(&row.source_sha256,&row.baseline_sha256,&row.preview.sha256)
    {
        return Err("The rebuilt material preview differs from the saved receipt. Nothing was replaced.".into());
    }
    let (_lease,latest,selected)=lock_geometry(root,project,&draft.id,ctx.expected_revision)?;
    if latest!=book || &selected!=draft {return Err(CHANGED.into());}
    reads.recheck(root)?;
    let mut temp=tempfile::Builder::new().prefix(".material-preview-")
        .tempfile_in(root.join(&folder)).map_err(|_|UNSAFE)?;
    temp.write_all(&verified.preview).and_then(|_|temp.as_file().sync_all()).map_err(|_|UNSAFE)?;
    let staged=temp.path().strip_prefix(root).map_err(|_|UNSAFE)?.to_path_buf();
    let staged_name=staged.file_name().and_then(|s|s.to_str()).ok_or(UNSAFE)?;
    let ((),commit_reads)=projects::capture_project_reads(root,||{
        let (fresh,saved,_)=current_preview_pins(root,project,&latest,&selected,&req)?;
        if fresh!=row || saved!=source {return Err(CHANGED.into());}
        exact_files(root,&folder,&[RECEIPT,staged_name])?;
        fresh.verify_receipt(root,&folder,&selected,saved)?;
        row.preview.read(root,&staged,std::io::sink())
    })?;
    request::check_expected_read(root,project,draft)?;
    commit_reads.recheck(root)?;
    let output=root.join(folder.join(PREVIEW));
    #[cfg(target_os="linux")]
    {
        let stamp=projects::checked(root,&folder)?.filter(|m|m.is_dir()).ok_or(UNSAFE)?;
        commit_reads.recheck(root)?;
        crate::production::publish_reference_folder_checked(temp.path(),&output,&stamp)
            .map_err(|_|"The saved material preview destination changed. Nothing was overwritten.")?;
    }
    #[cfg(not(target_os="linux"))]
    {
        temp.persist_noclobber(&output).map_err(|_|"The saved material preview destination changed. Nothing was overwritten.")?;
    }
    projects::sync_dir(&root.join(&folder));
    row.read(root,&folder,draft,source)?;
    Ok(response(true,true))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MaterialTarget {
    index: usize,
    name: String,
    objects: Vec<String>,
}

fn edit_targets(root: &Path, original: &SourceRecord) -> R<Vec<MaterialTarget>> {
    use std::{collections::{BTreeMap, BTreeSet}, io::Read};
    let mut source = projects::open_regular_member(root, &original.original())?;
    let mut header = [0; 20];
    source.read_exact(&mut header).map_err(|_| "Material GLB header changed.")?;
    let length = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    if &header[..8] != b"glTF\x02\0\0\0" || &header[16..20] != b"JSON" || length == 0
        || length > 2 * 1024 * 1024 || 20 + length as u64 > original.original.bytes
    {
        return Err("The material Workbench requires a bounded core GLB manifest.".into());
    }
    let mut bytes = vec![0; length];
    source.read_exact(&mut bytes).map_err(|_| "Material GLB manifest changed.")?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid material GLB manifest.")?;
    let nodes = value["nodes"].as_array().ok_or("Material GLB has no object list.")?;
    let meshes = value["meshes"].as_array().ok_or("Material GLB has no mesh list.")?;
    let materials = value["materials"].as_array().ok_or("Material GLB has no material list.")?;
    if nodes.len() > 2048 || materials.len() > 128 { return Err("Material Workbench target inventory exceeds its limits.".into()); }
    let exact_name = |s:&str| !s.is_empty() && s.len()<=255 && s.trim()==s && !s.chars().any(char::is_control);
    let mut all_names = BTreeMap::<&str,usize>::new();
    for n in nodes.iter().filter_map(|n| n["name"].as_str()) { *all_names.entry(n).or_default()+=1; }
    let mut names = BTreeMap::<&str,usize>::new();
    for n in materials.iter().filter_map(|n| n["name"].as_str()) { *names.entry(n).or_default()+=1; }
    let mut out = vec![];
    for (index, material) in materials.iter().enumerate() {
        let Some(name) = material["name"].as_str().filter(|n| exact_name(n) && names.get(n)==Some(&1)) else {continue;};
        let mut objects = BTreeSet::new();
        let mut valid = true;
        for n in nodes {
            let Some(mesh) = n["mesh"].as_u64().and_then(|i|meshes.get(i as usize)) else {continue;};
            if !mesh["primitives"].as_array().is_some_and(|primitives|primitives.iter().any(|p|p["material"].as_u64()==Some(index as u64))) {
                continue;
            }
            if let Some(object) = n["name"].as_str().filter(|n|exact_name(n) && all_names.get(n)==Some(&1)) {
                objects.insert(object.to_owned());
            } else {
                valid=false;
                break;
            }
        }
        if valid && !objects.is_empty() && objects.len()<=128 {
            out.push(MaterialTarget {index,name:name.into(),objects:objects.into_iter().collect()});
        }
    }
    Ok(out)
}

fn material_context_value(project: &str, pins: &MaterialEditingPins, rev: u64) -> Value {
    let MaterialEditingPins {draft,row,source}=pins;
    json!({
        "projectId":project,"assetJobId":draft.id,"assetItemId":row.item_id,"workflowRevision":rev,
        "role":"material","source":{"kind":"original-glb","artifactId":source.id,"sha256":source.original.sha256,
            "bytes":source.original.bytes,"acceptedCandidateId":row.id,"lineageSha256":source.lineage_sha256},
        "geometryBaseline":{"candidateId":row.baseline_candidate_id,"sha256":row.baseline_sha256},
        "receiptSha256":row.receipt.sha256,"previewSha256":row.preview.sha256,
        "summary":row.summary,"status":"verified-active-material","startsBlender":false,"mutatesProject":false
    })
}

/// Resolve the approved original and its exact project evidence. The reduced
/// viewer proxy is checked, never substituted as the editable input.
pub(crate) fn material_edit_context_mcp(root: &Path, project: &str, req: MaterialEditContextRequest) -> R<Value> {
    let (result, proof) = projects::capture_project_reads(root, || {
        let pins = resolve_material_edit(root, project, &req)?;
        let mut value=material_context_value(project,&pins,req.expected_revision);
        match edit_targets(root,&pins.source) {
            Ok(targets) if !targets.is_empty() => {
                value["editTargets"]=json!(targets);
                value["managedBegin"]=json!({"tool":"model_workbench_asset_material_begin",
                    "arguments":{"source":{"projectId":project,"assetJobId":req.asset_job_id,"assetItemId":req.asset_item_id,
                    "expectedRevision":req.expected_revision,"artifactId":req.artifact_id,"expectedCandidateId":req.expected_candidate_id,
                    "expectedSourceHash":req.expected_source_hash}},"additionalRequired":["target","note"]});
            }
            Ok(_) => value["blockedReason"]=json!("No supported uniquely named material slots on named meshes."),
            Err(message) => value["blockedReason"]=json!(message),
        }
        Ok(value)
    })?;
    proof.recheck(root)?;
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct MaterialEditBeginRequest {
    source: MaterialEditContextRequest,
    target: MaterialTarget,
    note: String,
}

fn editing_binding(pins:&MaterialEditingPins) -> Value {
    json!({
        "sourceSha256":pins.source.original.sha256,"geometryBaselineSha256":pins.row.baseline_sha256,
        "materialCandidateId":pins.row.id,"materialArtifactId":pins.source.id,
        "materialReceiptSha256":pins.row.receipt.sha256,"lineageSha256":pins.source.lineage_sha256,
    })
}

pub(crate) fn begin_material_edit_mcp(root: &Path, project: &str, req: MaterialEditBeginRequest) -> R<Value> {
    let note=crate::production::module_work_note(&req.note)?;
    let ((pins,input), reads)=projects::capture_project_reads(root,||{
        let pins=resolve_material_edit(root,project,&req.source)?;
        if !edit_targets(root,&pins.source)?.contains(&req.target) {
            return Err("Choose one exact current material and its bound named meshes.".into());
        }
        let mut input=Vec::new();
        pins.source.original.read(root,&pins.source.original(),&mut input)?;
        Ok((pins,input))
    })?;
    reads.recheck(root)?;
    let baseline=crate::production::verify_managed_material_baseline(&input,&pins.source.original.sha256,true)?;
    if !baseline.proof["objectNames"].as_array().is_some_and(|names|
        req.target.objects.iter().all(|object|names.iter().any(|v|v==object)))
    {
        return Err("The exact material target's object names did not survive Blender reopen.".into());
    }
    let id=Uuid::new_v4();
    let proof=serde_json::to_vec_pretty(&baseline.proof).map_err(|_|"Cannot build baseline proof.")?;
    let pins_json=editing_binding(&pins);
    let manifest=serde_json::to_vec_pretty(&json!({
        "format":"aetherflow-material-working-copy-v1","id":id,"projectId":project,
        "jobId":pins.draft.id,"workflowId":pins.draft.workflow_id,"workflowRevision":req.source.expected_revision,
        "itemId":pins.row.item_id,"target":req.target,"note":note,"binding":pins_json,
        "files":{"source.glb":FilePin::from_bytes(&input),"baseline.blend":FilePin::from_bytes(&baseline.raw),
            "working.blend":FilePin::from_bytes(&baseline.raw),"verification.json":FilePin::from_bytes(&proof)},
    })).map_err(|_|"Cannot build exact material operation manifest.")?;
    let package=folder("asset-material-workbench",&pins.draft.id,pins.row.item_id,id);
    let _writer=request::lock_expected(root,project,&pins.draft)?;
    reads.recheck(root)?;
    let files=[
        ("source.glb",input.as_slice()),("baseline.blend",baseline.raw.as_slice()),
        ("working.blend",baseline.raw.as_slice()),("verification.json",proof.as_slice()),("manifest.json",manifest.as_slice())
    ];
    publish(root,&package,&files,|staging|{
        reads.recheck(root)?;
        for (name,bytes) in files {FilePin::from_bytes(bytes).read(root,&staging.join(name),std::io::sink())?;}
        Ok(())
    },||Ok(()))?;
    let directory=package.to_str().ok_or("Invalid material package path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":project,"assetJobId":pins.draft.id,"assetItemId":pins.row.item_id,
        "workflowRevision":req.source.expected_revision,"status":"editing","role":"material","operationId":id,
        "packageDirectory":directory,"workingRelativePath":format!("{directory}/working.blend"),
        "workingSha256":baseline.output_hash,"manifestSha256":FilePin::from_bytes(&manifest).sha256,
        "editorOpen":{"tool":"model_workbench_asset_material_open_blender","arguments":{"projectId":project,
            "material":{"source":{"projectId":project,"assetJobId":pins.draft.id,"assetItemId":pins.row.item_id,
                "expectedRevision":req.source.expected_revision,"artifactId":pins.source.id,"expectedCandidateId":pins.row.id,
                "expectedSourceHash":pins.source.original.sha256},
                "operationId":id,"manifestSha256":FilePin::from_bytes(&manifest).sha256,"workingSha256":baseline.output_hash}},
            "additionalRequired":["commandId","moduleGeometryTarget"],"requiresNativeClick":true},
        "audit":{"tool":"model_workbench_asset_material_audit","arguments":{"source":{"projectId":project,"assetJobId":pins.draft.id,
            "assetItemId":pins.row.item_id,"expectedRevision":req.source.expected_revision,"artifactId":pins.source.id,
            "expectedCandidateId":pins.row.id,"expectedSourceHash":pins.source.original.sha256},
            "operationId":id,"manifestSha256":FilePin::from_bytes(&manifest).sha256},
            "additionalRequired":["workingSha256","channel"]},
        "submit":{"tool":"model_workbench_asset_material_submit","arguments":{"source":{"projectId":project,"assetJobId":pins.draft.id,
            "assetItemId":pins.row.item_id,"expectedRevision":req.source.expected_revision,"artifactId":pins.source.id,
            "expectedCandidateId":pins.row.id,"expectedSourceHash":pins.source.original.sha256},
            "operationId":id,"manifestSha256":FilePin::from_bytes(&manifest).sha256},
            "additionalRequired":["workingSha256","channel"]},
        "binding":pins_json,"openedEditor":false,"candidateStaged":false,"stageAdvanced":false,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct MaterialEditAuditRequest {
    source: MaterialEditContextRequest,
    operation_id: Uuid,
    manifest_sha256: String,
    working_sha256: String,
    channel: crate::workbench::MapRole,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MaterialOpManifest {
    format: String,
    id: Uuid,
    project_id: String,
    job_id: String,
    workflow_id: String,
    workflow_revision: u64,
    item_id: Uuid,
    target: MaterialTarget,
    note: String,
    binding: Value,
    files: std::collections::BTreeMap<String,FilePin>,
}

fn material_package_members(root:&Path, package:&Path) -> R<()> {
    let mut names=vec!["source.glb","baseline.blend","working.blend","verification.json","manifest.json"];
    if let Some(backup)=projects::checked(root,&package.join("working.blend1"))? {
        if !backup.is_file() || backup.len()>glb::MAX_FILE {
            return Err("The managed Blender backup is not a bounded regular file.".into());
        }
        names.push("working.blend1");
    }
    exact_files(root,package,&names)
}

struct VerifiedTextureEdit {
    pins: MaterialEditingPins,
    reads: projects::DeliveryReads,
    package: PathBuf,
    correction: TextureCorrection,
    bytes: Vec<u8>,
    response: Value,
}

fn read_material_operation(
    root:&Path,project:&str,pins:&MaterialEditingPins,package:&Path,
    operation_id:Uuid,manifest_sha256:&str,expected_revision:u64,
)->R<MaterialOpManifest>{
    material_package_members(root,package)?;
    let mut manifest=Vec::new();
    let manifest_file=projects::open_regular_member(root,&package.join("manifest.json"))?;
    let size=manifest_file.metadata().map_err(|_|"Cannot inspect the managed material manifest.")?.len();
    if size==0 || size>16*1024 {return Err("Managed material operation manifest is over its size limit.".into());}
    let (_,sha)=projects::stream(manifest_file,&mut manifest,size)?;
    if sha!=manifest_sha256 {return Err("The exact managed material operation manifest changed.".into());}
    let manifest:MaterialOpManifest=serde_json::from_slice(&manifest).map_err(|_|"Invalid managed material operation manifest.")?;
    if manifest.format!="aetherflow-material-working-copy-v1" || manifest.id!=operation_id
        || manifest.project_id!=project || manifest.job_id!=pins.draft.id || manifest.workflow_id!=pins.draft.workflow_id
        || manifest.workflow_revision!=expected_revision || manifest.item_id!=pins.row.item_id
        || manifest.binding!=editing_binding(&pins)
        || crate::production::module_work_note(&manifest.note)!=Ok(manifest.note.as_str())
        || manifest.files.len()!=4 || !["source.glb","baseline.blend","working.blend","verification.json"]
            .iter().all(|name|manifest.files.contains_key(*name))
        || manifest.files["source.glb"]!=pins.source.original
        || manifest.files["baseline.blend"]!=manifest.files["working.blend"]
        || !edit_targets(root,&pins.source)?.contains(&manifest.target)
    {
        return Err("The managed working copy does not belong to the exact accepted material.".into());
    }
    Ok(manifest)
}

fn audit_material_edit(root:&Path,project:&str,req:MaterialEditAuditRequest)->R<VerifiedTextureEdit>{
    use crate::production::{audit_packed_texture_files,replace_verified_glb_texture,PackedTextureScope};
    use crate::workbench::managed_maps_for_glb;
    if req.operation_id.is_nil() || !valid_digest(&req.manifest_sha256) || !valid_digest(&req.working_sha256) {
        return Err("Use the exact managed operation, manifest and edited BLEND SHA-256.".into());
    }
    let work=tempfile::Builder::new().prefix("aetherflow-managed-material-audit-").tempdir()
        .map_err(|_|"Cannot prepare private material audit storage.")?;
    let ((pins,manifest,input,scene_sha,package),reads)=projects::capture_project_reads(root,||{
        let pins=resolve_material_edit(root,project,&req.source)?;
        let package=folder("asset-material-workbench",&pins.draft.id,pins.row.item_id,req.operation_id);
        material_package_members(root,&package)?;
        let manifest=read_material_operation(root,project,&pins,&package,
            req.operation_id,&req.manifest_sha256,req.source.expected_revision)?;
        let baseline=&manifest.files["baseline.blend"];
        let working=projects::open_regular_member(root,&package.join("working.blend"))?;
        let size=working.metadata().map_err(|_|"Cannot inspect working.blend.")?.len();
        let working_file=fs::OpenOptions::new().create_new(true).write(true).open(work.path().join("working.blend"))
            .map_err(|_|"Cannot stage the edited BLEND privately.")?;
        if !(16..=glb::MAX_FILE).contains(&size) || projects::stream(working,working_file,size)?.1!=req.working_sha256 {
            return Err("The working BLEND did not match its requested bytes.".into());
        }
        if req.working_sha256==baseline.sha256 {return Err("Working BLEND is unchanged. Save the texture edit first.".into());}
        let baseline_file=fs::OpenOptions::new().create_new(true).write(true).open(work.path().join("baseline.blend"))
            .map_err(|_|"Cannot stage the original BLEND privately.")?;
        baseline.read(root,&package.join("baseline.blend"),baseline_file)?;
        let mut input=vec![];
        pins.source.original.read(root,&package.join("source.glb"),&mut input)?;
        let mut verified=vec![];
        if !manifest.files["verification.json"].valid(MAX_RECEIPT) {
            return Err("The material baseline proof exceeds its byte limit.".into());
        }
        manifest.files["verification.json"].read(root,&package.join("verification.json"),&mut verified)?;
        let verified:Value=serde_json::from_slice(&verified).map_err(|_|"Invalid material baseline proof.")?;
        let scene_sha=verified["sourceSceneSha256"].as_str().filter(|v| valid_digest(v))
            .ok_or("Missing managed material source scene fingerprint.")?.to_owned();
        if verified["sourceHash"]!=pins.source.original.sha256 || verified["outputHash"]!=baseline.sha256
            || verified["blenderReopened"]!=true || verified["geometryUvNormalsMaterialNamesVerified"]!=true {
            return Err("The managed material baseline proof does not match its original.".into());
        }
        Ok((pins,manifest,input,scene_sha,package))
    })?;
    reads.recheck(root)?;
    let map=managed_maps_for_glb(&input,&pins.source.original.sha256)?.into_iter()
        .find(|row|row.material_index==manifest.target.index && row.request.material==manifest.target.name
            && row.request.channel==req.channel)
        .ok_or("The selected material has no supported exact packed map for this channel.")?;
    let change=audit_packed_texture_files(work.path(),&input,&map,PackedTextureScope {
        source_sha:&pins.source.original.sha256,baseline_sha:&manifest.files["baseline.blend"].sha256,
        working_sha:&req.working_sha256,scene_sha:&scene_sha,
    })?;
    let expected:std::collections::BTreeSet<_>=manifest.target.objects.iter().map(String::as_str).collect();
    let seen:std::collections::BTreeSet<_>=change.report["affectedObjects"].as_array()
        .ok_or("Missing exact material affected-object evidence.")?.iter().filter_map(Value::as_str).collect();
    if expected!=seen || seen.len()!=change.affected_objects {
        return Err("The edited image affected a different set of material objects.".into());
    }
    let patched=replace_verified_glb_texture(&input,&pins.source.original.sha256,&map,&change.edited)?;
    reads.recheck(root)?;
    material_package_members(root,&package)?;
    request::check_expected_read(root,project,&pins.draft)?;
    let response=json!({"projectId":project,"assetJobId":pins.draft.id,"assetItemId":pins.row.item_id,
        "workflowRevision":manifest.workflow_revision,"operationId":req.operation_id,
        "workingSha256":req.working_sha256,"channel":req.channel,"target":manifest.target,
        "originalMapSha256":map.request.payload_sha256,"editedMapSha256":change.edited_sha,
        "changedDecodedRgbPixels":change.changed_pixels,"protectedAlphaUnchanged":true,
        "protectedGeometryAndBindingsUnchanged":true,"candidateGlbSha256":FilePin::from_bytes(&patched).sha256,
        "candidateStaged":false,"stageAdvanced":false,"status":"audited-not-submitted",
    });
    let correction=TextureCorrection {
        parent_candidate_id:pins.row.id,parent_source_sha256:pins.source.original.sha256.clone(),
        operation_id:req.operation_id,manifest_sha256:req.manifest_sha256,
        working_sha256:req.working_sha256,channel:req.channel,original_map_sha256:map.request.payload_sha256,
        edited_map_sha256:change.edited_sha,changed_decoded_rgb_pixels:change.changed_pixels,
    };
    Ok(VerifiedTextureEdit {pins,reads,package,correction,bytes:patched,response})
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct MaterialEditorRequest {
    pub source: MaterialEditContextRequest,
    pub operation_id: Uuid,
    pub manifest_sha256: String,
    pub working_sha256: String,
}

impl MaterialEditorRequest {
    pub(crate) fn well_formed(&self) -> bool {
        !self.operation_id.is_nil() && !self.source.asset_item_id.is_nil()
            && !self.source.expected_candidate_id.is_nil() && !self.source.artifact_id.is_nil()
            && valid_digest(&self.source.expected_source_hash)
            && valid_digest(&self.manifest_sha256) && valid_digest(&self.working_sha256)
    }
}

pub(crate) struct MaterialEditorOffer {
    root: PathBuf,
    project: String,
    draft: Draft,
    package: PathBuf,
    working_sha256: String,
    proof: projects::DeliveryReads,
    pub operation_id: Uuid,
    pub material: String,
    pub objects: Vec<String>,
}

pub(crate) struct ConfirmedMaterialEditor {
    offer: MaterialEditorOffer,
    editor: crate::production::LocalWorkingEditor,
}

pub(crate) fn verify_material_editor_offer(
    root:&Path,project:&str,req:MaterialEditorRequest,
)->R<MaterialEditorOffer>{
    if !req.well_formed() {return Err("Use the exact material operation and working BLEND hashes.".into());}
    let ((pins,manifest,package),proof)=projects::capture_project_reads(root,||{
        let pins=resolve_material_edit(root,project,&req.source)?;
        let package=folder("asset-material-workbench",&pins.draft.id,pins.row.item_id,req.operation_id);
        let manifest=read_material_operation(root,project,&pins,&package,
            req.operation_id,&req.manifest_sha256,req.source.expected_revision)?;
        manifest.files["source.glb"].read(root,&package.join("source.glb"),std::io::sink())?;
        manifest.files["baseline.blend"].read(root,&package.join("baseline.blend"),std::io::sink())?;
        if !manifest.files["verification.json"].valid(MAX_RECEIPT) {
            return Err("The package verification proof is outside the allowed size.".into());
        }
        manifest.files["verification.json"].read(root,&package.join("verification.json"),std::io::sink())?;
        verify_editor_working(root,&package,&req.working_sha256)?;
        Ok((pins,manifest,package))
    })?;
    proof.recheck(root)?;
    Ok(MaterialEditorOffer {
        root:root.into(),project:project.into(),draft:pins.draft,package,working_sha256:req.working_sha256,
        proof,operation_id:req.operation_id,
        material:manifest.target.name,objects:manifest.target.objects,
    })
}

/// Record the opened project member's identity as well as its bytes. The
/// unchecked convenience reader does not participate in DeliveryReads.
fn verify_editor_working(root:&Path,package:&Path,expected:&str)->R<()>{
    let member=package.join("working.blend");
    let file=projects::open_regular_member(root,&member)?;
    let size=file.metadata().map_err(|_|"Cannot inspect the material working BLEND.")?.len();
    if !(16..=glb::MAX_FILE).contains(&size) || projects::stream(file,std::io::sink(),size)?.1!=expected {
        return Err("The material working BLEND changed. Reopen its confirmation.".into());
    }
    Ok(())
}

impl MaterialEditorOffer {
    fn recheck(&self)->R<()>{
        const STALE: &str = "The verified material copy or its inputs changed. Close and reopen Material Workbench.";
        self.proof.recheck(&self.root).map_err(|_|STALE)?;
        request::check_expected_read(&self.root,&self.project,&self.draft).map_err(|_|STALE)?;
        material_package_members(&self.root,&self.package).map_err(|_|STALE.into())
    }
    pub(crate) fn prepare_on_click(self)->R<ConfirmedMaterialEditor>{
        self.recheck()?;
        verify_editor_working(&self.root,&self.package,&self.working_sha256)?;
        let editor=crate::production::LocalWorkingEditor::prepare(&self.root.join(&self.package))?;
        self.recheck()?;
        Ok(ConfirmedMaterialEditor{offer:self,editor})
    }
}

impl ConfirmedMaterialEditor {
    pub(crate) fn launch(self)->R<crate::production::EditorOpen>{
        let Self{offer,editor}=self;
        editor.launch(||offer.recheck())
    }
    #[cfg(test)]
    pub(crate) fn capture(self)->R<crate::production::TestEditorRequest>{
        let Self{offer,editor}=self;
        editor.test_handoff(||offer.recheck())
    }
}

pub(crate) fn audit_material_edit_mcp(root:&Path,project:&str,req:MaterialEditAuditRequest)->R<Value>{
    Ok(audit_material_edit(root,project,req)?.response)
}

/// Form a separate Pending record from the exact audited packed-image patch.
/// Original material source/approval are unchanged until native review.
pub(crate) fn submit_material_edit_mcp(root:&Path,project:&str,req:MaterialEditAuditRequest)->R<Value>{
    let editor=audit_material_edit(root,project,req)?;
    let pins=&editor.pins;
    let item=pins.row.item_id;
    let rev=revision(&pins.draft,project,b"workflow");
    let snapshot=Book::load(root)?;
    let draft=geometry(&snapshot,project,&pins.draft.id,rev)?;
    if draft!=&pins.draft {return Err(CHANGED.into());}
    let (parent_original,fbx)=scoped(root,project,&snapshot,draft,item,pins.source.id)?;
    if parent_original!=&pins.source {return Err(CHANGED.into());}
    let candidate_original=FilePin::from_bytes(&editor.bytes);
    let matching=snapshot.shared_material_sources.0.iter().find(|s|
        s.job_id==draft.id && s.item_id==item && s.binding==pins.source.binding
        && s.original==candidate_original);
    let source=matching.cloned().unwrap_or_else(||SourceRecord{
        id:Uuid::new_v4(),job_id:draft.id.clone(),item_id:item,original_name:"material-correction.glb".into(),
        original:candidate_original.clone(),fbx:None,obj:None,zip:None,lineage_sha256:pins.source.lineage_sha256.clone(),
        binding:pins.source.binding.clone(),
    });
    let create_source=matching.is_none();
    if !create_source {source.check(root)?;}
    let (baseline_id,baseline_size,baseline_sha)=source.binding.baseline();
    let private=tempfile::Builder::new().prefix("aetherflow-material-pending-").tempdir().map_err(|_|UNSAFE)?;
    let glb=private.path().join("candidate.glb");
    fs::write(&glb,&editor.bytes).map_err(|_|"Cannot prepare the audited material GLB privately.")?;
    let verified=verify_material_return(
        fs::File::open(&glb).map_err(|_|UNSAFE)?,source.original.bytes,&source.original.sha256,
        MaterialBaseline {file:projects::open_regular_member(root,&fbx).map_err(|_|UNSAFE)?,size:baseline_size,sha256:baseline_sha},
    )?;
    let (_lease,mut latest,selected)=lock_geometry(root,project,&draft.id,rev)?;
    if latest!=snapshot || &selected!=draft {return Err(CHANGED.into());}
    let preview=FilePin{bytes:verified.preview.len() as u64,sha256:verified.audit.preview_sha256().to_owned()};
    let summary=verified.audit.summary();
    let new_id=Uuid::new_v4();
    let correction=Some(editor.correction.clone());
    let receipt=Receipt {
        schema_version:1,job_id:draft.id.clone(),workflow_id:draft.workflow_id.clone(),role:MaterialRole::Material,
        candidate_id:new_id,source_id:source.id,binding:source.binding.clone(),original:source.original.clone(),
        preview:preview.clone(),proof:verified.audit,correction:correction.clone(),
    };
    let raw=serde_json::to_vec(&receipt).map_err(|_|"Cannot encode the checked correction receipt.")?;
    let record=MaterialReturn {
        id:new_id,role:MaterialRole::Material,item_id:item,source_id:source.id,source_sha256:source.original.sha256.clone(),
        baseline_candidate_id:baseline_id,baseline_sha256:baseline_sha.to_owned(),lineage_sha256:source.lineage_sha256.clone(),
        status:ReturnStatus::Pending,active:false,review:None,receipt:FilePin::from_bytes(&raw),preview,summary,correction,
    };
    let persisted=latest.drafts.iter_mut().find(|d|d.id==draft.id).ok_or(CHANGED)?;
    persisted.shared_material_returns.0.push(record.clone());
    let next_revision=revision(persisted,project,b"workflow");
    if create_source {latest.shared_material_sources.0.push(source.clone());}
    if !latest.shared_material_sources.valid(&latest) {
        return Err("The material correction does not match its exact accepted parent and saved proof.".into());
    }
    latest.check_size()?;
    let recheck=|| -> R<()> {
        editor.reads.recheck(root)?;
        material_package_members(root,&editor.package)?;
        check_project(root,project)?;
        let current=Book::load(root)?;
        if current!=snapshot {return Err(CHANGED.into());}
        let live=geometry(&current,project,&draft.id,rev)?;
        let (old,_) = scoped(root,project,&current,live,item,pins.source.id)?;
        if old!=&pins.source {return Err(CHANGED.into());}
        Ok(())
    };
    let return_folder=record.folder(&draft.id);
    let save=|| publish(
        root,&return_folder,&[(RECEIPT,&raw),(PREVIEW,verified.preview.as_slice())],
        |staging|{
            recheck()?;
            source.check(root)?;
            record.read(root,staging,draft,&source)
        },||{recheck()?;latest.save(root)},
    );
    if create_source {
        publish(root,&source.folder(),&[(SOURCE,editor.bytes.as_slice())],|staging|{
            recheck()?;
            source.original.read(root,&staging.join(SOURCE),std::io::sink())
        },save)?;
    } else {
        save()?;
    }
    Ok(json!({"projectId":project,"assetJobId":draft.id,"assetItemId":item,"workflowRevision":next_revision,
        "operationId":editor.correction.operation_id,"parentCandidateId":pins.row.id,
        "artifactId":source.id,"candidateId":new_id,"sourceSha256":source.original.sha256,
        "candidateStaged":true,"stageAdvanced":false,"approved":false,"status":"pending-review",
    }))
}

fn active_material_return<'a>(
    draft: &'a Draft,
    item: Uuid,
    source: &SourceRecord,
) -> Option<&'a MaterialReturn> {
    draft.shared_material_returns.0.iter().find(|r| {
        r.item_id == item && r.lineage_sha256 == source.lineage_sha256 && r.reviewable_or_current()
    })
}

/// Inspect exact registered ownership without acquiring a lease or running Blender.
/// Submission must still pass its full audit at the same revision.
pub(crate) fn map_prop_material(root: &Path, project: &str, req: MaterialMapRequest) -> R<Value> {
    let (project_id, id, expected_revision, stage, pairs) = match req {
        MaterialMapRequest::Single(r) => {
            let [artifact] = r.artifact_ids;
            (r.project_id, r.id, r.expected_revision, r.stage,
                vec![Assignment { artifact_id: artifact, item_id: r.item_id }])
        }
        MaterialMapRequest::Batch(r) => (r.project_id, r.id, r.expected_revision, r.stage, r.assignments),
    };
    if project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !(1..=4).contains(&pairs.len()) {
        return Err("Choose one to four exact material assignments.".into());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &id, expected_revision)?;
    let mut items = std::collections::BTreeSet::new();
    let mut artifacts = std::collections::BTreeSet::new();
    let mut rows = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let item = exact_uuid(&pair.item_id)?;
        let artifact = exact_uuid(&pair.artifact_id)?;
        if !items.insert(item) || !artifacts.insert(artifact) {
            return Err("Each material source and shared prop may be assigned only once.".into());
        }
        let (source, _) = scoped(root, project, &book, draft, item, artifact)?;
        let mut duplicate = None;
        let blocker = if let Some(current) = active_material_return(draft, item, source) {
            if current.source_sha256 == source.original.sha256 {
                current.read(root, &current.folder(&draft.id), draft, source)?;
                duplicate = Some(current.id);
                None
            } else if current.status == ReturnStatus::Pending {
                Some("pending")
            } else {
                Some("accepted")
            }
        } else {
            None
        };
        rows.push((item, artifact, duplicate, blocker));
    }
    let history_full = draft.shared_material_returns.0.len()
        + rows.iter().filter(|(_, _, duplicate, blocker)| duplicate.is_none() && blocker.is_none()).count()
        > MAX_ROWS;
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(CHANGED.into());
    }
    let rows: Vec<_> = rows.into_iter().map(|(item, artifact, duplicate, mut blocker)| {
        if history_full && blocker.is_none() && duplicate.is_none() {
            blocker = Some("history-full");
        }
        let candidates = if blocker.is_some() { json!([]) } else { json!([{"itemId":item}]) };
        json!({"artifactId":artifact,"itemId":item,"blocked":blocker.is_some(),
            "blocker":blocker,"duplicateCandidateId":duplicate,"candidates":candidates})
    }).collect();
    Ok(json!({
        "projectId":project,"jobId":draft.id,"workflowRevision":expected_revision,
        "stage":stage,"requiresMapping":false,"rows":rows,
    }))
}

pub(crate) fn submit_prop_material(
    root: &Path,
    project: &str,
    req: MaterialSubmitRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !(1..=4).contains(&req.assignments.len()) {
        return Err("Choose one to four exact material assignments.".into());
    }
    let assignments: Vec<_> = req.assignments.iter()
        .map(|a| Ok((exact_uuid(&a.item_id)?, exact_uuid(&a.artifact_id)?)))
        .collect::<R<_>>()?;
    let (draft, completed) = submit_material_set(root, project, &req.id, req.expected_revision, &assignments, || Ok(()))?;
    let ids: Vec<_> = completed.iter().filter_map(|(_,_,id,reused)| (!reused).then_some(*id)).collect();
    let duplicates: Vec<_> = completed.iter().filter(|(_,_,_,reused)| *reused)
        .map(|(item,artifact,id,_)| json!({"artifactId":artifact,"itemId":item,"candidateId":id})).collect();
    Ok(json!({"projectId":project,"jobId":req.id,"stage":req.stage,
        "workflowRevision":revision(&draft,project,b"workflow"),"candidateIds":ids,"duplicates":duplicates}))
}

#[cfg(test)]
pub(crate) fn test_material_batch_with_publication_guard(
    root: &Path, project: &str, request: Value, guard: impl Fn() -> R<()>,
) -> R<()> {
    let req: MaterialSubmitRequest = serde_json::from_value(request).map_err(|e| e.to_string())?;
    let assignments = req.assignments.iter().map(|row|
        Ok((exact_uuid(&row.item_id)?, exact_uuid(&row.artifact_id)?))).collect::<R<Vec<_>>>()?;
    submit_material_set(root, project, &req.id, req.expected_revision, &assignments, guard).map(|_| ())
}

struct PreparedMaterial {
    record: MaterialReturn,
    raw: Vec<u8>,
    preview: std::sync::Arc<Vec<u8>>,
}

fn audit_new_material(
    root: &Path, draft: &Draft, item: Uuid, source: &SourceRecord, fbx: &Path, running: &impl Fn() -> R<()>,
) -> R<PreparedMaterial> {
    let (baseline_id, baseline_size, baseline_sha) = source.binding.baseline();
    // Real Blender runs outside the lease, on independent verified copies.
    running()?;
    let verified = verify_material_return(
        source.original.open(root, &source.original())?,
        source.original.bytes,
        &source.original.sha256,
        MaterialBaseline {
            file: projects::open_regular_member(root, fbx).map_err(|_| UNSAFE)?,
            size: baseline_size,
            sha256: baseline_sha,
        },
    )?;
    running()?;
    let candidate = Uuid::new_v4();
    let preview = FilePin {
        bytes: verified.preview.len() as u64,
        sha256: verified.audit.preview_sha256().to_owned(),
    };
    let summary = verified.audit.summary();
    let receipt = Receipt {
        schema_version: 1,
        job_id: draft.id.clone(),
        workflow_id: draft.workflow_id.clone(),
        role: MaterialRole::Material,
        candidate_id: candidate,
        source_id: source.id,
        binding: source.binding.clone(),
        original: source.original.clone(),
        preview: preview.clone(),
        proof: verified.audit,
        correction: None,
    };
    let raw = serde_json::to_vec(&receipt)
        .map_err(|_| "Cannot save the material verification receipt.")?;
    let record = MaterialReturn {
        id: candidate,
        role: MaterialRole::Material,
        item_id: item,
        source_id: source.id,
        source_sha256: source.original.sha256.clone(),
        baseline_candidate_id: baseline_id,
        baseline_sha256: baseline_sha.to_owned(),
        lineage_sha256: source.lineage_sha256.clone(),
        status: ReturnStatus::Pending,
        active: false,
        review: None,
        receipt: FilePin::from_bytes(&raw),
        preview,
        summary,
        correction: None,
    };
    if !record.receipt.valid(MAX_RECEIPT) {
        return Err("The material receipt exceeds its byte limit.".into());
    }
    Ok(PreparedMaterial { record, raw, preview: verified.preview })
}

type MaterialResult = (Uuid, Uuid, Uuid, bool);

fn submit_material_set(
    root: &Path, project: &str, job: &str, expected_revision: u64, assignments: &[(Uuid,Uuid)],
    running: impl Fn() -> R<()>,
) -> R<(Draft, Vec<MaterialResult>)> {
    running()?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, job, expected_revision)?;
    let mut items = HashSet::new();
    let mut sources = HashSet::new();
    let mut checked = Vec::new();
    // Preflight every binding before any expensive material audit.
    for &(item, artifact) in assignments {
        if !items.insert(item) || !sources.insert(artifact) {
            return Err("Each material source and shared prop may be assigned only once.".into());
        }
        let (source, fbx) = scoped(root, project, &snapshot, draft, item, artifact)?;
        let reuse = if let Some(old) = active_material_return(draft, item, source) {
            if old.source_sha256 != source.original.sha256 {
                return Err(if old.status == ReturnStatus::Pending {
                    "This shared prop already has a different current Pending material."
                } else { "This shared prop already has a different current accepted material." }.into());
            }
            old.read(root, &old.folder(&draft.id), draft, source)?;
            Some(old.id)
        } else { None };
        checked.push((item, artifact, source, fbx, reuse));
    }
    if draft.shared_material_returns.0.len() + checked.iter().filter(|row| row.4.is_none()).count() > MAX_ROWS {
        return Err("The shared prop material history is full.".into());
    }
    let mut payloads = Vec::new();
    let mut results = Vec::new();
    let mut bytes = 0u64;
    for (item, artifact, source, fbx, reuse) in checked {
        if let Some(id) = reuse {
            results.push((item, artifact, id, true));
            continue;
        }
        let prepared = audit_new_material(root, draft, item, source, &fbx, &running)?;
        bytes = bytes.saturating_add(prepared.preview.len() as u64).saturating_add(prepared.raw.len() as u64);
        if bytes > glb::MAX_FILE + MAX_RECEIPT {
            return Err("The combined material previews exceed their byte budget.".into());
        }
        results.push((item, artifact, prepared.record.id, false));
        payloads.push(prepared);
    }
    let (_lease, mut latest, selected) = lock_geometry(root, project, job, expected_revision)?;
    if latest != snapshot || selected != *draft { return Err(CHANGED.into()); }
    for &(item, artifact, id, reuse) in &results {
        let (source, _) = scoped(root, project, &latest, &selected, item, artifact)?;
        if reuse {
            let old = active_material_return(&selected, item, source).filter(|old| old.id == id).ok_or(CHANGED)?;
            old.read(root, &old.folder(&selected.id), &selected, source)?;
        }
    }
    if payloads.is_empty() { running()?; return Ok((selected, results)); }
    let saved = latest.drafts.iter_mut().find(|d| d.id == selected.id).ok_or(CHANGED)?;
    saved.shared_material_returns.0.extend(payloads.iter().map(|p| p.record.clone()));
    let saved = saved.clone();
    if !latest.shared_material_sources.valid(&latest) {
        return Err("The Pending material does not match the saved source and evidence.".into());
    }
    latest.check_size()?;
    let recheck = |stage: &Path, record: &MaterialReturn| {
        let fresh = Book::load(root)?;
        if fresh != snapshot { return Err(CHANGED.into()); }
        let actual = geometry(&fresh, project, job, expected_revision)?;
        let (registered, _) = scoped(root, project, &fresh, actual, record.item_id, record.source_id)?;
        record.read(root, stage, actual, registered)?;
        check_project(root, project)?;
        running()
    };
    publish_material_set(root, &draft.id, &payloads, &recheck, || {
        for payload in &payloads {
            recheck(&payload.record.folder(&draft.id), &payload.record)?;
        }
        running()?;
        latest.save(root)?;
        Ok((saved, results))
    })
}

fn publish_material_set<T>(
    root: &Path, job: &str, remaining: &[PreparedMaterial],
    recheck: &impl Fn(&Path, &MaterialReturn) -> R<()>,
    save: impl FnOnce() -> R<T>,
) -> R<T> {
    match remaining.split_first() {
        None => save(),
        Some((one, rest)) => publish(root, &one.record.folder(job),
            &[(RECEIPT, one.raw.as_slice()), (PREVIEW, one.preview.as_slice())],
            |stage| recheck(stage, &one.record),
            || publish_material_set(root, job, rest, recheck, save)),
    }
}

fn submit_bound_material(
    root: &Path, project: &str, target: Target<'_>, artifact: Uuid,
    running: impl Fn() -> R<()>,
) -> R<Submitted> {
    let (draft, done) = submit_material_set(root, project, target.job, target.revision,
        &[(target.item, artifact)], running)?;
    let (_, _, candidate, reused) = done.into_iter().next().ok_or(CHANGED)?;
    Ok(Submitted { draft, candidate, reused })
}

fn local_note(error: String) -> String {
    error.replace(
        "Read asset_job_get again.",
        "Reopen Geometry before retrying.",
    )
}

/// Desktop-only entry. The path is the single deliberate chooser/drop result;
/// it never becomes a wire request or goes through the project inbox.
pub(crate) fn intake_local_material(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &MaterialIntakeKey,
    path: &Path,
    active: &AtomicBool,
) -> R<LocalMaterialResult> {
    let run = || {
        if active.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(LEFT.to_owned())
        }
    };
    let target = || Target {
        job: &expected.id,
        revision: shown.revision,
        item: shown.item,
    };
    let register = || -> R<Registered> {
        run()?;
        check_project(root, project)?;
        let book = Book::load(root)?;
        let draft = geometry(&book, project, &expected.id, shown.revision)?;
        if draft != expected {
            return Err(LEFT.into());
        }
        let (binding, _) = material_inputs(root, project, &book, draft, shown.item)?;
        if binding.fingerprint()? != shown.lineage {
            return Err(LEFT.into());
        }
        if draft.shared_material_returns.0.iter().any(|r| {
            r.item_id == shown.item
                && r.lineage_sha256 == shown.lineage
                && r.reviewable_or_current()
        }) {
            return Err(
                "This prop already has a current material. Reopen Geometry to review it.".into(),
            );
        }
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("Choose one local GLB, FBX, OBJ or ZIP file.")?;
        if path.extension().and_then(|v| v.to_str()).is_some_and(|v| v.eq_ignore_ascii_case("fbx")) {
            let member = format!("production-model-inbox/{name}");
            crate::production::inbox_model_path(&member, "fbx")
                .map_err(|_| "Choose one binary FBX with a valid filename.")?;
            let parent = path.parent().ok_or("Choose one local FBX file.")?;
            let home = projects::directory(parent).map_err(|_| "Cannot verify the local FBX folder.")?;
            let open = || projects::open_regular_member(&home, Path::new(name));
            let stamp = open()?.metadata().map_err(|_| UNSAFE)?;
            let capture = crate::production::FbxSourceSnapshot::from_path(path, crate::production::STATIC_FBX_BYTES)?;
            let mut temporary = tempfile::tempfile().map_err(|_| "Cannot stage the exact original FBX.")?;
            capture.write_original(&mut temporary)?;
            std::io::Seek::rewind(&mut temporary).map_err(|_| UNSAFE)?;
            let mut original = Vec::new();
            std::io::Read::read_to_end(&mut temporary, &mut original).map_err(|_| UNSAFE)?;
            let origin = FbxOrigin { name: name.to_owned(), pin: FilePin::from_bytes(&original) };
            if !origin.valid() || origin.pin.sha256 != capture.original.sha256 || origin.pin.bytes != stamp.len() {
                return Err("The selected FBX changed during capture.".into());
            }
            run()?;
            let scene = capture.scene()?;
            if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > glb::MAX_FILE {
                return Err("The converted material GLB is empty or exceeds its limit.".into());
            }
            let pin = FilePin::from_bytes(&scene.bytes);
            return register_snapshot(root, project, target(), &book, binding, InputGlb {
                name: "converted-material.glb".into(), sha256: pin.sha256, stamp,
                bytes: scene.bytes, fbx: Some((origin, original)), obj: None, zip: None,
            }, |expected| {
                capture.check_source()?;
                if projects::directory(parent).ok().as_deref() != Some(home.as_path()) {
                    return Ok(false);
                }
                let now = open()?.metadata().map_err(|_| UNSAFE)?;
                Ok(crate::viewer_inspect::same_object(expected, &now))
            }, run);
        }
        if path.extension().and_then(|v| v.to_str()).is_some_and(|v| v.eq_ignore_ascii_case("zip")) {
            crate::production::inbox_model_path(&format!("production-model-inbox/{name}"), "zip")
                .map_err(|_| "Choose a ZIP with a valid filename.")?;
            let parent = path.parent().ok_or("Choose one local ZIP file.")?;
            let home = projects::directory(parent).map_err(|_| "Cannot verify the local ZIP folder.")?;
            let open = || projects::open_regular_member(&home, Path::new(name));
            let stamp = open()?.metadata().map_err(|_| UNSAFE)?;
            let (capture, scene) = crate::production::AssetZipSnapshot::from_path(path, glb::MAX_FILE + crate::production::ASSET_ZIP_BYTES)?;
            let original = FilePin::from_bytes(capture.bytes());
            let origin = ZipOrigin { name: name.into(), pin: original, entry: capture.entry.clone(),
                member: FilePin { bytes: capture.member_bytes, sha256: capture.member_sha256.clone() } };
            if !origin.valid() || origin.pin.sha256 != capture.archive_sha256 || origin.pin.bytes != stamp.len() {
                return Err("The selected ZIP has invalid provenance or changed during capture.".into());
            }
            if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > glb::MAX_FILE {
                return Err("The material GLB inside or converted from the ZIP is empty or exceeds its limit.".into());
            }
            run()?;
            let pin = FilePin::from_bytes(&scene.bytes);
            return register_snapshot(root, project, target(), &book, binding, InputGlb {
                name: "converted-material.glb".into(), sha256: pin.sha256, stamp,
                bytes: scene.bytes, fbx: None, obj: None, zip: Some((origin, capture.bytes().to_vec())),
            }, |expected| {
                capture.check_inbox_source()?;
                if projects::directory(parent).ok().as_deref() != Some(home.as_path()) { return Ok(false); }
                Ok(crate::viewer_inspect::same_object(expected, &open()?.metadata().map_err(|_| UNSAFE)?))
            }, run);
        }
        if path.extension().and_then(|v| v.to_str()).is_some_and(|v| v.eq_ignore_ascii_case("obj")) {
            crate::production::inbox_model_path(&format!("production-model-inbox/{name}"), "obj")
                .map_err(|_| "Choose an OBJ with a valid filename.")?;
            let parent = path.parent().ok_or("Choose one local OBJ file.")?;
            let home = projects::directory(parent).map_err(|_| "Cannot verify the local OBJ folder.")?;
            let open = || projects::open_regular_member(&home, Path::new(name));
            let stamp = open()?.metadata().map_err(|_| UNSAFE)?;
            let capture = crate::production::ObjSourceSnapshot::from_path(path, 192 * 1024 * 1024)?;
            let (origin, raw) = ObjOrigin::capture(&capture)?;
            run()?;
            let scene = capture.scene()?;
            if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > glb::MAX_FILE {
                return Err("The converted material GLB is empty or exceeds its limit.".into());
            }
            let pin = FilePin::from_bytes(&scene.bytes);
            let originals = raw.into_iter().map(|bytes| bytes.to_vec()).collect();
            return register_snapshot(root, project, target(), &book, binding, InputGlb {
                name: "converted-material.glb".into(), sha256: pin.sha256, stamp,
                bytes: scene.bytes, fbx: None, obj: Some((origin, originals)), zip: None,
            }, |expected| {
                capture.check_input_members()?;
                if projects::directory(parent).ok().as_deref() != Some(home.as_path()) { return Ok(false); }
                Ok(crate::viewer_inspect::same_object(expected, &open()?.metadata().map_err(|_| UNSAFE)?))
            }, run);
        }
        // This validates the managed basename grammar only; do not open or
        // create anything in production-model-inbox for a chooser/drop.
        crate::production::inbox_glb_path(&format!("production-model-inbox/{name}"))
            .map_err(|_| "Choose one GLB, FBX, OBJ or ZIP with a valid filename.")?;
        let parent = path.parent().ok_or("Choose one local GLB, FBX, OBJ or ZIP file.")?;
        let home =
            projects::directory(parent).map_err(|_| "Cannot verify the local GLB folder.")?;
        let open = || {
            projects::open_regular_member(&home, Path::new(name))
                .map_err(|_| "Choose a regular local GLB file, not a link.".to_owned())
        };
        let file = open()?;
        let stamp = file
            .metadata()
            .map_err(|_| "Cannot inspect the selected GLB file.")?;
        if !(1..=glb::MAX_FILE).contains(&stamp.len()) {
            return Err("Choose a nonempty GLB under 384 MiB.".into());
        }
        let mut bytes = Vec::new();
        let (_, sha256) = projects::stream(file, &mut bytes, stamp.len())
            .map_err(|_| "The selected GLB could not be read unchanged.")?;
        let scene = glb::parse_staged_bytes(name.into(), bytes)
            .map_err(|_| "Choose a valid self-contained GLB file.")?;
        if scene.triangles == 0 {
            return Err("The selected GLB has no visible triangles.".into());
        }
        let unchanged = |meta: &fs::Metadata| {
            if projects::directory(parent).ok().as_deref() != Some(home.as_path()) {
                return Ok(false);
            }
            let current = open()?
                .metadata()
                .map_err(|_| "Cannot recheck the selected GLB file.")?;
            Ok(crate::viewer_inspect::same_object(meta, &current))
        };
        register_snapshot(
            root,
            project,
            target(),
            &book,
            binding,
            InputGlb {
                name: name.to_owned(),
                sha256,
                stamp,
                bytes: scene.bytes,
                fbx: None, obj: None, zip: None,
            },
            unchanged,
            run,
        )
    };
    let original = register().map_err(local_note)?;
    match submit_bound_material(root, project, target(), original.row.id, run) {
        Ok(outcome) => Ok(LocalMaterialResult::Pending {
            draft: outcome.draft,
            candidate: outcome.candidate,
            reused: outcome.reused,
        }),
        Err(error) => Ok(LocalMaterialResult::RegisteredOnly {
            error: local_note(error),
        }),
    }
}
