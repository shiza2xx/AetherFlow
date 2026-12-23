//! One exact individual-module geometry return. Import never approves it.
use super::module_unique::{CopyFile, Edge, Evidence, Inheritance, Pair};
use super::{candidate, photo_export, request, *};
use std::collections::BTreeMap;
mod registration;
pub(crate) mod workbench;
pub(crate) use registration::{Sources, map_return, register, submit};

pub(crate) const STORE: &str = "asset-studio-module-returns";
const MAX_BYTES: u64 = 384 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(Vec<Record>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: Uuid,
    item_id: Uuid,
    lineage_sha256: String,
    name: String,
    sha256: String,
    bytes: u64,
    status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    correction: Option<workbench::Receipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inherited_from: Option<Inheritance>,
}

fn inactive(active: &bool) -> bool {
    !active
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HumanReview {
    reviewed_at_unix_ms: u64,
    reviewed_by: Reviewer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reviewer {
    Human,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    item: Uuid,
    export: Uuid,
    lineage: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReviewKey {
    id: Uuid,
    item: Uuid,
    lineage: String,
    sha256: String,
    correction_sha256: Option<String>,
}

impl ReviewKey {
    pub(crate) fn is_correction(&self) -> bool {
        self.correction_sha256.is_some()
    }
}

pub(crate) struct Preview {
    pub name: String,
    pub model: crate::glb::Scene,
}

pub(crate) struct Row {
    pub name: String,
    pub binding: Option<Binding>,
    pub pending_name: Option<String>,
    pub review: Option<ReviewKey>,
    pub accepted_name: Option<String>,
    pub accepted_damaged: bool,
    pub accepted_inherited: bool,
    pub workbench: Option<workbench::Key>,
    pub pending_correction: bool,
    pub rejected: usize,
    pub earlier: usize,
    pub damaged: bool,
}

impl Record {
    fn evidence(&self) -> Evidence {
        Evidence {
            candidate_id: self.id,
            lineage_sha256: self.lineage_sha256.clone(),
            sha256: self.sha256.clone(),
            bytes: self.bytes,
        }
    }
    fn key(&self) -> ReviewKey {
        ReviewKey {
            id: self.id,
            item: self.item_id,
            lineage: self.lineage_sha256.clone(),
            sha256: self.sha256.clone(),
            correction_sha256: self.correction.as_ref().map(|proof| proof.sha256.clone()),
        }
    }

    fn path(&self, job: &str) -> PathBuf {
        storage_path(job, self.item_id, self.id)
    }
    fn verify(&self, root: &Path, job: &str) -> R<()> {
        verify_file(root, &self.path(job), self.bytes, &self.sha256)
    }
}

fn storage_path(job: &str, item: Uuid, id: Uuid) -> PathBuf {
    Path::new(STORE)
        .join(job)
        .join(item.to_string())
        .join(format!("{id}.glb"))
}

fn verify_file(root: &Path, path: &Path, bytes: u64, sha256: &str) -> R<()> {
    let file = projects::open_regular_member(root, path)?;
    if projects::stream(file, std::io::sink(), bytes)?.1 != sha256 {
        return Err("Saved module model failed its SHA-256 check.".into());
    }
    Ok(())
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ModuleGuidePin {
    pub(crate) job_id: String,
    pub(crate) workflow_id: String,
    pub(crate) item_id: Uuid,
    pub(crate) geometry_id: Uuid,
    pub(crate) source_sha256: String,
    lineage_sha256: String,
    pub(crate) source_bytes: u64,
    human_review: HumanReview,
}

impl ModuleGuidePin {
    fn new(job: &str, workflow: &str, row: &Record) -> Option<Self> {
        (row.status == Status::Accepted && row.inherited_from.is_none()).then_some(())?;
        Some(Self {job_id:job.into(), workflow_id:workflow.into(), item_id:row.item_id, geometry_id:row.id,
            source_sha256:row.sha256.clone(), lineage_sha256:row.lineage_sha256.clone(),
            source_bytes:row.bytes, human_review:row.review.clone()?})
    }

    pub(crate) fn file(&self, root: &Path) -> R<std::fs::File> {
        let path = storage_path(&self.job_id, self.item_id, self.geometry_id);
        verify_file(root, &path, self.source_bytes, &self.source_sha256)?;
        projects::open_regular_member(root, &path)
    }

    pub(crate) fn binds(&self, draft: &Draft) -> bool {
        draft.id == self.job_id && draft.workflow_id == self.workflow_id
            && draft.module_returns.0.iter().any(|r| r.id == self.geometry_id
                && Self::new(&draft.id, &draft.workflow_id, r).as_ref() == Some(self))
    }
}

pub(crate) fn module_guide_pin(
    root: &Path, project: &str, draft: &Draft, item: Uuid, geometry: Uuid, sha: &str,
) -> R<ModuleGuidePin> {
    let lineages = photo_export::current_module_lineages(root, project, draft)?;
    let Some(lineage) = lineages.get(&item) else { return Err("Choose a Module with current verified Geometry references.".into()); };
    let falls_under = |r: &&Record| r.item_id == item && &r.lineage_sha256 == lineage;
    let records = &draft.module_returns.0;
    if records.iter().filter(falls_under).any(|r| r.status == Status::Pending) {
        return Err("Review the pending Module before rendering its guide.".into());
    }
    let row = records.iter().filter(falls_under).find(|r| {
        r.status == Status::Accepted && r.active && r.id == geometry && r.sha256 == sha
    }).ok_or("Pass the exact current accepted Module geometry ID and SHA-256.")?;
    ModuleGuidePin::new(&draft.id, &draft.workflow_id, row)
        .ok_or_else(|| "The Module must be independently approved before rendering its guide.".into())
}

impl Records {
    pub(in crate::asset_studio_jobs::catalog) fn valid_inherited(
        &self,
        mut declared: BTreeMap<Uuid, Edge<'_>>,
    ) -> bool {
        if declared.is_empty() {
            return self.0.iter().all(|r| r.inherited_from.is_none());
        }
        let mut reviewed = BTreeMap::<Uuid, &Record>::new();
        self.0.iter().all(|row| {
            if let Some(link) = &row.inherited_from {
                let Some(edge) = declared.remove(&row.id) else {
                    return false;
                };
                let Some(base) = reviewed.get(&link.source_candidate_id) else {
                    return false;
                };
                row.status == Status::Accepted
                    && row.review.is_none()
                    && row.correction.is_none()
                    && row.item_id == edge.copy_item
                    && base.item_id == edge.source_item
                    && row.name == base.name
                    && *link == edge.link()
                    && row.evidence() == edge.pair.copy
                    && base.evidence() == edge.pair.original
            } else {
                if row.status == Status::Accepted && row.review.is_some() {
                    reviewed.insert(row.id, row);
                }
                true
            }
        }) && declared.is_empty()
    }

    pub(in crate::asset_studio_jobs::catalog) fn stage_inherited(
        &self,
        job: &str,
        old: Uuid,
        new: Uuid,
        source: &crate::asset_studio_jobs::assembly::Source,
        operation: Uuid,
    ) -> R<(ModuleCopy, CopyFile)> {
        if old == new
            || self.0.iter().any(|r| {
                r.item_id == new
                    || (r.item_id == old
                        && r.lineage_sha256 == source.lineage
                        && r.status == Status::Pending)
            })
        {
            return Err("Review the source Module's pending model before copying it.".into());
        }
        let base = self
            .0
            .iter()
            .find(|r| {
                r.item_id == old
                    && r.id == source.candidate
                    && r.id == source.artifact
                    && r.status == Status::Accepted
                    && r.active
                    && r.review.is_some()
                    && r.inherited_from.is_none()
                    && r.sha256 == source.sha256
                    && r.bytes == source.bytes
                    && r.lineage_sha256 == source.lineage
                    && r.path(job) == source.relative
            })
            .ok_or("Only the exact current independently accepted Module can be copied.")?;
        let id = Uuid::new_v4();
        if self.0.iter().any(|r| r.id == id) {
            return Err("Cannot reserve a fresh Module model identity.".into());
        }
        let file = CopyFile {
            from: base.path(job),
            to: storage_path(job, new, id),
            bytes: base.bytes,
            sha256: base.sha256.clone(),
        };
        Ok((
            ModuleCopy {
                base: base.clone(),
                id,
                item: new,
                operation,
            },
            file,
        ))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, job: &str, workflow: &str, generation: u64) -> bool {
        let (mut earlier, mut pending, mut active) = (
            BTreeMap::<Uuid, &Record>::new(),
            HashSet::new(),
            HashSet::new(),
        );
        self.0.iter().all(|r| {
            !r.id.is_nil()
                && !r.item_id.is_nil()
                && match r.status {
                    Status::Pending => {
                        !r.active
                            && r.review.is_none()
                            && r.inherited_from.is_none()
                            && pending.insert((r.item_id, &r.lineage_sha256))
                    }
                    Status::Rejected => {
                        !r.active && r.review.is_some() && r.inherited_from.is_none()
                    }
                    Status::Accepted => {
                        (match (&r.review, &r.inherited_from) {
                            (Some(_), None) => true,
                            (None, Some(link)) => {
                                r.correction.is_none()
                                    && !link.operation_id.is_nil()
                                    && !link.source_candidate_id.is_nil()
                                    && link.source_candidate_id != r.id
                            }
                            _ => false,
                        }) && (!r.active || active.insert(r.item_id))
                    }
                }
                && valid_text(&r.name, 160, false)
                && (1..=MAX_BYTES).contains(&r.bytes)
                && digest(&r.lineage_sha256)
                && digest(&r.sha256)
                && r.correction.as_ref().is_none_or(|proof| {
                    proof.valid(job, workflow, generation, r)
                        && earlier
                            .get(&proof.parent)
                            .is_some_and(|parent| proof.matches(parent, r))
                })
                && earlier.insert(r.id, r).is_none()
        })
    }

    pub(crate) fn backup_files(&self, root: &Path, job: &str) -> R<Vec<(PathBuf, String)>> {
        self.0
            .iter()
            .map(|r| {
                r.verify(root, job)?;
                Ok((r.path(job), r.sha256.clone()))
            })
            .collect()
    }

    pub(in crate::asset_studio_jobs) fn assembly_source(
        &self,
        root: &Path,
        job: &str,
        item: Uuid,
        lineage: &str,
    ) -> R<crate::asset_studio_jobs::assembly::Source> {
        let same_input = |r: &&Record| r.item_id == item && r.lineage_sha256 == lineage;
        if self
            .0
            .iter()
            .filter(same_input)
            .any(|r| r.status == Status::Pending)
        {
            return Err("Review the pending module in Geometry.".into());
        }
        let row = self
            .0
            .iter()
            .filter(same_input)
            .find(|r| r.active && r.status == Status::Accepted)
            .ok_or("Accept a module model for the current Geometry references.")?;
        row.verify(root, job)
            .map_err(|_| "The exact accepted module GLB is missing or damaged.")?;
        Ok(crate::asset_studio_jobs::assembly::Source {
            relative: row.path(job),
            candidate: row.id,
            artifact: row.id,
            lineage: row.lineage_sha256.clone(),
            sha256: row.sha256.clone(),
            bytes: row.bytes,
            foliage: None,
        })
    }
}

pub(in crate::asset_studio_jobs::catalog) struct ModuleCopy {
    base: Record,
    id: Uuid,
    item: Uuid,
    operation: Uuid,
}

impl ModuleCopy {
    pub(in crate::asset_studio_jobs::catalog) fn install(
        self,
        records: &mut Records,
        lineage: String,
    ) -> R<Pair> {
        if !digest(&lineage)
            || self.base.lineage_sha256 == lineage
            || !records.0.contains(&self.base)
            || records
                .0
                .iter()
                .any(|r| r.id == self.id || r.item_id == self.item)
        {
            return Err("The copied Module could not be bound to its new verified views.".into());
        }
        let mut child = self.base.clone();
        child.id = self.id;
        child.item_id = self.item;
        child.lineage_sha256 = lineage;
        child.review = None;
        child.correction = None;
        child.inherited_from = Some(Inheritance {
            operation_id: self.operation,
            source_candidate_id: self.base.id,
        });
        let pair = Pair {
            original: self.base.evidence(),
            copy: child.evidence(),
        };
        records.0.push(child);
        Ok(pair)
    }
}

fn guarded_inputs(
    root: &Path,
    project: &str,
    draft: &Draft,
    export: Option<Uuid>,
) -> R<(Uuid, BTreeMap<Uuid, String>)> {
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before returning a module.".into());
    }
    photo_export::module_inputs(root, project, draft, export)
}

pub(crate) fn rows(root: &Path, project: &str, draft: &Draft) -> R<Vec<Row>> {
    let _scope = request::lock_expected(root, project, draft)?;
    view_rows(root, project, draft)
}

pub(crate) fn linked_rows(root: &Path, project: &str, draft: &Draft) -> R<Vec<Row>> {
    request::check_expected_read(root, project, draft)?;
    let result = view_rows(root, project, draft)?;
    request::check_expected_read(root, project, draft)?;
    Ok(result)
}

fn view_rows(root: &Path, project: &str, draft: &Draft) -> R<Vec<Row>> {
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before reviewing a module.".into());
    }
    let (export, lineages) = photo_export::module_review_inputs(root, project, draft, None)
        .or_else(|_| {
            photo_export::current_module_lineages(root, project, draft).map(|refs| (None, refs))
        })
        .unwrap_or_default();
    // Display and preview use source lineage, not disposable export receipts.
    // Only the import path also requires a current, fully verified package.
    let mut rows = Vec::new();
    for item in retained_items(draft)
        .iter()
        .filter(|item| item.route == Route::Module)
    {
        let id = item.id.ok_or("Missing module identity.")?;
        let item_rows: Vec<_> = draft
            .module_returns
            .0
            .iter()
            .filter(|r| r.item_id == id)
            .collect();
        let lineage = lineages.get(&id);
        let pending = lineage.and_then(|l| {
            item_rows
                .iter()
                .find(|r| r.status == Status::Pending && &r.lineage_sha256 == l)
        });
        let accepted = lineage.and_then(|l| {
            item_rows
                .iter()
                .find(|r| r.active && &r.lineage_sha256 == l)
        });
        let rejected = item_rows
            .iter()
            .filter(|r| r.status == Status::Rejected)
            .count();
        let damaged = pending.is_some_and(|r| {
            r.verify(root, &draft.id).is_err() || workbench::check_parent(root, draft, r).is_err()
        });
        let accepted_damaged = accepted.is_some_and(|r| r.verify(root, &draft.id).is_err());
        let binding = if pending.is_none() {
            export.zip(lineage).map(|(export, lineage)| Binding {
                item: id,
                export,
                lineage: lineage.clone(),
            })
        } else {
            None
        };
        rows.push(Row {
            name: item.name.clone(),
            binding,
            pending_name: pending.map(|r| r.name.clone()),
            review: pending.filter(|_| !damaged).map(|r| r.key()),
            accepted_name: accepted.map(|r| r.name.clone()),
            accepted_damaged,
            accepted_inherited: accepted.is_some_and(|r| r.inherited_from.is_some()),
            workbench: accepted
                .filter(|_| pending.is_none() && !accepted_damaged)
                .map(|r| workbench::Key::of(r)),
            pending_correction: pending.is_some_and(|r| r.correction.is_some()),
            rejected,
            earlier: item_rows.len()
                - rejected
                - usize::from(pending.is_some())
                - usize::from(accepted.is_some()),
            damaged,
        });
    }
    Ok(rows)
}

pub(crate) fn preview(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &ReviewKey,
) -> R<Preview> {
    if expected.stage != Stage::Geometry {
        return Err("Open Geometry before reviewing a module.".into());
    }
    let _scope = request::lock_expected(root, project, expected)?;
    check_review_scope(root, project, expected, shown)?;
    let record = pending_record(expected, shown)?;
    workbench::check_parent(root, expected, record)?;
    let item = retained_items(expected)
        .iter()
        .find(|item| item.id == Some(record.item_id) && item.route == Route::Module)
        .ok_or("The shown module is no longer in the accepted catalog.")?;
    let path = record.path(&expected.id);
    let stream = projects::open_regular_member(root, &path)?;
    let model = crate::glb::load_sized_verified_stream(
        record.name.clone().into(),
        stream,
        record.bytes,
        &record.sha256,
    )?;
    sealed_review(root, project, expected, shown, record)?;
    Ok(Preview {
        name: item.name.clone(),
        model,
    })
}

fn check_review_scope(root: &Path, project: &str, expected: &Draft, shown: &ReviewKey) -> R<()> {
    if expected.stage != Stage::Geometry
        || photo_export::current_module_lineages(root, project, expected)?.get(&shown.item)
            != Some(&shown.lineage)
        || !Book::load(root)?.drafts.contains(expected)
    {
        return Err("The module or its accepted references changed. Reopen Geometry.".into());
    }
    check_project(root, project)
}

fn pending_record<'a>(draft: &'a Draft, shown: &ReviewKey) -> R<&'a Record> {
    draft
        .module_returns
        .0
        .iter()
        .find(|r| r.status == Status::Pending && r.key() == *shown)
        .ok_or_else(|| "The shown pending module changed. Reopen Geometry.".into())
}

