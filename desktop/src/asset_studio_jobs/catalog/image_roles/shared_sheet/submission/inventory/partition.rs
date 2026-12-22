//! One directed face partition of a human-accepted whole shared prop source.
//! A checked package and precisely its assigned geometry rows commit together.
use super::{super::super::ensure_dir, *};
use crate::production::{
    FaceAssignment, MAX_PARTITION_FACES, MAX_PARTITION_TARGETS, PartitionEvidence, PartitionFormat,
    PartitionPlan, exact_partition_files, partition_shared_model,
};
use std::collections::HashMap;
#[path = "partition_material_return.rs"]
mod material_return;
pub(in crate::asset_studio_jobs) use material_return::assembly_materials;
#[path = "partition_prop_review.rs"]
mod prop_review;
pub(super) use prop_review::{PartitionGuidePin, is_partition_geometry, partition_guide_pin};
#[path = "partition_texture_handoff.rs"]
mod texture_handoff;
pub(crate) use material_return::{map_prop_material, MaterialMapRequest};
pub(crate) use material_return::{LocalMaterialResult, MaterialIntakeKey, intake_local_material};
pub(crate) use material_return::{
    MATERIAL_RETURNS_STORE, MATERIAL_SOURCES_STORE, MaterialPreviewRetryRequest, retry_material_preview_mcp, MaterialEditorRequest, MaterialEditorOffer, ConfirmedMaterialEditor, verify_material_editor_offer, MaterialEditContextRequest, MaterialEditBeginRequest, MaterialEditAuditRequest, audit_material_edit_mcp, submit_material_edit_mcp, material_edit_context_mcp, begin_material_edit_mcp, MaterialRegisterRequest, MaterialReviewKey,
    MaterialReviewRow, MaterialSubmitRequest, SharedMaterialReturns, SharedMaterialSources,
    material_review_rows, preview_prop_material, register_prop_material, review_prop_material,
    submit_prop_material,
};
pub(crate) use prop_review::{
    PartitionReviewKey, PartitionReviewRow, partition_review_rows, preview_partition_prop,
    review_partition_prop,
};
#[cfg(test)]
pub(crate) use texture_handoff::check_texture_handoff_current;
pub(crate) use texture_handoff::{
    CheckedTextureFolder, TextureHandoffSummary, desktop_texture_handoff_latest,
    desktop_texture_handoff_open, desktop_texture_handoff_prepare,
};
pub(crate) use texture_handoff::{
    TEXTURE_HANDOFF_STORE, TextureHandoffRecords, TextureHandoffRequest, prepare_texture_handoff,
    texture_handoff_asset_name,
};

pub(crate) const PARTITION_STORE: &str = "asset-studio-shared-partitions";
const RECEIPT: &str = "receipt.json";
const MAX_RECEIPT: u64 = 8 * 1024 * 1024;
const MAX_OPERATIONS: usize = 1000;
const UNSAFE_STORAGE: &str = "Unsafe partition project storage.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct SharedGeometryReturns(Vec<GeometryReturn>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GeometryReturn {
    id: Uuid,
    operation_id: Uuid,
    item_id: Uuid,
    shared_source_id: Uuid,
    sheet_artifact_id: Uuid,
    role: GeometryRole,
    status: ReturnStatus,
    face_count: usize,
    fbx_sha256: String,
    glb_sha256: String,
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum GeometryRole {
    Geometry,
}

impl SharedGeometryReturns {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn summary(&self) -> Value {
        json!(self.0)
    }

