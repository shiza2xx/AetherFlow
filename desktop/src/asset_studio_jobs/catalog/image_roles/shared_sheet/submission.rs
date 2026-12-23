//! Verified whole-sheet returns. Submission never approves, and only the
//! native human review can decide; neither operation affects module slots.
use super::{
    super::model_inbox::{LocalGlb, exact_uuid, geometry, lock_geometry},
    registration::{Model, register_local, register_local_fbx, register_local_obj, register_local_zip},
    *,
};
use crate::production::{SharedModelAudit, verify_shared_model};
use std::sync::atomic::{AtomicBool, Ordering};
mod inventory;
pub(crate) use inventory::STORE as INVENTORY_STORE;
pub(in crate::asset_studio_jobs) use inventory::assembly_materials;
#[cfg(test)]
pub(crate) use inventory::check_texture_handoff_current;
pub(crate) use inventory::{map_prop_material, MaterialMapRequest};
pub(crate) use inventory::{
    CheckedTextureFolder, TextureHandoffSummary, desktop_texture_handoff_latest,
    desktop_texture_handoff_open, desktop_texture_handoff_prepare,
};
pub(crate) use inventory::{
    GuideDecision, GuidePreview, GuideReviewTarget, decide_guide, guide_review_targets, preview_guide,
    ComponentPage, GUIDE_STORE, GuideOperations, GuideRequest, INSPECTION_STORE, InspectRequest, InspectionOperations, InventoryOperations,
    InventoryRequest, MATERIAL_RETURNS_STORE, MATERIAL_SOURCES_STORE, MaterialPreviewRetryRequest, retry_material_preview_mcp, MaterialEditorRequest, MaterialEditorOffer, ConfirmedMaterialEditor, verify_material_editor_offer, MaterialEditContextRequest, MaterialEditBeginRequest, MaterialEditAuditRequest, audit_material_edit_mcp, submit_material_edit_mcp, material_edit_context_mcp, begin_material_edit_mcp, MaterialRegisterRequest,
    MaterialReviewKey, MaterialReviewRow, MaterialSubmitRequest, PARTITION_STORE,
    PartitionOperations, PartitionRequest, PartitionReviewKey, PartitionReviewRow,
    SharedGeometryReturns, SharedMaterialReturns, SharedMaterialSources, TEXTURE_HANDOFF_STORE,
    TextureHandoffRecords, TextureHandoffRequest, components_list, material_review_rows,
    partition_review_rows, prepare_texture_handoff, preview_partition_prop, preview_prop_material,
    register_prop_material, review_partition_prop, review_prop_material, run_guide, run_inspection,
    run_inventory, run_partition, submit_prop_material, texture_handoff_asset_name,
};
pub(crate) use inventory::{LocalMaterialResult, MaterialIntakeKey, intake_local_material};
pub(crate) use inventory::{MappingRequest, desktop_mapping_request};