fn sealed_review(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &ReviewKey,
    record: &Record,
) -> R<Option<projects::DeliveryReads>> {
    let prove = || {
        check_review_scope(root, project, expected, shown)?;
        workbench::check_parent(root, expected, record)?;
        record.verify(root, &expected.id)
    };
    if shown.is_correction() {
        projects::capture_project_reads(root, prove).map(|(_, reads)| Some(reads))
    } else {
        prove().map(|_| None)
    }
}

pub(crate) fn review_pending(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &ReviewKey,
    decision: Decision,
) -> R<Draft> {
    let mut scope = request::lock_expected(root, project, expected)?;
    check_review_scope(root, project, expected, shown)?;
    let draft = scope.draft_mut();
    let record = pending_record(draft, shown)?;
    workbench::check_parent(root, draft, record)?;
    record.verify(root, &draft.id)?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let receipt = HumanReview {
        reviewed_at_unix_ms: u64::try_from(at.as_millis()).map_err(|e| e.to_string())?,
        reviewed_by: Reviewer::Human,
    };
    let reads = sealed_review(root, project, expected, shown, record)?;
    for r in &mut draft.module_returns.0 {
        if r.key() == *shown {
            r.status = match decision {
                Decision::Accept => Status::Accepted,
                Decision::Reject => Status::Rejected,
            };
            r.active = matches!(decision, Decision::Accept);
            r.review = Some(receipt.clone());
        } else if r.item_id == shown.item && matches!(decision, Decision::Accept) {
            r.active = false;
        }
    }
    let saved = draft.clone();
    if let Some(reads) = reads {
        reads
            .recheck(root)
            .map_err(|_| "The Module or its exact approved inputs changed. Reopen Geometry.")?;
    }
    scope.save(root, project)?;
    Ok(saved)
}