    fn valid_review_state(&self) -> bool {
        let mut accepted = HashSet::new();
        let mut active = HashSet::new();
        self.0.iter().all(|row| match row.status {
            ReturnStatus::Pending => !row.active && row.review.is_none(),
            ReturnStatus::Rejected => {
                !row.active
                    && row
                        .review
                        .as_ref()
                        .is_some_and(|r| r.reviewed_at_unix_ms > 0)
            }
            ReturnStatus::Accepted => {
                accepted.insert(row.item_id);
                (!row.active || active.insert(row.item_id))
                    && row
                        .review
                        .as_ref()
                        .is_some_and(|r| r.reviewed_at_unix_ms > 0)
            }
        }) && accepted == active
    }
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PartitionOperations(Vec<Partition>);

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Partition {
    operation_id: Uuid,
    job_id: String,
    shared_source_id: Uuid,
    inventory_operation_id: Uuid,
    inventory_receipt_sha256: String,
    report_sha256: String,
    receipt_sha256: String,
    receipt_bytes: u64,
    candidate_ids: Vec<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    schema_version: u8,
    mode: PartitionMode,
    operation_id: Uuid,
    inventory_operation_id: Uuid,
    inventory_receipt_sha256: String,
    binding: Pin,
    assignments: Vec<FaceAssignment>,
    // Normalized typed report evidence, never the worker's absolute paths.
    evidence: PartitionEvidence,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PartitionMode {
    Partition,
}

fn members(draft: &Draft, pin: &Pin) -> R<Vec<Uuid>> {
    draft
        .shared_sources
        .0
        .iter()
        .find(|row| Pin::for_accepted(draft, row).as_ref() == Some(pin))
        .map(|row| row.sheet.members.iter().map(|m| m.item_id).collect())
        .ok_or_else(|| {
            "The partition does not belong to its exact reviewed shared prop members.".into()
        })
}

impl PartitionOperations {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn for_source(&self, id: Uuid) -> Option<&Partition> {
        self.0.iter().find(|op| op.shared_source_id == id)
    }

    pub(in crate::asset_studio_jobs::catalog::image_roles::shared_sheet::submission) fn has_source(
        &self,
        job: &str,
        id: Uuid,
    ) -> bool {
        self.for_source(id).is_some_and(|op| op.job_id == job)
    }

    pub(crate) fn valid(&self, drafts: &[&Draft], inventories: &InventoryOperations) -> bool {
        let mut candidates = HashMap::<Uuid, Vec<(&Draft, &GeometryReturn)>>::new();
        let mut all_ids = HashSet::new();
        for &draft in drafts {
            if !draft.shared_geometry_returns.valid_review_state() {
                return false;
            }
            for row in &draft.shared_geometry_returns.0 {
                if row.id.is_nil() || !all_ids.insert(row.id) {
                    return false;
                }
                candidates
                    .entry(row.operation_id)
                    .or_default()
                    .push((draft, row));
            }
        }
        let mut sources = HashSet::new();
        if self.0.len() > MAX_OPERATIONS {
            return false;
        }
        for partition in &self.0 {
            let Some(inventory) =
                inventories.find(&partition.job_id, partition.inventory_operation_id)
            else {
                return false;
            };
            let Some(rows) = candidates.remove(&partition.operation_id) else {
                return false;
            };
            if partition.operation_id.is_nil()
                || !all_ids.insert(partition.operation_id)
                || !sources.insert(partition.shared_source_id)
                || partition.operation_id == inventory.binding.shared_source_id
                || partition.operation_id == inventory.binding.sheet_artifact_id
                || partition.operation_id == inventory.binding.artifact_id
                || inventories
                    .0
                    .iter()
                    .any(|op| op.operation_id == partition.operation_id)
                || partition.shared_source_id != inventory.binding.shared_source_id
                || partition.inventory_receipt_sha256 != inventory.receipt_sha256
                || !(1..=MAX_RECEIPT).contains(&partition.receipt_bytes)
                || !valid_digest(&partition.report_sha256)
                || !valid_digest(&partition.receipt_sha256)
                || !(1..=MAX_PARTITION_TARGETS).contains(&rows.len())
                || rows.len() != partition.candidate_ids.len()
            {
                return false;
            }
            let Some(draft) = drafts.iter().find(|d| d.id == partition.job_id) else {
                return false;
            };
            let Ok(members) = members(draft, &inventory.binding) else {
                return false;
            };
            let mut previous = None;
            for ((owner, row), id) in rows.into_iter().zip(&partition.candidate_ids) {
                if owner.id != partition.job_id
                    || row.id != *id
                    || [
                        inventory.operation_id,
                        inventory.binding.shared_source_id,
                        inventory.binding.sheet_artifact_id,
                        inventory.binding.artifact_id,
                        row.item_id,
                    ]
                    .contains(id)
                    || row.shared_source_id != partition.shared_source_id
                    || row.sheet_artifact_id != inventory.binding.sheet_artifact_id
                    || !members.contains(&row.item_id)
                    || previous.is_some_and(|item| item >= row.item_id)
                    || !(1..=MAX_PARTITION_FACES).contains(&row.face_count)
                    || !valid_digest(&row.fbx_sha256)
                    || !valid_digest(&row.glb_sha256)
                {
                    return false;
                }
                previous = Some(row.item_id);
            }
        }
        // There can be no unattached or foreign partition group in the Book.
        candidates.is_empty()
    }

    pub(crate) fn backup_files(
        &self,
        root: &Path,
        drafts: &[&Draft],
        inventories: &InventoryOperations,
    ) -> R<Vec<(PathBuf, String)>> {
        let mut files = Vec::new();
        for op in &self.0 {
            let draft = drafts
                .iter()
                .find(|d| d.id == op.job_id)
                .ok_or("The saved partition job is missing.")?;
            let inventory = inventories
                .find(&op.job_id, op.inventory_operation_id)
                .ok_or("The saved partition inventory is missing.")?;
            let input = inventory.read(root)?;
            let folder = op.folder();
            let package = op.read(root, &folder, draft, &input)?;
            files.push((folder.join(RECEIPT), op.receipt_sha256.clone()));
            files.extend(
                package
                    .evidence
                    .diagnostic_files()
                    .into_iter()
                    .map(|(name, file)| (folder.join(name), file.sha256.clone())),
            );
        }
        Ok(files)
    }
}

impl Partition {
    fn folder(&self) -> PathBuf {
        Path::new(PARTITION_STORE)
            .join(&self.job_id)
            .join(self.operation_id.to_string())
    }

    fn read(
        &self,
        root: &Path,
        folder: &Path,
        draft: &Draft,
        inventory: &ReceiptFile,
    ) -> R<Receipt> {
        let file = projects::open_regular_member(root, &folder.join(RECEIPT))
            .map_err(|_| "Cannot open the exact partition receipt.")?;
        let mut bytes = Vec::new();
        let (_, sha) = projects::stream(file, &mut bytes, self.receipt_bytes)
            .map_err(|_| "The saved partition receipt failed verification.")?;
        if sha != self.receipt_sha256 {
            return Err("The saved partition receipt failed verification.".into());
        }
        let receipt: Receipt = serde_json::from_slice(&bytes)
            .map_err(|_| "The saved partition receipt is malformed.")?;
        if receipt.schema_version != 1
            || receipt.operation_id != self.operation_id
            || receipt.inventory_operation_id != self.inventory_operation_id
            || receipt.inventory_receipt_sha256 != self.inventory_receipt_sha256
            || receipt.binding != inventory.binding
            || receipt.evidence.report_sha256 != self.report_sha256
        {
            return Err("The saved partition receipt does not bind the exact inventory.".into());
        }
        let targets = members(draft, &inventory.binding)?;
        let plan = PartitionPlan::new(&inventory.inventory, &targets, receipt.assignments.clone())?;
        if plan.assignments != receipt.assignments || !receipt.evidence.valid(&plan) {
            return Err(
                "The saved partition has invalid face assignments or surface evidence.".into(),
            );
        }
        let rows: Vec<_> = draft
            .shared_geometry_returns
            .0
            .iter()
            .filter(|r| r.operation_id == self.operation_id)
            .collect();
        if receipt.evidence.groups.len() != rows.len()
            || rows
                .iter()
                .zip(&receipt.evidence.groups)
                .any(|(row, part)| {
                    row.item_id != part.item_id
                        || row.face_count != part.faces()
                        || row.glb_sha256 != part.glb.sha256
                        || row.fbx_sha256 != part.fbx.sha256
                })
        {
            return Err("The partition files do not belong to their exact assigned props.".into());
        }
        let files = receipt.evidence.diagnostic_files();
        exact_partition_files(
            &root.join(folder),
            files
                .iter()
                .map(|(name, _)| name.clone())
                .chain(std::iter::once(RECEIPT.into())),
        )?;
        for (name, info) in files {
            let bytes = projects::open_regular_member(root, &folder.join(name))
                .map_err(|_| "Cannot open the exact partition artifact.")?;
            if projects::stream(bytes, std::io::sink(), info.bytes)
                .map_err(|_| "A saved partition artifact failed verification.")?
                .1
                != info.sha256
            {
                return Err("A saved partition artifact failed verification.".into());
            }
        }
        Ok(receipt)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PartitionRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: PartitionMode,
    shared_source_id: String,
    inventory_operation_id: String,
    assignments: Vec<FaceAssignment>,
}

struct CurrentPartition<'a> {
    root: &'a Path,
    project: &'a str,
    expected: u64,
    draft: &'a Draft,
    model: &'a Model,
    inventory: &'a Operation,
    input: &'a ReceiptFile,
    plan: &'a PartitionPlan,
}

pub(crate) fn run_partition(mut request: PartitionRequest, root: &Path, project: &str) -> R<Value> {
    if request.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let shared_id = exact_uuid(&request.shared_source_id)?;
    let inventory_id = exact_uuid(&request.inventory_operation_id)?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &request.id, request.expected_revision)?;
    let (model, inventory) = scoped_inputs(root, project, &book, draft, shared_id, inventory_id)?;
    let input = inventory.read(root)?;
    if let Some(existing) = book.shared_partitions.for_source(shared_id) {
        model
            .verify(root)
            .map_err(|_| "The registered shared GLB failed verification.")?;
        let recorded = book
            .shared_inventories
            .find(&draft.id, existing.inventory_operation_id)
            .ok_or("The saved partition inventory is missing.")?;
        let original = recorded.read(root)?;
        existing.read(root, &existing.folder(), draft, &original)?;
        return Err("This shared source has already been partitioned.".into());
    }
    if book.shared_partitions.0.len() >= MAX_OPERATIONS {
        return Err("This project reached its shared partition history limit.".into());
    }
    let members = members(draft, &inventory.binding)?;
    let plan = PartitionPlan::new(
        &input.inventory,
        &members,
        std::mem::take(&mut request.assignments),
    )?;
    let scope = CurrentPartition {
        root,
        project,
        expected: request.expected_revision,
        draft,
        model,
        inventory,
        input: &input,
        plan: &plan,
    };
    scope.storage()?;
    partition_shared_model(
        model.open(root)?,
        model.bytes,
        &model.sha256,
        &input.inventory,
        &plan,
        |evidence, folder| scope.publish(request.mode, evidence, folder),
    )
}

impl CurrentPartition<'_> {
    fn storage(&self) -> R<(bool, bool)> {
        let home = Path::new(PARTITION_STORE);
        let directories = |path: &Path| -> R<bool> {
            match projects::checked(self.root, path).map_err(|_| UNSAFE_STORAGE)? {
                Some(meta) if meta.is_dir() => Ok(true),
                Some(_) => Err(UNSAFE_STORAGE.into()),
                None => Ok(false),
            }
        };
        Ok((directories(home)?, directories(&home.join(&self.draft.id))?))
    }

