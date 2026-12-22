//! Completed inventory operation for one exact human-accepted shared model.
//! The atomic Book links immutable evidence; no Draft or candidate is changed.
use super::{super::super::candidate, *};
use crate::production::{
    Inventory, MAX_INVENTORY_BYTES, MAX_SHARED_COMPONENTS, MAX_SHARED_INVENTORY_FACES,
    component_id_valid, inventory_shared_model,
};
mod guide;
pub(crate) use guide::{GUIDE_STORE, GuideOperations, GuideRequest, run_guide, GuideDecision, GuidePreview, GuideReviewTarget, decide_guide, guide_review_targets, preview_guide};
mod inspection;
mod mapping_request;
mod partition;
pub(crate) use inspection::{
    INSPECTION_STORE, InspectRequest, InspectionOperations, run_inspection,
};
pub(crate) use mapping_request::{MappingRequest, desktop_mapping_request};
pub(in crate::asset_studio_jobs) use partition::assembly_materials;
#[cfg(test)]
pub(crate) use partition::check_texture_handoff_current;
pub(crate) use partition::{map_prop_material, MaterialMapRequest};
pub(crate) use partition::{
    CheckedTextureFolder, TextureHandoffSummary, desktop_texture_handoff_latest,
    desktop_texture_handoff_open, desktop_texture_handoff_prepare,
};
pub(crate) use partition::{LocalMaterialResult, MaterialIntakeKey, intake_local_material};
pub(crate) use partition::{
    MATERIAL_RETURNS_STORE, MATERIAL_SOURCES_STORE, MaterialPreviewRetryRequest, retry_material_preview_mcp, MaterialEditorRequest, MaterialEditorOffer, ConfirmedMaterialEditor, verify_material_editor_offer, MaterialEditContextRequest, MaterialEditBeginRequest, MaterialEditAuditRequest, audit_material_edit_mcp, submit_material_edit_mcp, material_edit_context_mcp, begin_material_edit_mcp, MaterialRegisterRequest, MaterialReviewKey,
    MaterialReviewRow, MaterialSubmitRequest, PARTITION_STORE, PartitionOperations,
    PartitionRequest, PartitionReviewKey, PartitionReviewRow, SharedGeometryReturns,
    SharedMaterialReturns, SharedMaterialSources, TEXTURE_HANDOFF_STORE, TextureHandoffRecords,
    TextureHandoffRequest, material_review_rows, partition_review_rows, prepare_texture_handoff,
    preview_partition_prop, preview_prop_material, register_prop_material, review_partition_prop,
    review_prop_material, run_partition, submit_prop_material, texture_handoff_asset_name,
};

pub(crate) const STORE: &str = "asset-studio-shared-inventories";
const MAX_OPERATIONS: usize = 1000;

#[derive(Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pin {
    job_id: String,
    workflow_id: String,
    shared_source_id: Uuid,
    artifact_id: Uuid,
    source_sha256: String,
    sheet_artifact_id: Uuid,
    sheet_sha256: String,
    sheet_map_sha256: String,
    sheet_input_fingerprint: String,
    human_review: HumanReview,
    source_verification: SharedModelAudit,
}

impl Pin {
    fn for_accepted(draft: &Draft, row: &Pending) -> Option<Self> {
        if row.status != ReturnStatus::Accepted {
            return None;
        }
        Some(Self {
            job_id: draft.id.clone(),
            workflow_id: draft.workflow_id.clone(),
            shared_source_id: row.id,
            artifact_id: row.artifact_id,
            source_sha256: row.sha256.clone(),
            sheet_artifact_id: row.sheet.artifact_id,
            sheet_sha256: row.sheet.hash.clone(),
            sheet_map_sha256: row.sheet.map_sha256.clone(),
            sheet_input_fingerprint: row.sheet.input_fingerprint.clone(),
            human_review: row.review.clone()?,
            source_verification: row.verification.clone(),
        })
    }
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct InventoryOperations(Vec<Operation>);

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Operation {
    operation_id: Uuid,
    binding: Pin,
    report_sha256: String,
    receipt_sha256: String,
    receipt_bytes: u64,
    component_count: usize,
}

// The record and the receipt independently pin the whole reviewed source,
// including the map hash and the original verification + human decision.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReceiptFile {
    schema_version: u8,
    mode: InventoryMode,
    operation_id: Uuid,
    binding: Pin,
    report_sha256: String,
    inventory: Inventory,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InventoryMode {
    Inventory,
}

impl InventoryOperations {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, drafts: &[&Draft]) -> bool {
        let mut ids = HashSet::new();
        self.0.len() <= MAX_OPERATIONS
            && self.0.iter().all(|op| {
                !op.operation_id.is_nil()
                    && ids.insert(op.operation_id)
                    && op.operation_id != op.binding.shared_source_id
                    && op.operation_id != op.binding.artifact_id
                    && op.operation_id != op.binding.sheet_artifact_id
                    && valid_digest(&op.receipt_sha256)
                    && valid_digest(&op.report_sha256)
                    && (1..=MAX_INVENTORY_BYTES).contains(&op.receipt_bytes)
                    && (1..=MAX_SHARED_COMPONENTS).contains(&op.component_count)
                    && drafts.iter().any(|draft| {
                        draft.id == op.binding.job_id
                            && draft.shared_sources.0.iter().any(|row| {
                                row.id == op.binding.shared_source_id
                                    && Pin::for_accepted(draft, row).as_ref() == Some(&op.binding)
                            })
                    })
            })
    }

