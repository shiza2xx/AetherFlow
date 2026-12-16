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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaterialSubmitRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: MaterialRole,
    assignments: [Assignment; 1],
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
struct SourceRecord {
    id: Uuid,
    job_id: String,
    item_id: Uuid,
    original_name: String,
    original: FilePin,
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
    fn key(&self) -> (&str, Uuid, &str, &str) {
        (
            &self.job_id,
            self.item_id,
            &self.lineage_sha256,
            &self.original.sha256,
        )
    }
    fn check(&self, root: &Path) -> R<()> {
        exact_files(root, &self.folder(), &[SOURCE])?;
        self.original.read(root, &self.original(), std::io::sink())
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
                        .drafts
                        .iter()
                        .find(|d| d.id == s.job_id)
                        .is_some_and(|d| s.binding.historical_binding(book, d))
            })
            && book.drafts.iter().all(|d| {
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
        }
        for draft in &book.drafts {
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
        self.0.iter().all(|r| {
            let human = r.review.as_ref().is_some_and(|d| d.reviewed_at_unix_ms > 0);
            match r.status {
                ReturnStatus::Pending => {
                    !r.active
                        && r.review.is_none()
                        && current_lineages.insert((r.item_id, &r.lineage_sha256))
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
            || receipt.proof.summary() != self.summary
            || !receipt.proof.valid(
                &self.source_sha256,
                &self.baseline_sha256,
                &self.preview.sha256,
            )
        {
            return Err("The saved material receipt does not match its exact input, preview and compatibility proof.".into());
        }
        self.preview
            .read(root, &path.join(PREVIEW), std::io::sink())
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
    let inbox = InboxGlb::new(&req.paths[0], &req.expected_sha256)?;
    let target = Target {
        job: &req.id,
        revision: req.expected_revision,
        item,
    };
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, target.job, target.revision)?;
    let (binding, _) = material_inputs(root, project, &snapshot, draft, item)?;
    let (stamp, bytes) = inbox.read(root)?;
    let Registered { row, created } = register_snapshot(
        root,
        project,
        target,
        &snapshot,
        binding,
        InputGlb {
            name: inbox.name.to_owned(),
            sha256: req.expected_sha256.clone(),
            stamp,
            bytes,
        },
        |stamp| inbox.unchanged(root, stamp),
        || Ok(()),
    )?;
    let (baseline_id, _, baseline_sha) = row.binding.baseline();
    Ok(
        json!({"projectId":project,"jobId":row.job_id,"itemId":item,"stage":req.stage,
        "workflowRevision":req.expected_revision,"status":"registered","created":created,"pending":false,
        "source":{"id":row.id,"parentId":item,"sha256":row.original.sha256,
            "bytes":row.original.bytes,"lineageSha256":row.lineage_sha256,
            "baselineCandidateId":baseline_id,"baselineSha256":baseline_sha}}),
    )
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
    let key = (target.job, item, lineage.as_str(), input.sha256.as_str());
    if let Some(old) = book
        .shared_material_sources
        .0
        .iter()
        .find(|s| s.key() == key)
    {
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
            bytes: input.stamp.len(),
            sha256: input.sha256,
        },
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
    publish(
        root,
        &rel,
        &[(SOURCE, input.bytes.as_slice())],
        |stage| {
            exact_files(root, stage, &[SOURCE])?;
            source
                .original
                .read(root, &stage.join(SOURCE), std::io::sink())?;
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

pub(crate) fn submit_prop_material(
    root: &Path,
    project: &str,
    req: MaterialSubmitRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let [a] = req.assignments;
    let (item, artifact) = (exact_uuid(&a.item_id)?, exact_uuid(&a.artifact_id)?);
    let submitted = submit_bound_material(
        root,
        project,
        Target {
            job: &req.id,
            revision: req.expected_revision,
            item,
        },
        artifact,
        || Ok(()),
    )?;
    let (ids, duplicates) = if submitted.reused {
        (
            json!([]),
            json!([{"artifactId":artifact,"itemId":item,"candidateId":submitted.candidate}]),
        )
    } else {
        (json!([submitted.candidate]), json!([]))
    };
    Ok(json!({"projectId":project,"jobId":req.id,"stage":req.stage,
        "workflowRevision":revision(&submitted.draft,project,b"workflow"),"candidateIds":ids,"duplicates":duplicates}))
}

fn submit_bound_material(
    root: &Path,
    project: &str,
    target: Target<'_>,
    artifact: Uuid,
    running: impl Fn() -> R<()>,
) -> R<Submitted> {
    running()?;
    let item = target.item;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, target.job, target.revision)?;
    let (source, fbx) = scoped(root, project, &snapshot, draft, item, artifact)?;
    let current = draft.shared_material_returns.0.iter().find(|r| {
        r.item_id == item && r.lineage_sha256 == source.lineage_sha256 && r.reviewable_or_current()
    });
    if let Some(old) = current {
        if old.source_sha256 != source.original.sha256 {
            return Err(if old.status == ReturnStatus::Pending {
                "This shared prop already has a different current Pending material."
            } else {
                "This shared prop already has a different current accepted material."
            }
            .into());
        }
        old.read(root, &old.folder(&draft.id), draft, source)?;
        check_project(root, project)?;
        if Book::load(root)? != snapshot {
            return Err(CHANGED.into());
        }
        running()?;
        return Ok(Submitted {
            draft: draft.clone(),
            candidate: old.id,
            reused: true,
        });
    }
    if draft.shared_material_returns.0.len() >= MAX_ROWS {
        return Err("The shared prop material history is full.".into());
    }
    let (baseline_id, baseline_size, baseline_sha) = source.binding.baseline();
    // Real Blender runs outside the lease, on independent verified copies.
    running()?;
    let verified = verify_material_return(
        source.original.open(root, &source.original())?,
        source.original.bytes,
        &source.original.sha256,
        MaterialBaseline {
            file: projects::open_regular_member(root, &fbx).map_err(|_| UNSAFE)?,
            size: baseline_size,
            sha256: baseline_sha,
        },
    )?;
    running()?;
    let (_lease, mut latest, selected) = lock_geometry(root, project, target.job, target.revision)?;
    if latest != snapshot || selected != *draft {
        return Err(CHANGED.into());
    }
    scoped(root, project, &latest, &selected, item, artifact)?;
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
    };
    if !record.receipt.valid(MAX_RECEIPT) {
        return Err("The material receipt exceeds its byte limit.".into());
    }
    let actual_folder = record.folder(&draft.id);
    let saved = latest
        .drafts
        .iter_mut()
        .find(|d| d.id == selected.id)
        .ok_or(CHANGED)?;
    saved.shared_material_returns.0.push(record.clone());
    let saved = saved.clone();
    if !latest.shared_material_sources.valid(&latest) {
        return Err("The Pending material does not match the saved source and evidence.".into());
    }
    latest.check_size()?;
    publish(
        root,
        &actual_folder,
        &[(RECEIPT, &raw), (PREVIEW, verified.preview.as_slice())],
        |stage| {
            let fresh = Book::load(root)?;
            if fresh != snapshot {
                return Err(CHANGED.into());
            }
            let actual = geometry(&fresh, project, target.job, target.revision)?;
            let (registered, _) = scoped(root, project, &fresh, actual, item, artifact)?;
            record.read(root, stage, actual, registered)?;
            check_project(root, project)?;
            running()
        },
        || {
            running()?;
            latest.save(root)?;
            Ok(Submitted {
                draft: saved,
                candidate,
                reused: false,
            })
        },
    )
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
            .ok_or("Choose one local GLB file.")?;
        // This validates the managed basename grammar only; do not open or
        // create anything in production-model-inbox for a chooser/drop.
        crate::production::inbox_glb_path(&format!("production-model-inbox/{name}"))
            .map_err(|_| "Choose one self-contained GLB with a valid filename.")?;
        let parent = path.parent().ok_or("Choose one local GLB file.")?;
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
