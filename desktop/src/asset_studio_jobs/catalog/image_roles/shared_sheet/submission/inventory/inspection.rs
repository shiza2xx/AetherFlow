//! Immutable checked image batch for one exact saved shared inventory.
use super::{super::super::ensure_dir, *};
use crate::production::{
    InspectionImage, inspect_shared_model, inspection_ids_valid, inspection_image_name,
    verify_inspection_png,
};

pub(crate) const INSPECTION_STORE: &str = "asset-studio-shared-inspections";
const RECEIPT: &str = "receipt.json";
const MAX_RECEIPT: u64 = 128 * 1024;
const MAX_INSPECTIONS: usize = 1000;

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct InspectionOperations(Vec<Inspection>);

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inspection {
    operation_id: Uuid,
    job_id: String,
    inventory_operation_id: Uuid,
    inventory_receipt_sha256: String,
    report_sha256: String,
    receipt_sha256: String,
    receipt_bytes: u64,
    component_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    schema_version: u8,
    mode: InspectMode,
    operation_id: Uuid,
    inventory_operation_id: Uuid,
    inventory_receipt_sha256: String,
    binding: Pin,
    report_sha256: String,
    images: Vec<InspectionImage>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InspectMode {
    Inspect,
}

impl InspectionOperations {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, inventories: &InventoryOperations) -> bool {
        let mut ids = HashSet::new();
        self.0.len() <= MAX_INSPECTIONS
            && self.0.iter().all(|entry| {
                !entry.operation_id.is_nil()
                    && ids.insert(entry.operation_id)
                    && inspection_ids_valid(&entry.component_ids)
                    && (1..=MAX_RECEIPT).contains(&entry.receipt_bytes)
                    && valid_digest(&entry.receipt_sha256)
                    && valid_digest(&entry.report_sha256)
                    && !inventories
                        .0
                        .iter()
                        .any(|inventory| inventory.operation_id == entry.operation_id)
                    && inventories
                        .find(&entry.job_id, entry.inventory_operation_id)
                        .is_some_and(|op| {
                            entry.inventory_receipt_sha256 == op.receipt_sha256
                                && entry.operation_id != op.binding.sheet_artifact_id
                                && entry.operation_id != op.binding.shared_source_id
                                && entry.operation_id != op.binding.artifact_id
                        })
            })
    }

    pub(crate) fn backup_files(
        &self,
        root: &Path,
        inventories: &InventoryOperations,
    ) -> R<Vec<(PathBuf, String)>> {
        let mut files = Vec::new();
        for entry in &self.0 {
            let op = inventories
                .find(&entry.job_id, entry.inventory_operation_id)
                .ok_or("The saved inspection has no exact inventory operation.")?;
            let inventory = op.read(root)?;
            let folder = entry.folder();
            let receipt = entry.read(root, &folder, &op.binding, &inventory.inventory)?;
            files.push((folder.join(RECEIPT), entry.receipt_sha256.clone()));
            files.extend(receipt.images.into_iter().map(|image| {
                (
                    folder.join(inspection_image_name(&image.component_id)),
                    image.sha256,
                )
            }));
        }
        Ok(files)
    }
}

impl Inspection {
    fn folder(&self) -> PathBuf {
        Path::new(INSPECTION_STORE)
            .join(&self.job_id)
            .join(self.operation_id.to_string())
    }