fn snapshot(path: &Path) -> R<(String, String, crate::glb::Scene)> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Choose one local GLB.")?;
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("glb"))
    {
        return Err(
            "Choose one self-contained GLB file; other formats aren't available here yet.".into(),
        );
    }
    let parent = projects::directory(path.parent().ok_or("Missing GLB folder.")?)?;
    let file = projects::open_regular_member(&parent, Path::new(name))?;
    let bytes = file.metadata().map_err(|e| e.to_string())?.len();
    if !(1..=MAX_BYTES).contains(&bytes) {
        return Err("Choose a nonempty GLB under 384 MiB.".into());
    }
    let mut original = Vec::new();
    let (_, hash) = projects::stream(file, &mut original, bytes)?;
    let stored_name: String = name.chars().filter(|c| !c.is_control()).take(160).collect();
    let stored_name = stored_name.trim().to_owned();
    if !valid_text(&stored_name, 160, false) {
        return Err("The selected GLB has an invalid filename.".into());
    }
    let scene = crate::glb::parse_staged_bytes(stored_name.clone().into(), original)?;
    if scene.triangles == 0 {
        return Err("The GLB contains no visible triangle geometry.".into());
    }
    Ok((stored_name, hash, scene))
}

impl Binding {
    fn check(&self, root: &Path, project: &str, draft: &Draft) -> R<()> {
        let (_, bindings) = guarded_inputs(root, project, draft, Some(self.export))?;
        if bindings.get(&self.item) != Some(&self.lineage) {
            return Err(
                "The selected module or its accepted references changed. Reopen Geometry.".into(),
            );
        }
        Ok(())
    }
}