    fn recheck(&self, book: &Book, selected: &Draft) -> R<()> {
        let (model, operation) = scoped_inputs(
            self.root,
            self.project,
            book,
            selected,
            self.inventory.binding.shared_source_id,
            self.inventory.operation_id,
        )?;
        if selected != self.draft || model != self.model || operation != self.inventory {
            return Err("The reviewed source, sheet or inventory changed during partition.".into());
        }
        if book
            .shared_partitions
            .for_source(self.inventory.binding.shared_source_id)
            .is_some()
        {
            return Err("This shared source has already been partitioned.".into());
        }
        model
            .verify(self.root)
            .map_err(|_| "The registered shared GLB changed during partition.")?;
        operation.read(self.root)?;
        check_project(self.root, self.project)
    }

    fn publish(
        &self,
        mode: PartitionMode,
        evidence: PartitionEvidence,
        outputs: &Path,
    ) -> R<Value> {
        let root = self.root;
        let job = &self.draft.id;
        let project = self.project;
        let pin = &self.inventory.binding;
        let operation = Uuid::new_v4();
        let rows: Vec<_> = evidence
            .groups
            .iter()
            .map(|group| GeometryReturn {
                id: Uuid::new_v4(),
                operation_id: operation,
                item_id: group.item_id,
                shared_source_id: pin.shared_source_id,
                sheet_artifact_id: pin.sheet_artifact_id,
                role: GeometryRole::Geometry,
                status: ReturnStatus::Pending,
                face_count: group.faces(),
                fbx_sha256: group.fbx.sha256.clone(),
                glb_sha256: group.glb.sha256.clone(),
                active: false,
                review: None,
            })
            .collect();
        let receipt = Receipt {
            schema_version: 1,
            mode,
            operation_id: operation,
            inventory_operation_id: self.inventory.operation_id,
            inventory_receipt_sha256: self.inventory.receipt_sha256.clone(),
            binding: pin.clone(),
            assignments: self.plan.assignments.clone(),
            evidence,
        };
        let bytes = serde_json::to_vec(&receipt)
            .map_err(|_| "Cannot encode the exact partition receipt.")?;
        if !(1..=MAX_RECEIPT).contains(&(bytes.len() as u64)) {
            return Err("The partition receipt exceeds its byte limit.".into());
        }
        let record = Partition {
            operation_id: operation,
            job_id: job.clone(),
            shared_source_id: pin.shared_source_id,
            inventory_operation_id: self.inventory.operation_id,
            inventory_receipt_sha256: self.inventory.receipt_sha256.clone(),
            report_sha256: receipt.evidence.report_sha256.clone(),
            receipt_sha256: format!("{:x}", Sha256::digest(&bytes)),
            receipt_bytes: bytes.len() as u64,
            candidate_ids: rows.iter().map(|row| row.id).collect(),
        };
        // All expensive Blender work ran against only private scratch. Take a
        // project lease for checked staging and the single Book commit.
        let (_lease, mut current, mut draft) = lock_geometry(root, project, job, self.expected)?;
        self.recheck(&current, &draft)?;
        let (had_home, had_parent) = self.storage()?;
        let before_index =
            serde_json::to_vec(&current).map_err(|_| "Cannot pin the partition index.")?;
        let home = Path::new(PARTITION_STORE);
        let parent = home.join(job);
        let folder = root.join(&parent);
        let relative = record.folder();
        let final_folder = root.join(&relative);
        if projects::checked(root, &relative)
            .map_err(|_| UNSAFE_STORAGE)?
            .is_some()
        {
            return Err("The new partition folder already exists.".into());
        }
        draft.shared_geometry_returns.0.extend_from_slice(&rows);
        *current
            .drafts
            .iter_mut()
            .find(|d| d.id == *job)
            .ok_or("The partition job disappeared.")? = draft.clone();
        current.shared_partitions.0.push(record);
        if !current.shared_partitions.valid(
            &current.owned_drafts().collect::<Vec<_>>(),
            &current.shared_inventories,
        ) {
            return Err("Cannot register invalid or over-limit partition evidence.".into());
        }
        current.check_size()?;
        let row = current
            .shared_partitions
            .0
            .last()
            .ok_or("The partition index was not staged.")?;
        let files = receipt.evidence.diagnostic_files();
        let write = || -> R<()> {
            ensure_dir(root, home).map_err(|_| UNSAFE_STORAGE)?;
            ensure_dir(root, &parent).map_err(|_| UNSAFE_STORAGE)?;
            let stage = tempfile::Builder::new()
                .prefix(".partition-")
                .tempdir_in(&folder)
                .map_err(|_| "Cannot allocate checked partition storage.")?;
            let create = |name| {
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(stage.path().join(name))
                    .map_err(|_| "Cannot stage a checked partition file.")
            };
            for (name, info) in &files {
                let src = projects::open_regular_member(outputs, Path::new(name))
                    .map_err(|_| "The checked Blender partition output changed before staging.")?;
                let mut dst = create(name.as_str())?;
                let (_, sha) = projects::stream(src, &mut dst, info.bytes)
                    .map_err(|_| "The checked Blender partition output changed while staging.")?;
                if sha != info.sha256 {
                    return Err(
                        "The checked Blender partition output failed its staging hash.".into(),
                    );
                }
                dst.sync_all()
                    .map_err(|_| "Cannot sync the checked partition files.")?;
            }
            create(RECEIPT)?
                .write_all(&bytes)
                .map_err(|_| "Cannot write the checked partition receipt.")?;
            fs::OpenOptions::new()
                .write(true)
                .open(stage.path().join(RECEIPT))
                .and_then(|f| f.sync_all())
                .map_err(|_| "Cannot sync the checked partition receipt.")?;
            let staging = stage
                .path()
                .strip_prefix(root)
                .map_err(|_| UNSAFE_STORAGE)?;
            row.read(root, staging, &draft, self.input)?;
            projects::sync_dir(stage.path());
            let latest = Book::load(root)?;
            let still_selected = geometry(&latest, project, job, self.expected)?;
            self.recheck(&latest, still_selected)?;
            if serde_json::to_vec(&latest).map_err(|_| "Cannot recheck the partition index.")?
                != before_index
                || projects::directory(&folder).map_err(|_| UNSAFE_STORAGE)? != folder
            {
                return Err(
                    "The shared job index or partition folder changed before publication.".into(),
                );
            }
            crate::production::publish_reference_folder(stage.path(), &final_folder)
                .map_err(|_| "Cannot publish the exact partition folder.")?;
            projects::sync_dir(&folder);
            if let Err(error) = current.save(root) {
                for (name, _) in &files {
                    let _ = fs::remove_file(final_folder.join(name));
                }
                let _ = fs::remove_file(final_folder.join(RECEIPT));
                let _ = fs::remove_dir(&final_folder);
                projects::sync_dir(&folder);
                return Err(error);
            }
            Ok(())
        };
        if let Err(error) = write() {
            if !had_parent && fs::remove_dir(&folder).is_ok() {
                projects::sync_dir(&root.join(home));
            }
            if !had_home && fs::remove_dir(root.join(home)).is_ok() {
                projects::sync_dir(root);
            }
            return Err(error);
        }
        let mut result = Vec::new();
        let path = |format: PartitionFormat, index| {
            format!(
                "{PARTITION_STORE}/{job}/{operation}/{}",
                format.file_name(index)
            )
        };
        for (i, (part, candidate)) in receipt.evidence.groups.iter().zip(&rows).enumerate() {
            for (fmt, file) in [
                (PartitionFormat::Fbx, &part.fbx),
                (PartitionFormat::Glb, &part.glb),
            ] {
                result.push(json!({"itemId":part.item_id,"candidateId":candidate.id,
                    "format":fmt,"path":path(fmt,i),"sha256":file.sha256,"bytes":file.bytes}));
            }
        }
        let blend = &receipt.evidence.blend;
        result.push(
            json!({"format":"blend","path":path(PartitionFormat::Blend,0),
            "sha256":blend.sha256,"bytes":blend.bytes}),
        );
        Ok(json!({
            "projectId":project,"jobId":job,"operationId":operation,"mode":mode,
            "workflowRevision":revision(&draft,project,b"workflow"),"sharedSourceId":pin.shared_source_id,
            "inventoryOperationId":row.inventory_operation_id,"inventoryReceiptSha256":row.inventory_receipt_sha256,
            "reportSha256":row.report_sha256,"receiptSha256":row.receipt_sha256,
            "componentCount":self.input.inventory.count(),"conservation":receipt.evidence.conservation,
            "candidateIds":row.candidate_ids,"outputs":result,
        }))
    }
}

#[cfg(test)]
pub(crate) use material_return::test_material_batch_with_publication_guard;