    fn find(&self, job: &str, id: Uuid) -> Option<&Operation> {
        self.0
            .iter()
            .find(|op| op.binding.job_id == job && op.operation_id == id)
    }

    pub(crate) fn backup_files(&self, root: &Path) -> R<Vec<(PathBuf, String)>> {
        self.0
            .iter()
            .map(|op| {
                op.read(root)?;
                Ok((op.path(), op.receipt_sha256.clone()))
            })
            .collect()
    }
}

impl Operation {
    fn path(&self) -> PathBuf {
        Path::new(STORE)
            .join(&self.binding.job_id)
            .join(format!("{}.json", self.operation_id))
    }

    fn read(&self, root: &Path) -> R<ReceiptFile> {
        let file = projects::open_regular_member(root, &self.path())
            .map_err(|_| "Cannot open the exact shared inventory receipt.")?;
        if !(1..=MAX_INVENTORY_BYTES).contains(&self.receipt_bytes) {
            return Err("The saved shared inventory is outside its byte limit.".into());
        }
        let mut bytes = Vec::new();
        let (_, actual) = projects::stream(file, &mut bytes, self.receipt_bytes)
            .map_err(|_| "The shared inventory receipt failed verification.")?;
        if actual != self.receipt_sha256 {
            return Err("The shared inventory receipt failed verification.".into());
        }
        let receipt: ReceiptFile =
            serde_json::from_slice(&bytes).map_err(|_| "Malformed shared inventory receipt.")?;
        if receipt.schema_version != 1
            || receipt.operation_id != self.operation_id
            || receipt.binding != self.binding
            || receipt.report_sha256 != self.report_sha256
            || receipt.inventory.count() != self.component_count
        {
            return Err("The shared inventory receipt does not match its operation.".into());
        }
        receipt.inventory.validate(
            &self.binding.source_sha256,
            &self.binding.source_verification,
        )?;
        Ok(receipt)
    }
}

fn accepted_source<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    shared_id: Uuid,
) -> R<(&'a Model, Pin)> {
    let row = draft
        .shared_sources
        .0
        .iter()
        .find(|row| row.id == shared_id && row.status == ReturnStatus::Accepted)
        .ok_or("Choose an exact human-accepted shared model for this job.")?;
    let (model, sheet) = selected(
        root,
        project,
        book,
        draft,
        row.sheet.artifact_id,
        row.artifact_id,
    )?;
    if sheet != row.sheet || model.sha256 != row.sha256 {
        return Err("The human-reviewed shared model or its accepted sheet changed.".into());
    }
    let pin =
        Pin::for_accepted(draft, row).ok_or("The shared model has no human review receipt.")?;
    Ok((model, pin))
}

fn scoped_inputs<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    shared: Uuid,
    inventory: Uuid,
) -> R<(&'a Model, &'a Operation)> {
    let op = book
        .shared_inventories
        .find(&draft.id, inventory)
        .filter(|op| op.binding.shared_source_id == shared)
        .ok_or("The completed inventory does not belong to this exact shared source and job.")?;
    let (model, pin) = accepted_source(root, project, book, draft, shared)?;
    if pin != op.binding {
        return Err("The inventory's human-reviewed source is no longer current.".into());
    }
    Ok((model, op))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct InventoryRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: InventoryMode,
    shared_source_id: String,
}