pub(crate) fn import(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Binding,
    file: &Path,
) -> R<(Draft, bool)> {
    if file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("fbx")) {
        return registration::import_local_fbx(root, project, expected, shown, file);
    }
    if file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("obj")) {
        return registration::import_local_obj(root, project, expected, shown, file);
    }
    if file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
        return registration::import_local_zip(root, project, expected, shown, file);
    }
    let mut scope = request::lock_expected(root, project, expected)?;
    shown.check(root, project, scope.draft_mut())?;
    let (name, sha256, scene) = snapshot(file)?;
    let draft = scope.draft_mut();
    shown.check(root, project, draft)?;
    let existing = |r: &&Record| r.item_id == shown.item && r.lineage_sha256 == shown.lineage;
    if let Some(prior) = draft
        .module_returns
        .0
        .iter()
        .filter(existing)
        .find(|r| r.status != Status::Rejected && r.sha256 == sha256)
    {
        prior.verify(root, &draft.id)?;
        return Ok((draft.clone(), false));
    }
    if draft
        .module_returns
        .0
        .iter()
        .filter(existing)
        .any(|r| r.status == Status::Pending)
    {
        return Err("This module already has a current model waiting for review.".into());
    }
    save_pending(
        root,
        project,
        scope,
        expected,
        PendingAdmission::Photo(shown),
        (name, sha256, scene),
        |_| Ok(()),
    )
    .map(|(draft, _)| (draft, true))
}