const MAX_SUBMISSIONS: usize = 1000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PendingReturns(Vec<Pending>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pending {
    id: Uuid,
    artifact_id: Uuid,
    sha256: String,
    submitted_at_unix_ms: u64,
    status: ReturnStatus,
    sheet: SheetBinding,
    verification: SharedModelAudit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReturnStatus {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReviewKey {
    pub(crate) id: Uuid,
    pub(crate) status: ReturnStatus,
    revision: u64,
    registered_id: Uuid,
    source_sha256: String,
    sheet_id: Uuid,
    sheet_sha256: String,
    map_sha256: String,
    input_fingerprint: String,
}

pub(crate) struct ReviewRow {
    pub(crate) key: ReviewKey,
    pub(crate) name: String,
    pub(crate) members: usize,
    pub(crate) partitioned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SheetBinding {
    pub(super) artifact_id: Uuid,
    hash: String,
    map_sha256: String,
    input_fingerprint: String,
    members: Vec<Source>,
}

impl SheetBinding {
    pub(super) fn read(root: &Path, project: &str, draft: &Draft, id: Uuid) -> R<Self> {
        if !accepted_current(draft) {
            return Err("Accept the current catalog first.".into());
        }
        let (record, inputs) = request::verified_inputs(root, draft)
            .and_then(|plan| verified_sheet(root, project, draft, plan.as_deref()))
            .map_err(|_| "Choose a current verified accepted shared sheet.")?;
        if record.id != id || record.status != Status::Accepted {
            return Err("Choose a current verified accepted shared sheet.".into());
        }
        Ok(Self {
            artifact_id: record.id,
            hash: record.png.sha256.clone(),
            map_sha256: record.map.sha256.clone(),
            input_fingerprint: record.source_fingerprint.clone(),
            members: inputs.into_iter().map(|input| input.source).collect(),
        })
    }

    fn matches(&self, record: &Record) -> bool {
        record.id == self.artifact_id
            && record.status == Status::Accepted
            && record.png.sha256 == self.hash
            && record.map.sha256 == self.map_sha256
            && record.source_fingerprint == self.input_fingerprint
            && self
                .members
                .first()
                .is_some_and(|m| m.item_id == record.owner_item_id)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SharedIntakeKey(SheetBinding);

impl SharedIntakeKey {
    pub(crate) fn sheet_id(&self) -> Uuid {
        self.0.artifact_id
    }

    pub(crate) fn members(&self) -> usize {
        self.0.members.len()
    }
}

/// Geometry displays the verified intake target even before the first
/// submitted model. No fallback to another sheet or retained history row.
pub(crate) fn desktop_shared_model_intake(
    root: &Path,
    project: &str,
    expected: &Draft,
) -> Option<R<SharedIntakeKey>> {
    if expected.stage != Stage::Geometry
        || !retained_items(expected).iter().any(|item| item.route == Route::SharedProp)
    {
        return None;
    }
    Some((|| {
        check_project(root, project)?;
        let book = Book::load(root)?;
        let draft = geometry(&book, project, &expected.id, revision(expected, project, b"workflow"))?;
        if draft != expected {
            return Err("The shared return changed. Reopen Geometry.".into());
        }
        let sheet = draft.shared_sheets.0.iter().find(|row| row.active && row.status == Status::Accepted)
            .ok_or("Accept a current grouped sheet in Images first.")?;
        let binding = SheetBinding::read(root, project, draft, sheet.id)
            .map_err(|_| "Check the current accepted grouped sheet in Images.")?;
        check_project(root, project)?;
        if !Book::load(root)?.drafts.contains(draft) {
            return Err("The shared return changed. Reopen Geometry.".into());
        }
        Ok(SharedIntakeKey(binding))
    })())
}

pub(crate) enum LocalSharedResult {
    Submitted { draft: Draft, candidate: Uuid, status: ReturnStatus, reused: bool },
    RegisteredOnly { error: String },
}

fn local_note(notice: String) -> String {
    notice.replace("Read asset_job_get again.", "Reopen Geometry before retrying.")
        .replace("from asset_job_shared_sheets.", "in Geometry.")
}

/// Desktop-only source selection. No inbox, wire paths or proxy generation.
pub(crate) fn intake_local_shared_model(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &SharedIntakeKey,
    path: &Path,
    active: &AtomicBool,
) -> R<LocalSharedResult> {
    let running = || {
        if active.load(Ordering::Acquire) { Ok(()) }
        else { Err("The local shared model return was cancelled.".into()) }
    };
    running()?;
    if desktop_shared_model_intake(root, project, expected).transpose().map_err(local_note)?.as_ref()
        != Some(shown)
    {
        return Err("The accepted sheet changed. Reopen Geometry.".into());
    }
    let has_extension = |kind: &str| path.extension().and_then(|ext|ext.to_str())
        .is_some_and(|ext|ext.eq_ignore_ascii_case(kind));
    let original = if has_extension("fbx") {
        register_local_fbx(root, project, expected, &shown.0, path, &running)
    } else if has_extension("obj") {
        register_local_obj(root, project, expected, &shown.0, path, &running)
    } else if has_extension("zip") {
        register_local_zip(root, project, expected, &shown.0, path, &running)
    } else {
        let input = LocalGlb::read(path)?;
        register_local(root, project, expected, &shown.0, &input, &running)
    }.map_err(local_note)?;
    let submitted = submit_exact(root, project, SubmitTarget {
        job: &expected.id,
        revision: revision(expected, project, b"workflow"),
        sheet: shown.sheet_id(),
        artifact: original.id(),
    }, Some(&shown.0), running);
    Ok(match submitted {
        Ok(result) => LocalSharedResult::Submitted {
            draft: result.draft, candidate: result.row.id, status: result.row.status, reused: result.duplicate,
        },
        Err(error) => LocalSharedResult::RegisteredOnly { error: local_note(error) },
    })
}

impl Pending {
    fn key(&self, revision: u64) -> ReviewKey {
        ReviewKey {
            id: self.id,
            status: self.status,
            revision,
            registered_id: self.artifact_id,
            source_sha256: self.sha256.clone(),
            sheet_id: self.sheet.artifact_id,
            sheet_sha256: self.sheet.hash.clone(),
            map_sha256: self.sheet.map_sha256.clone(),
            input_fingerprint: self.sheet.input_fingerprint.clone(),
        }
    }

    fn summary(&self) -> Value {
        json!({
            "id":self.id,"artifactId":self.artifact_id,"sha256":self.sha256,
            "sheetArtifactId":self.sheet.artifact_id,"sheetHash":self.sheet.hash,
            "sheetInputFingerprint":self.sheet.input_fingerprint,
            "memberCount":self.sheet.members.len(),"status":self.status,
            "verification":self.verification,
        })
    }
}

impl PendingReturns {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn summary(&self) -> Vec<Value> {
        self.0.iter().map(Pending::summary).collect()
    }

    pub(super) fn valid(&self, draft: &Draft, models: &Models, ids: &mut HashSet<Uuid>) -> bool {
        if self.0.len() > MAX_SUBMISSIONS {
            return false;
        }
        let mut intents = HashSet::new();
        self.0.iter().all(|p| {
            let sheet = &p.sheet;
            !p.id.is_nil()
                && p.id != sheet.artifact_id
                && ids.insert(p.id)
                && (p.status == ReturnStatus::Rejected
                    || intents.insert((sheet.artifact_id, p.artifact_id, &p.sha256)))
                && match p.status {
                    ReturnStatus::Pending => p.review.is_none(),
                    ReturnStatus::Accepted | ReturnStatus::Rejected => p
                        .review
                        .as_ref()
                        .is_some_and(|proof| proof.reviewed_at_unix_ms > 0),
                }
                && p.submitted_at_unix_ms > 0
                && valid_digest(&p.sha256)
                && p.verification.valid()
                && validate_sources(sheet.members.iter()).is_ok()
                && fingerprint(&draft.id, &draft.workflow_id, sheet.members.iter())
                    .is_ok_and(|hash| hash == sheet.input_fingerprint)
                && draft.shared_sheets.0.iter().any(|record| {
                    sheet.matches(record)
                        && models
                            .get(&draft.id, p.artifact_id)
                            .is_some_and(|model| model.sha256 == p.sha256 && model.matches(record))
                })
        })
    }

    fn matching(&self, sheet: &SheetBinding, model: &Model) -> Option<&Pending> {
        self.0.iter().find(|p| {
            p.status != ReturnStatus::Rejected && p.sheet == *sheet && p.artifact_id == model.id() && p.sha256 == model.sha256
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Submit {
    project_id: String,
    id: String,
    expected_revision: u64,
    sheet_artifact_id: String,
    artifact_id: String,
}

fn selected<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    sheet_id: Uuid,
    model_id: Uuid,
) -> R<(&'a Model, SheetBinding)> {
    let model = book
        .shared_model_sources
        .get(&draft.id, model_id)
        .ok_or("Choose a shared GLB registered directly to this job.")?;
    let sheet = SheetBinding::read(root, project, draft, sheet_id)?;
    if !draft
        .shared_sheets
        .0
        .iter()
        .any(|r| r.active && sheet.matches(r) && model.matches(r))
    {
        return Err("The registered shared model does not match this accepted sheet.".into());
    }
    Ok((model, sheet))
}

// Readers do not start Blender or take a project lease. Display only records
// owned by this exact current sheet; defer full GLB hashing/decoding to its
// native preview so listing a long version history remains cheap.
pub(crate) fn review_rows(root: &Path, project: &str, expected: &Draft) -> R<Vec<ReviewRow>> {
    if expected.stage != Stage::Geometry || expected.shared_sources.is_empty() {
        return Ok(Vec::new());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let expected_revision = revision(expected, project, b"workflow");
    let draft = geometry(&book, project, &expected.id, expected_revision)?;
    if draft != expected {
        return Err("The shared return scope changed. Reopen Geometry.".into());
    }
    let Some(current) = draft.shared_sheets.0.iter().find(|sheet| sheet.active) else {
        return Ok(Vec::new());
    };
    let Ok(binding) = SheetBinding::read(root, project, draft, current.id) else {
        return Ok(Vec::new());
    };
    let rows = draft
        .shared_sources
        .0
        .iter()
        .filter(|row| row.status != ReturnStatus::Rejected && row.sheet == binding)
        .filter_map(|row| {
            let model = book.shared_model_sources.get(&draft.id, row.artifact_id)?;
            if model.sha256 != row.sha256
                || !model.matches(current)
                || model.open(root).ok()?.metadata().ok()?.len() != model.bytes
            {
                return None;
            }
            Some(ReviewRow {
                key: row.key(expected_revision),
                name: model.name().to_owned(),
                members: row.sheet.members.len(),
                partitioned: book.shared_partitions.has_source(&draft.id, row.id),
            })
        })
        .collect();
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(draft) {
        return Err("The shared return scope changed. Reopen Geometry.".into());
    }
    Ok(rows)
}

fn bound_record<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    expected: &Draft,
    shown: &ReviewKey,
) -> R<(&'a Pending, &'a Model)> {
    let draft = geometry(book, project, &expected.id, shown.revision)?;
    if draft != expected || shown.status == ReturnStatus::Rejected {
        return Err("The shared return scope changed. Reopen Geometry.".into());
    }
    let row = draft
        .shared_sources
        .0
        .iter()
        .find(|r| r.key(shown.revision) == *shown)
        .ok_or("The exact shown shared model changed. Reopen Geometry.")?;
    let (model, binding) = selected(
        root,
        project,
        book,
        draft,
        shown.sheet_id,
        shown.registered_id,
    )?;
    if row.sheet != binding || model.sha256 != row.sha256 {
        return Err("The registered shared GLB or its accepted sheet changed.".into());
    }
    Ok((row, model))
}

pub(crate) fn preview_source(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &ReviewKey,
) -> R<(String, crate::glb::Scene)> {
    check_project(root, project)?;
    let loaded = Book::load(root)?;
    let (record, source) = bound_record(root, project, &loaded, expected, shown)?;
    let scene = crate::glb::load_sized_verified_stream(
        source.name().to_owned().into(),
        source.open(root)?,
        source.bytes,
        &source.sha256,
    )
    .map_err(|_| "The registered shared GLB failed preview verification.")?;
    let latest = Book::load(root)?;
    let (reopened, fresh) = bound_record(root, project, &latest, expected, shown)?;
    if reopened != record || fresh != source {
        return Err("The registered shared GLB changed. Reopen Geometry.".into());
    }
    fresh
        .verify(root)
        .map_err(|_| "The registered shared GLB failed preview verification.")?;
    check_project(root, project)?;
    Ok(("Shared prop model".into(), scene))
}

// Native UI only, deliberately not a project MCP tool. The caller's current
// ModelSurface preview gates Accept independently from this storage check.
pub(crate) fn review_source(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &ReviewKey,
    decision: Decision,
) -> R<Draft> {
    if shown.status != ReturnStatus::Pending {
        return Err("Only one exact pending shared model can be reviewed.".into());
    }
    let (_lease, mut book, draft) = lock_geometry(root, project, &expected.id, shown.revision)?;
    let (record, model) = bound_record(root, project, &book, expected, shown)?;
    let id = record.id;
    model
        .verify(root)
        .map_err(|_| "The registered shared GLB failed review verification.")?;
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err("The shared return scope changed. Reopen Geometry.".into());
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .filter(|time| *time != 0)
        .ok_or("Cannot record the shared review time.")?;
    let edited = book
        .drafts
        .iter_mut()
        .find(|entry| entry.id == draft.id)
        .ok_or("The exact job changed. Reopen Geometry.")?;
    let row = edited
        .shared_sources
        .0
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or("The exact shown shared model changed. Reopen Geometry.")?;
    row.status = match decision {
        Decision::Accept => ReturnStatus::Accepted,
        Decision::Reject => ReturnStatus::Rejected,
    };
    row.review = Some(HumanReview {
        reviewed_at_unix_ms: timestamp,
        reviewed_by: Reviewer::Human,
    });
    let result = edited.clone();
    if !book
        .shared_model_sources
        .valid(&book.owned_drafts().collect::<Vec<_>>(), book.module_sources.ids())
    {
        return Err("Could not record the exact shared review decision.".into());
    }
    book.save(root)?;
    Ok(result)
}

pub(crate) fn submit_shared(root: &Path, project: &str, req: Submit) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let result = submit_exact(root, project, SubmitTarget {
        job: &req.id,
        revision: req.expected_revision,
        sheet: exact_uuid(&req.sheet_artifact_id)?,
        artifact: exact_uuid(&req.artifact_id)?,
    }, None, || Ok(()))?;
    Ok(json!({
        "projectId":project,"jobId":result.draft.id,"workflowRevision":revision(&result.draft,project,b"workflow"),
        "source":result.row.summary(),"duplicate":result.duplicate,"reviewApproved":false,"stageAdvanced":false,
    }))
}

struct SubmitTarget<'a> {
    job: &'a str,
    revision: u64,
    sheet: Uuid,
    artifact: Uuid,
}

struct Submitted {
    draft: Draft,
    row: Pending,
    duplicate: bool,
}

fn submit_exact(
    root: &Path,
    project: &str,
    target: SubmitTarget<'_>,
    shown: Option<&SheetBinding>,
    running: impl Fn() -> R<()>,
) -> R<Submitted> {
    running()?;
    let SubmitTarget { job, revision: expected_revision, sheet: sheet_id, artifact: model_id } = target;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, job, expected_revision)?;
    let (model, binding) = selected(root, project, &book, draft, sheet_id, model_id)?;
    if shown.is_some_and(|shown| *shown != binding) {
        return Err("The accepted sheet changed. Reopen Geometry.".into());
    }
    let check = |current: &Book, fresh: &Draft| -> R<()> {
        let (reopened, current_sheet) =
            selected(root, project, current, fresh, sheet_id, model_id)?;
        if fresh != draft || reopened != model || current_sheet != binding {
            return Err(
                "The shared sheet or registered source changed during verification.".into(),
            );
        }
        reopened
            .verify(root)
            .map_err(|_| "The registered shared GLB failed verification.")?;
        check_project(root, project)
    };
    if let Some(previous) = draft.shared_sources.matching(&binding, model) {
        // Replaying a still-current request does not create even a lock file
        // (including on a restored project) or launch Blender again.
        let current = Book::load(root)?;
        let fresh = geometry(&current, project, job, expected_revision)?;
        check(&current, fresh)?;
        running()?;
        return Ok(Submitted { draft: fresh.clone(), row: previous.clone(), duplicate: true });
    }
    if draft.shared_sources.0.len() >= MAX_SUBMISSIONS {
        return Err("This job reached its shared return history limit.".into());
    }

    // The expensive import reads only hash-checked copies in private scratch.
    // No project lease is held across its process lifetime.
    running()?;
    let verification = verify_shared_model(model.open(root)?, model.bytes, &model.sha256)?;
    running()?;
    let (_lease, mut current, fresh) = lock_geometry(root, project, job, expected_revision)?;
    check(&current, &fresh)?;
    if Book::load(root)? != current {
        return Err("The job index changed during shared verification.".into());
    }
    let candidate = Pending {
        id: Uuid::new_v4(),
        artifact_id: model_id,
        sha256: model.sha256.clone(),
        submitted_at_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "Cannot record the shared return time.")?
            .as_millis() as u64,
        status: ReturnStatus::Pending,
        sheet: binding,
        verification,
        review: None,
    };
    let draft = current
        .drafts
        .iter_mut()
        .find(|d| d.id == fresh.id)
        .ok_or("The exact job was closed during shared verification.")?;
    draft.shared_sources.0.push(candidate.clone());
    let saved = draft.clone();
    // No second GLB/report is registered. The same atomic index owns the
    // already managed artifact and the pending, digest-bound evidence.
    if !current
        .shared_model_sources
        .valid(&current.owned_drafts().collect::<Vec<_>>(), current.module_sources.ids())
    {
        return Err("Could not bind the verified model to the accepted sheet.".into());
    }
    running()?;
    current.save(root)?;
    Ok(Submitted { draft: saved, row: candidate, duplicate: false })
}

#[cfg(test)]
pub(crate) use inventory::test_material_batch_with_publication_guard;