    fn read(&self, root: &Path, dir: &Path, pin: &Pin, inventory: &Inventory) -> R<Receipt> {
        let absolute = root.join(dir);
        if projects::directory(&absolute).ok().as_deref() != Some(absolute.as_path()) {
            return Err("The saved inspection folder is missing or unsafe.".into());
        }
        let names: HashSet<_> = self
            .component_ids
            .iter()
            .map(|id| inspection_image_name(id))
            .chain(std::iter::once(RECEIPT.to_owned()))
            .collect();
        let mut actual = HashSet::new();
        for file in
            fs::read_dir(&absolute).map_err(|_| "Cannot check the saved inspection batch.")?
        {
            let file = file.map_err(|_| "Cannot check the saved inspection batch.")?;
            let name = file
                .file_name()
                .into_string()
                .map_err(|_| "Unsafe inspection filename.")?;
            if !names.contains(&name)
                || !actual.insert(name)
                || !file.file_type().is_ok_and(|kind| kind.is_file())
            {
                return Err("The inspection folder contains an extra or unsafe file.".into());
            }
        }
        if actual != names {
            return Err("The saved inspection batch is incomplete.".into());
        }
        let receipt = projects::open_regular_member(root, &dir.join(RECEIPT))
            .map_err(|_| "Cannot open the exact saved inspection receipt.")?;
        let mut bytes = Vec::new();
        let (_, sha) = projects::stream(receipt, &mut bytes, self.receipt_bytes)
            .map_err(|_| "Inspection receipt failed verification.")?;
        if sha != self.receipt_sha256 {
            return Err("Inspection receipt failed verification.".into());
        }
        let report: Receipt =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid shared inspection receipt.")?;
        if report.schema_version != 1
            || report.operation_id != self.operation_id
            || report.inventory_operation_id != self.inventory_operation_id
            || report.inventory_receipt_sha256 != self.inventory_receipt_sha256
            || report.binding != *pin
            || report.report_sha256 != self.report_sha256
            || !inventory.contains_components(&self.component_ids)
            || report.images.len() != self.component_ids.len()
        {
            return Err("The saved inspection does not match its exact input inventory.".into());
        }
        for (image, id) in report.images.iter().zip(&self.component_ids) {
            if image.component_id != *id || !image.valid() {
                return Err("Malformed saved inspection PNG evidence.".into());
            }
            let file = projects::open_regular_member(root, &dir.join(inspection_image_name(id)))
                .map_err(|_| "Cannot open an exact inspection PNG.")?;
            bytes.clear();
            let (_, sha) = projects::stream(file, &mut bytes, image.bytes)
                .map_err(|_| "Saved inspection PNG failed verification.")?;
            if sha != image.sha256 || verify_inspection_png(&bytes, id)? != image.foreground_pixels
            {
                return Err("Saved inspection PNG failed verification.".into());
            }
        }
        Ok(report)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct InspectRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: InspectMode,
    shared_source_id: String,
    inventory_operation_id: String,
    component_ids: Vec<String>,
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

fn save_file(path: &Path, bytes: &[u8]) -> R<()> {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .and_then(|mut file| {
            use std::io::Write;
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(|_| "Cannot stage the checked inspection batch.".into())
}

pub(crate) fn run_inspection(root: &Path, project: &str, request: InspectRequest) -> R<Value> {
    if request.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let shared_id = exact_uuid(&request.shared_source_id)?;
    let inventory_id = exact_uuid(&request.inventory_operation_id)?;
    if !inspection_ids_valid(&request.component_ids) {
        return Err("Choose one to eight distinct, exact inventory component IDs.".into());
    }
    check_project(root, project)?;
    let first = Book::load(root)?;
    let draft = geometry(&first, project, &request.id, request.expected_revision)?;
    if first.shared_inspections.0.len() >= MAX_INSPECTIONS {
        return Err("This project reached its shared inspection history limit.".into());
    }
    let (model, op) = scoped_inputs(root, project, &first, draft, shared_id, inventory_id)?;
    let input = op.read(root)?;
    // The worker checks the complete image batch in scratch. No published
    // folder or Book lease exists while it renders or verifies the PNGs.
    let rendered = inspect_shared_model(
        model.open(root)?,
        model.bytes,
        &model.sha256,
        &input.inventory,
        &request.component_ids,
    )?;
    let inspection_id = Uuid::new_v4();
    let planned = Receipt {
        schema_version: 1,
        mode: request.mode,
        operation_id: inspection_id,
        inventory_operation_id: inventory_id,
        inventory_receipt_sha256: op.receipt_sha256.clone(),
        binding: op.binding.clone(),
        report_sha256: rendered.report_sha256.clone(),
        images: rendered
            .images
            .iter()
            .map(|(image, _)| image.clone())
            .collect(),
    };
    let receipt =
        serde_json::to_vec(&planned).map_err(|_| "Cannot encode the inspection receipt.")?;
    if receipt.is_empty() || receipt.len() as u64 > MAX_RECEIPT {
        return Err("The inspection receipt exceeds its byte limit.".into());
    }
    let receipt_sha256 = format!("{:x}", Sha256::digest(&receipt));
    let record = Inspection {
        operation_id: inspection_id,
        job_id: draft.id.clone(),
        inventory_operation_id: inventory_id,
        inventory_receipt_sha256: op.receipt_sha256.clone(),
        report_sha256: rendered.report_sha256,
        receipt_sha256: receipt_sha256.clone(),
        receipt_bytes: receipt.len() as u64,
        component_ids: request.component_ids,
    };
    let (_lease, mut current, fresh) =
        lock_geometry(root, project, &request.id, request.expected_revision)?;
    let check = |book: &Book, selected: &Draft| -> R<()> {
        let (fresh_model, fresh_op) =
            scoped_inputs(root, project, book, selected, shared_id, inventory_id)?;
        if selected != draft || fresh_model != model || fresh_op != op {
            return Err(
                "The human-reviewed model, sheet or inventory changed during inspection.".into(),
            );
        }
        fresh_model
            .verify(root)
            .map_err(|_| "The registered shared GLB changed during inspection.")?;
        fresh_op.read(root)?;
        check_project(root, project)
    };
    check(&current, &fresh)?;
    let before_index =
        serde_json::to_vec(&current).map_err(|_| "Cannot pin the inspection index.")?;
    let relative = record.folder();
    let home = Path::new(INSPECTION_STORE);
    let parent = relative
        .parent()
        .ok_or("The inspection folder is invalid.")?;
    const UNSAFE_STORAGE: &str = "Unsafe inspection project storage.";
    let checked = |path: &Path| projects::checked(root, path).map_err(|_| UNSAFE_STORAGE);
    let had_home = checked(home)?.is_some();
    let had_parent = checked(parent)?.is_some();
    if checked(&relative)?.is_some() {
        return Err("The new inspection folder already exists.".into());
    }
    current.shared_inspections.0.push(record);
    if !current
        .shared_inspections
        .valid(&current.shared_inventories)
    {
        return Err("Cannot register invalid or over-limit inspection evidence.".into());
    }
    current.check_size()?;
    let row = current
        .shared_inspections
        .0
        .last()
        .ok_or("The inspection index was not staged.")?;
    let folder = root.join(parent);
    let final_folder = root.join(&relative);
    let publish = || {
        ensure_dir(root, home).map_err(|_| UNSAFE_STORAGE)?;
        ensure_dir(root, parent).map_err(|_| UNSAFE_STORAGE)?;
        let stage = tempfile::Builder::new()
            .prefix(".inspect-")
            .tempdir_in(&folder)
            .map_err(|_| "Cannot allocate checked inspection storage.")?;
        for (image, bytes) in &rendered.images {
            save_file(
                &stage
                    .path()
                    .join(inspection_image_name(&image.component_id)),
                bytes,
            )?;
        }
        save_file(&stage.path().join(RECEIPT), &receipt)?;
        let staging = stage
            .path()
            .strip_prefix(root)
            .map_err(|_| "Unsafe inspection staging.")?;
        row.read(root, staging, &planned.binding, &input.inventory)?;
        projects::sync_dir(stage.path());
        let latest = Book::load(root)?;
        let still_selected = geometry(&latest, project, &request.id, request.expected_revision)?;
        check(&latest, still_selected)?;
        if serde_json::to_vec(&latest).map_err(err)? != before_index
            || projects::directory(&folder).map_err(|_| UNSAFE_STORAGE)? != folder
        {
            return Err(
                "The shared job index or inspection folder changed before publication.".into(),
            );
        }
        crate::production::publish_reference_folder(stage.path(), &final_folder)
            .map_err(|_| "Cannot publish the exact inspection folder.")?;
        projects::sync_dir(&folder);
        if let Err(error) = current.save(root) {
            for image in &planned.images {
                let _ =
                    fs::remove_file(final_folder.join(inspection_image_name(&image.component_id)));
            }
            let _ = fs::remove_file(final_folder.join(RECEIPT));
            let _ = fs::remove_dir(&final_folder);
            projects::sync_dir(&folder);
            return Err(error);
        }
        Ok(())
    };
    if let Err(error) = publish() {
        // Remove directories only if our failed operation created them and
        // they remain empty. Never delete a neighbouring project entry.
        if !had_parent && fs::remove_dir(&folder).is_ok() {
            projects::sync_dir(&root.join(home));
        }
        if !had_home && fs::remove_dir(root.join(home)).is_ok() {
            projects::sync_dir(root);
        }
        return Err(error);
    }

    let outputs: Vec<_> = planned.images.iter().map(|image| {
        json!({
            "componentId":image.component_id,"format":"png",
            "path":format!("{INSPECTION_STORE}/{}/{}/{}",request.id,inspection_id,inspection_image_name(&image.component_id)),
            "sha256":image.sha256,"bytes":image.bytes,"width":image.width,"height":image.height,
            "foregroundPixels":image.foreground_pixels,
        })
    }).collect();
    Ok(json!({
        "projectId":project,"jobId":request.id,"operationId":inspection_id,"mode":"inspect",
        "workflowRevision":request.expected_revision,"sharedSourceId":shared_id,
        "inventoryOperationId":inventory_id,"inventoryReceiptSha256":op.receipt_sha256,
        "reportSha256":planned.report_sha256,"receiptSha256":receipt_sha256,"outputs":outputs,
    }))
}