// The same review queue has two closed admission proofs. A photo return
// cannot claim to be an audited working copy or bypass its verified export.
enum PendingAdmission<'a> {
    Photo(&'a Binding),
    Correction(
        &'a workbench::Key,
        crate::production::ModulePositionProof,
        String,
    ),
}

impl PendingAdmission<'_> {
    fn target(&self) -> (Uuid, &str) {
        match self {
            Self::Photo(p) => (p.item, &p.lineage),
            Self::Correction(p, _, _) => (p.item, &p.lineage),
        }
    }

    fn check(&self, root: &Path, project: &str, draft: &Draft) -> R<()> {
        match self {
            Self::Photo(p) => p.check(root, project, draft),
            Self::Correction(p, _, _) => p.current_parent(root, project, draft).map(|_| ()),
        }
    }
}

fn save_pending(
    root: &Path,
    project: &str,
    scope: request::Scope,
    expected: &Draft,
    admission: PendingAdmission<'_>,
    model: (String, String, crate::glb::Scene),
    recheck_source: impl FnOnce(&Book) -> R<()>,
) -> R<(Draft, Uuid)> {
    save_pending_and_source(root, project, scope, expected, admission, model, recheck_source, |_| {})
}

fn save_pending_and_source(
    root: &Path,
    project: &str,
    mut scope: request::Scope,
    expected: &Draft,
    admission: PendingAdmission<'_>,
    (name, sha256, scene): (String, String, crate::glb::Scene),
    recheck_source: impl FnOnce(&Book) -> R<()>,
    register_source: impl FnOnce(&mut Book),
) -> R<(Draft, Uuid)> {
    let id = Uuid::new_v4();
    let (item_id, lineage) = admission.target();
    let mut record = Record {
        id,
        item_id,
        lineage_sha256: lineage.into(),
        name,
        sha256,
        bytes: scene.bytes.len() as u64,
        status: Status::Pending,
        review: None,
        active: false,
        correction: None,
        inherited_from: None,
    };
    if let PendingAdmission::Correction(key, proof, note) = &admission {
        record.correction = Some(workbench::Receipt::new(
            expected,
            &record,
            key,
            proof.clone(),
            note.clone(),
        )?);
    }
    let path = record.path(&expected.id);
    candidate::with_candidate_file(root, &path, &scene.bytes, || {
        let draft = scope.draft_mut();
        let prove = || {
            record.verify(root, &draft.id)?;
            admission.check(root, project, draft)?;
            let disk = Book::load(root)?;
            if !disk.drafts.contains(expected) {
                return Err("The job changed during import. Nothing was registered.".into());
            }
            Ok(disk)
        };
        let (disk, reads) = if matches!(&admission, PendingAdmission::Correction(..)) {
            let (disk, reads) = projects::capture_project_reads(root, prove)?;
            (disk, Some(reads))
        } else {
            (prove()?, None)
        };
        recheck_source(&disk)?;
        draft.module_returns.0.push(record);
        if !draft
            .module_returns
            .valid(&draft.id, &draft.workflow_id, draft.lifecycle_generation)
        {
            return Err("The Module return did not match the saved ownership history.".into());
        }
        let saved = draft.clone();
        if let Some(reads) = reads {
            reads
                .recheck(root)
                .map_err(|_| "The Module or its exact approved inputs changed. Reopen Geometry.")?;
        }
        register_source(scope.book_mut());
        scope.save(root, project)?;
        Ok((saved, id))
    })
}