pub(crate) fn run_inventory(root: &Path, project: &str, request: InventoryRequest) -> R<Value> {
    if request.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let shared_id = exact_uuid(&request.shared_source_id)?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &request.id, request.expected_revision)?;
    if book.shared_inventories.0.len() >= MAX_OPERATIONS {
        return Err("This project reached its shared inventory history limit.".into());
    }
    let (model, pin) = accepted_source(root, project, &book, draft, shared_id)?;
    // Only the owned GLB's verified scratch copy is read by Blender. No
    // project lock spans the subprocess or is created on early refusal.
    let (inventory, raw_sha) = inventory_shared_model(
        model.open(root)?,
        model.bytes,
        &model.sha256,
        &pin.source_verification,
    )?;
    let (mesh_count, face_count) = inventory.dimensions();
    let count = inventory.count();
    let operation = Uuid::new_v4();
    let receipt = ReceiptFile {
        schema_version: 1,
        mode: request.mode,
        operation_id: operation,
        binding: pin.clone(),
        report_sha256: raw_sha.clone(),
        inventory,
    };
    let bytes =
        serde_json::to_vec(&receipt).map_err(|_| "Cannot encode shared inventory evidence.")?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_INVENTORY_BYTES {
        return Err("The shared inventory evidence exceeds its byte limit.".into());
    }
    let receipt_sha = format!("{:x}", Sha256::digest(&bytes));

    let (_lease, mut current, fresh) =
        lock_geometry(root, project, &request.id, request.expected_revision)?;
    let (reopened, fresh_pin) = accepted_source(root, project, &current, &fresh, shared_id)?;
    if fresh != *draft || reopened != model || fresh_pin != pin {
        return Err("The reviewed source changed during inventory. Reopen Geometry.".into());
    }
    reopened
        .verify(root)
        .map_err(|_| "The registered shared GLB changed during inventory.")?;
    check_project(root, project)?;
    if Book::load(root)? != current {
        return Err(
            "The shared job index changed during inventory. Retry with fresh scope.".into(),
        );
    }
    let previous_index =
        serde_json::to_vec(&current).map_err(|_| "Cannot pin the shared inventory index.")?;
    let row = Operation {
        operation_id: operation,
        binding: pin,
        report_sha256: raw_sha.clone(),
        receipt_sha256: receipt_sha.clone(),
        receipt_bytes: bytes.len() as u64,
        component_count: count,
    };
    let path = row.path();
    if projects::checked(root, &path)?.is_some() {
        return Err("The new shared inventory receipt already exists.".into());
    }
    current.shared_inventories.0.push(row);
    if !current
        .shared_inventories
        .valid(&current.owned_drafts().collect::<Vec<_>>())
    {
        return Err("Cannot register an invalid or over-limit shared inventory operation.".into());
    }
    current.check_size()?;
    candidate::with_candidate_file(root, &path, &bytes, || {
        current
            .shared_inventories
            .find(&request.id, operation)
            .ok_or("Cannot link this exact shared inventory.")?
            .read(root)?;
        check_project(root, project)?;
        let latest = Book::load(root)?;
        if serde_json::to_vec(&latest).map_err(err)? != previous_index {
            return Err("The shared job index changed before publishing inventory.".into());
        }
        let before_commit = geometry(&latest, project, &request.id, request.expected_revision)?;
        let (source, latest_pin) =
            accepted_source(root, project, &latest, before_commit, shared_id)?;
        if before_commit != draft || source != model || latest_pin != receipt.binding {
            return Err("The reviewed source changed before publishing inventory.".into());
        }
        source.verify(root)?;
        current.save(root)
    })
    .map_err(|_| "Cannot publish the checked shared inventory evidence.")?;
    Ok(json!({
        "projectId":project,"jobId":request.id,"operationId":operation,"mode":"inventory",
        "sharedSourceId":shared_id,"workflowRevision":request.expected_revision,
        "componentCount":count,"meshCount":mesh_count,"faceCount":face_count,
        "reportSha256":raw_sha,"receiptSha256":receipt_sha,"checkpointId":null,"outputs":[],
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ComponentPage {
    project_id: String,
    id: String,
    expected_revision: u64,
    operation_id: String,
    offset: Option<usize>,
    limit: Option<usize>,
    component_id: Option<String>,
    face_offset: Option<usize>,
    face_limit: Option<usize>,
}

pub(crate) fn components_list(root: &Path, project: &str, request: ComponentPage) -> R<Value> {
    if request.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let operation_id = exact_uuid(&request.operation_id)?;
    let exact = request.component_id.as_deref();
    let offset = request.offset.unwrap_or(0);
    let limit = request.limit.unwrap_or(50);
    let face_offset = request.face_offset.unwrap_or(0);
    let face_limit = request.face_limit.unwrap_or(100);
    if offset > MAX_SHARED_COMPONENTS
        || !(1..=100).contains(&limit)
        || face_offset > MAX_SHARED_INVENTORY_FACES
        || !(1..=1000).contains(&face_limit)
        || exact.is_some_and(|id| !component_id_valid(id))
        || (exact.is_none() && (request.face_offset.is_some() || request.face_limit.is_some()))
    {
        return Err(
            "Use bounded inventory pages and an exact component ID for face indices.".into(),
        );
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &request.id, request.expected_revision)?;
    let op = book
        .shared_inventories
        .find(&draft.id, operation_id)
        .ok_or("The completed shared inventory does not belong to this job.")?;
    let (model, pin) = accepted_source(root, project, &book, draft, op.binding.shared_source_id)?;
    if pin != op.binding {
        return Err("The inventory's human-reviewed source is no longer current.".into());
    }
    model
        .verify(root)
        .map_err(|_| "The inventory's registered shared GLB failed verification.")?;
    let receipt = op.read(root)?;
    let (total, rows) = receipt
        .inventory
        .page(exact, offset, limit, face_offset, face_limit)?;
    check_project(root, project)?;
    let latest = Book::load(root)?;
    let fresh = geometry(&latest, project, &request.id, request.expected_revision)?;
    if fresh != draft || latest.shared_inventories.find(&draft.id, operation_id) != Some(op) {
        return Err("The shared inventory scope changed. Read asset_job_get again.".into());
    }
    Ok(json!({"operationId":operation_id,"total":total,"offset":offset,"components":rows}))
}

#[cfg(test)]
pub(crate) use partition::test_material_batch_with_publication_guard;
