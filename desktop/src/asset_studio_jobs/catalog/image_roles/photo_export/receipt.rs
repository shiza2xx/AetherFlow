//! Detached export receipts, kept out of editable handoff directories.
use super::*;
use std::collections::BTreeSet;

const REGISTRY: &str = "asset-studio-photo-export-receipts";
const MAX_RECEIPT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ANCHOR_BYTES: u64 = 128 * 1024;
const MAX_RETAINED_EXPORTS: usize = 64;

fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Anchor {
    schema_version: u32,
    project_id: String,
    job_id: String,
    workflow_id: String,
    export_id: Uuid,
    manifest_bytes: u64,
    manifest_sha256: String,
    plan_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) handoff: Option<HandoffSeal>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct HandoffSeal {
    workflow_revision: u64,
    bytes: u64,
    sha256: String,
}

impl HandoffSeal {
    fn valid(&self) -> bool {
        (1..=MAX_RECEIPT_BYTES).contains(&self.bytes) && valid_digest(&self.sha256)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Registry {
    History(History),
    Legacy(Anchor),
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct History {
    exports: Vec<Anchor>,
}

impl History {
    fn prepend(&mut self, anchor: &Anchor) -> R<()> {
        if self.exports.iter().any(|r| r.export_id == anchor.export_id) {
            return Err("This photo export operation is already registered.".into());
        }
        self.exports.insert(0, anchor.clone());
        self.exports.truncate(MAX_RETAINED_EXPORTS);
        Ok(())
    }

    fn valid(&self, project: &str, draft: &Draft) -> bool {
        let mut ids = BTreeSet::new();
        (1..=MAX_RETAINED_EXPORTS).contains(&self.exports.len())
            && self.exports.iter().all(|a| a.matches(project, draft) && ids.insert(a.export_id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    project_id: String,
    job_id: String,
    workflow_id: String,
    export_id: Uuid,
    status: String,
    entries: Vec<Entry>,
    sheet_map: Option<SheetMap>,
    files: Vec<FileReceipt>,
    waiting: Vec<Waiting>,
}

fn index_path(job: &str) -> PathBuf {
    Path::new(REGISTRY).join(format!("{job}.json"))
}

pub(super) fn index_for_write(root: &Path, job: &str) -> R<PathBuf> {
    let registry = Path::new(REGISTRY);
    if projects::checked(root, registry)?.is_none() {
        fs::create_dir(root.join(registry)).map_err(err)?;
        projects::sync_dir(root);
    }
    if projects::directory(&root.join(registry))? != root.join(registry) {
        return Err("Unsafe photo export receipt folder.".into());
    }
    let index = index_path(job);
    if projects::checked(root, &index)?.is_some() {
        projects::open_regular_member(root, &index)?;
    }
    Ok(index)
}

fn plan_digest(plan: &Plan) -> R<String> {
    digest(
        &plan.entries,
        &plan.waiting,
        &plan.sheet_map,
        plan.files.values().map(|f| &f.receipt).collect(),
    )
}

fn digest(
    entries: &[Entry],
    waiting: &[Waiting],
    sheet_map: &Option<SheetMap>,
    files: Vec<&FileReceipt>,
) -> R<String> {
    // Normalize order and omit diagnostic wording. Decisions/candidate IDs,
    // map lineage, accepted bytes, and exact unresolved slots still matter.
    let entries: BTreeSet<_> = entries
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<_, _>>()
        .map_err(err)?;
    let waiting: BTreeSet<_> = waiting.iter().map(|w| (w.item_id, &w.role)).collect();
    let bytes = serde_json::to_vec(&(entries, waiting, sheet_map, files)).map_err(err)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

impl Anchor {
    pub(super) fn from_export(
        root: &Path,
        project: &str,
        draft: &Draft,
        id: Uuid,
        staging: &Path,
        plan: &Plan,
        handoff_revision: Option<u64>,
    ) -> R<Self> {
        let manifest = projects::open_regular_member(staging, Path::new("photos.json"))?;
        let limit = manifest.metadata().map_err(err)?.len();
        if !(1..=MAX_RECEIPT_BYTES).contains(&limit) {
            return Err("The photo export manifest is too large.".into());
        }
        let (manifest_bytes, manifest_sha256) = projects::stream(manifest, std::io::sink(), limit)?;
        let handoff = handoff_revision.map(|workflow_revision| -> R<HandoffSeal> {
            let file = projects::open_regular_member(staging, Path::new(HANDOFF))?;
            let size = file.metadata().map_err(err)?.len();
            if !(1..=MAX_RECEIPT_BYTES).contains(&size) {
                return Err("The Geometry handoff manifest has an invalid size.".into());
            }
            let (bytes, sha256) = projects::stream(file, std::io::sink(), size)?;
            Ok(HandoffSeal { workflow_revision, bytes, sha256 })
        }).transpose()?;
        let anchor = Self {
            schema_version: 1,
            project_id: project.into(),
            job_id: draft.id.clone(),
            workflow_id: draft.workflow_id.clone(),
            export_id: id,
            manifest_bytes,
            manifest_sha256,
            plan_sha256: plan_digest(plan)?,
            handoff,
        };
        // Verify the actual copies and mapping before the folder is visible.
        // Failure here discards only staging and keeps the previous receipt.
        verify_package(root, staging.strip_prefix(root).map_err(err)?, &anchor)?;
        Ok(anchor)
    }

    pub(super) fn register(&self, root: &Path, index: &Path, draft: &Draft) -> R<()> {
        if index_for_write(root, &self.job_id)? != index {
            return Err("The photo export receipt location changed.".into());
        }
        let registry = root.join(REGISTRY);
        let name = index
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid photo receipt name.")?;
        let mut history = read_history(root, &self.project_id, draft)?
            .unwrap_or_else(|| History { exports: Vec::new() });
        history.prepend(self)?;
        projects::write_json(&registry, name, &history, false)
    }

    fn matches(&self, project: &str, draft: &Draft) -> bool {
        self.schema_version == 1
            && self.project_id == project
            && self.job_id == draft.id
            && self.workflow_id == draft.workflow_id
            && !self.export_id.is_nil()
            && (1..=MAX_RECEIPT_BYTES).contains(&self.manifest_bytes)
            && valid_digest(&self.manifest_sha256)
            && valid_digest(&self.plan_sha256)
            && self.handoff.as_ref().is_none_or(HandoffSeal::valid)
    }
}

fn read_anchor(root: &Path, project: &str, draft: &Draft) -> R<Option<Anchor>> {
    Ok(read_history(root, project, draft)?.and_then(|h| h.exports.into_iter().next()))
}

fn read_history(root: &Path, project: &str, draft: &Draft) -> R<Option<History>> {
    let path = index_path(&draft.id);
    if projects::checked(root, &path)?.is_none() {
        return Ok(None);
    }
    let file = projects::open_regular_member(root, &path)?;
    let size = file.metadata().map_err(err)?.len();
    if !(1..=MAX_ANCHOR_BYTES).contains(&size) {
        return Err("The detached photo export receipt has an invalid size.".into());
    }
    let mut bytes = Vec::new();
    projects::stream(file, &mut bytes, size)?;
    let history = match serde_json::from_slice::<Registry>(&bytes).map_err(err)? {
        Registry::History(history) => history,
        Registry::Legacy(anchor) => History { exports: vec![anchor] },
    };
    if !history.valid(project, draft) {
        return Err(
            "The photo export receipt does not belong to this exact project and job.".into(),
        );
    }
    Ok(Some(history))
}

fn checked_names(absolute: &Path) -> R<BTreeSet<std::ffi::OsString>> {
    fs::read_dir(absolute)
        .map_err(err)?
        .map(|e| Ok(e.map_err(err)?.file_name()))
        .collect()
}

/// Discovery only. A damaged/missing detached receipt must not make the job
/// itself unreadable. Never recover an operation ID by scanning export folders.
pub(crate) fn recorded_id(root: &Path, project: &str, draft: &Draft) -> Option<Uuid> {
    recorded_ids(root, project, draft).into_iter().next()
}

pub(crate) fn recorded_ids(root: &Path, project: &str, draft: &Draft) -> Vec<Uuid> {
    read_history(root, project, draft).ok().flatten().map_or_else(Vec::new,
        |history| history.exports.into_iter().map(|a| a.export_id).collect())
}

fn verify_package(root: &Path, relative: &Path, anchor: &Anchor) -> R<(PathBuf, Manifest)> {
    let directory = root.join(relative);
    if !projects::checked(root, relative)?.is_some_and(|m| m.is_dir())
        || projects::directory(&directory)? != directory
    {
        return Err("The saved photo export folder is missing or unsafe.".into());
    }
    let file = projects::open_regular_member(root, &relative.join("photos.json"))?;
    let mut bytes = Vec::new();
    if projects::stream(file, &mut bytes, anchor.manifest_bytes)?.1 != anchor.manifest_sha256 {
        return Err("The saved photo export manifest changed.".into());
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(err)?;
    if manifest.schema_version != 1
        || manifest.project_id != anchor.project_id
        || manifest.job_id != anchor.job_id
        || manifest.workflow_id != anchor.workflow_id
        || manifest.export_id != anchor.export_id
        || manifest.status
            != if manifest.waiting.is_empty() {
                "ready"
            } else {
                "partial"
            }
        || manifest.files.is_empty()
    {
        return Err("The saved photo export manifest does not match its receipt.".into());
    }
    if digest(
        &manifest.entries,
        &manifest.waiting,
        &manifest.sheet_map,
        manifest.files.iter().collect(),
    )? != anchor.plan_sha256
    {
        return Err("The photo export mapping does not match its saved receipt.".into());
    }
    let mut paths = BTreeSet::new();
    let mut base = BTreeSet::from(["photos.json".into(), "colored".into(), "depth-map".into()]);
    if let Some(handoff) = &anchor.handoff {
        let file = projects::open_regular_member(root, &relative.join(HANDOFF))?;
        if projects::stream(file, std::io::sink(), handoff.bytes)?.1 != handoff.sha256 {
            return Err("The saved Geometry handoff manifest changed.".into());
        }
        base.insert(HANDOFF.into());
    }
    let mut colored = BTreeSet::new();
    let mut depth = BTreeSet::new();
    for row in &manifest.files {
        use std::path::Component::Normal;
        let mut parts = row.path.components();
        match (parts.next(), parts.next(), parts.next()) {
            (Some(Normal(name)), None, None) if name == "sheet-map.json" => {
                base.insert(name.into());
            }
            (Some(Normal(folder)), Some(Normal(name)), None) if folder == "colored" => {
                colored.insert(name.into());
            }
            (Some(Normal(folder)), Some(Normal(name)), None) if folder == "depth-map" => {
                depth.insert(name.into());
            }
            _ => return Err("The photo export contains an invalid relative path.".into()),
        }
        if row.bytes == 0 || !valid_digest(&row.sha256) || !paths.insert(&row.path) {
            return Err("The photo export contains invalid or repeated file records.".into());
        }
        let file = projects::open_regular_member(root, &relative.join(&row.path))?;
        if projects::stream(file, std::io::sink(), row.bytes)?.1 != row.sha256 {
            return Err(format!(
                "The saved photo export file changed: {}.",
                row.path.display()
            ));
        }
    }
    if checked_names(&directory)? != base {
        return Err("The saved photo export folder structure changed.".into());
    }
    for (name, expected) in [("colored", colored), ("depth-map", depth)] {
        let rel = relative.join(name);
        if !projects::checked(root, &rel)?.is_some_and(|m| m.is_dir())
            || checked_names(&root.join(rel))? != expected
        {
            return Err(format!("The saved photo export {name} folder changed."));
        }
    }
    Ok((directory, manifest))
}

/// An intact outdated result is still safe to open, never a current input.
pub(crate) fn latest(
    root: &Path,
    project: &str,
    draft: &Draft,
    shown_id: Option<Uuid>,
) -> R<Option<Outcome>> {
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before reading its photo export.".into());
    }
    let _lease = request::lock_expected(root, project, draft)?.into_lease();
    latest_draft(
        root,
        project,
        draft,
        shown_id,
        make_plan(root, project, draft).ok(),
    )
}

/// Retained Geometry reached from a Planner link is a read, not an export
/// or a request to open a folder. Keep the explicit actions leased as before.
pub(crate) fn latest_linked(root: &Path, project: &str, draft: &Draft) -> R<Option<Outcome>> {
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before reading its photo export.".into());
    }
    request::check_expected_read(root, project, draft)?;
    let result = latest_draft(root, project, draft, None, make_plan(root, project, draft).ok())?;
    request::check_expected_read(root, project, draft)?;
    Ok(result)
}

pub(super) fn latest_draft(
    root: &Path,
    project: &str,
    draft: &Draft,
    shown_id: Option<Uuid>,
    plan: Option<Plan>,
) -> R<Option<Outcome>> {
    let Some((anchor, directory, manifest)) = checked_latest(root, project, draft, shown_id)?
    else {
        return Ok(None);
    };
    let current =
        plan.as_ref().and_then(|p| plan_digest(p).ok()).as_ref() == Some(&anchor.plan_sha256);
    Ok(Some(Outcome {
        directory: Some(directory),
        files: manifest.files.len(),
        waiting: if current {
            manifest.waiting
        } else {
            plan.map_or(manifest.waiting, |p| p.waiting)
        },
        id: Some(anchor.export_id),
        current,
    }))
}

fn checked_latest(
    root: &Path,
    project: &str,
    draft: &Draft,
    shown_id: Option<Uuid>,
) -> R<Option<(Anchor, PathBuf, Manifest)>> {
    let Some(anchor) = read_anchor(root, project, draft)? else {
        return if shown_id.is_some() {
            Err("The saved photo export receipt is missing.".into())
        } else {
            Ok(None)
        };
    };
    if shown_id.is_some_and(|id| id != anchor.export_id) {
        return Err(
            "The last photo export changed. Reopen this job before opening the folder.".into(),
        );
    }
    let relative = Path::new(STORE)
        .join(&anchor.job_id)
        .join(anchor.export_id.to_string());
    let (directory, manifest) = verify_package(root, &relative, &anchor)?;
    if read_anchor(root, project, draft)?.as_ref() != Some(&anchor) {
        return Err("The saved photo export receipt changed during verification.".into());
    }
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(draft) {
        return Err(
            "The selected Geometry job changed. Reopen it before opening the export.".into(),
        );
    }
    Ok(Some((anchor, directory, manifest)))
}

fn scoped_job(root: &Path, project: &str, id: &str, expected_revision: u64) -> R<Draft> {
    let draft = open_drafts(root, project)?
        .into_iter()
        .find(|row| row.id == id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(&draft, project, b"workflow") != expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    Ok(draft)
}

fn scoped_geometry(root: &Path, project: &str, id: &str, expected_revision: u64) -> R<Draft> {
    let draft = scoped_job(root, project, id, expected_revision)?;
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before accessing photo exports.".into());
    }
    Ok(draft)
}

// Keep diagnostics and user-authored text out: they may contain local paths.
fn slots(rows: &[Waiting]) -> Vec<Value> {
    rows.iter()
        .map(|w| json!({"itemId":w.item_id, "role":w.role}))
        .collect()
}

fn entry(e: &Entry) -> Value {
    json!({
        "itemId":e.item_id, "role":e.role, "purpose":e.purpose,
        "candidateId":e.candidate_id, "sha256":e.sha256,
        "pairedColorSha256":e.paired_color_sha256,
    })
}

pub(crate) fn export_for_mcp(
    root: &Path,
    project: &str,
    id: &str,
    expected_revision: u64,
) -> R<Value> {
    let draft = scoped_geometry(root, project, id, expected_revision)?;
    let (outcome, entries, sheet_map, _) = write_package(root, project, &draft, None).map_err(
        |_| "Photo export failed. Check the current inputs and managed folder in Geometry.",
    )?;
    let status = match outcome.id {
        None => "empty",
        Some(_) if outcome.waiting.is_empty() => "ready",
        Some(_) => "partial",
    };
    // Only the writer's generated, package-relative file names are exposed.
    // Never echo a source path or the absolute path used by the desktop UI.
    let entries: Vec<_> = entries
        .iter()
        .map(|e| {
            let mut row = entry(e);
            row["path"] = e.path.to_string_lossy().replace('\\', "/").into();
            row
        })
        .collect();
    Ok(json!({
        "projectId":project, "jobId":id, "workflowId":draft.workflow_id,
        "workflowRevision":expected_revision, "operationId":outcome.id,
        "directory":outcome.id.map(|op| format!("{STORE}/{id}/{op}")),
        "current":outcome.current, "status":status, "fileCount":outcome.files,
        "entries":entries, "waiting":slots(&outcome.waiting), "sheetMap":sheet_map,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GeometryHandoffRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    kind: String,
}

pub(crate) fn prepare_geometry_handoff(
    root:&Path, project:&str, request:GeometryHandoffRequest,
) -> R<Value> {
    if request.kind != "geometry" || request.project_id != project {
        return Err("Use kind geometry and the current exact project.".into());
    }
    let draft = scoped_geometry(root, project, &request.id, request.expected_revision)?;
    let (outcome, entries, sheet_map, handoff) =
        write_package(root, project, &draft, Some(request.expected_revision))?;
    let operation = outcome.id.ok_or("The Geometry handoff was not registered.")?;
    let handoff = handoff.ok_or("The Geometry manifest was not registered.")?;
    Ok(json!({
        "projectId":project,"jobId":draft.id,"workflowRevision":request.expected_revision,
        "operationId":operation,"kind":"geometry",
        "directory":format!("{STORE}/{}/{operation}",draft.id),
        "manifest":{"path":HANDOFF,"sha256":handoff.sha256,"bytes":handoff.bytes},
        "entries":handoff_entries(&entries,&outcome.waiting,&sheet_map),
        "waiting":slots(&outcome.waiting),
        "status":if outcome.waiting.is_empty() {"ready"} else {"partial"}
    }))
}

/// Project MCP: the physical export and the current job are independent
/// snapshots. Another export can replace the anchor without changing a single
/// byte of the job, so neither the revision nor the operation alone suffices.
pub(crate) fn read(
    root: &Path,
    project: &str,
    id: &str,
    expected_revision: u64,
    operation_id: &str,
) -> R<Value> {
    let operation = Uuid::try_parse(operation_id)
        .ok()
        .filter(|op| !op.is_nil() && op.to_string() == operation_id)
        .ok_or("Use the exact photo operationId from asset_job_get.")?;
    let draft = scoped_job(root, project, id, expected_revision)?;
    if !matches!(draft.stage, Stage::Geometry | Stage::Assembly) {
        return Err("Open Geometry or Assembly before reading a retained photo export.".into());
    }
    // No lease: even a missing project lock file must stay absent on a read.
    // Verify only the selected saved package, not neighboring directories.
    let history = read_history(root, project, &draft)?
        .ok_or("No photo exports are registered for this job.")?;
    let (position, anchor) = history.exports.iter().enumerate()
        .find(|(_, receipt)| receipt.export_id == operation)
        .ok_or("Not a retained registered photo export for this job.")?;
    let relative = Path::new(STORE).join(&draft.id).join(operation.to_string());
    let (_, manifest) = verify_package(root, &relative, anchor)
        .map_err(|_| "Photo export verification failed. Check the registered export in Geometry.")?;
    let plan = if draft.stage == Stage::Geometry {
        Some(make_plan(root, project, &draft)
            .map_err(|_| "Cannot verify the current photo inputs. Check the source and catalog.")?)
    } else {
        None
    };
    if read_history(root, project, &draft)?.as_ref() != Some(&history) {
        return Err("The registered photo history changed during verification.".into());
    }
    request::check_expected_read(root, project, &draft)?;
    let current = if let Some(plan) = &plan {
        position == 0 && plan_digest(plan)? == anchor.plan_sha256
    } else {
        false
    };
    let entries: Vec<_> = manifest.entries.iter().map(entry).collect();
    Ok(json!({
        "projectId":project, "jobId":id, "workflowId":draft.workflow_id,
        "workflowRevision":expected_revision, "operationId":operation,
        "current":current, "latest":position == 0,
        "status":if current { &manifest.status } else { "outdated" },
        "waiting":slots(plan.as_ref().map_or(manifest.waiting.as_slice(), |plan| plan.waiting.as_slice())),
        "receipt":{
            "verified":true, "manifestSha256":anchor.manifest_sha256,
            "status":manifest.status, "fileCount":manifest.files.len(),
            "entries":entries, "waiting":slots(&manifest.waiting),
            "sheetMapSha256":manifest.sheet_map.as_ref().map(|sheet| &sheet.sha256),
            "sheetMapInputFingerprint":manifest.sheet_map.as_ref().map(|sheet| &sheet.sheet_input_fingerprint),
            "geometryHandoffSha256":anchor.handoff.as_ref().map(|seal| &seal.sha256),
            "geometryHandoff":anchor.handoff.as_ref().map(|seal| json!({
                "kind":"geometry", "workflowRevision":seal.workflow_revision,
                "sha256":seal.sha256, "bytes":seal.bytes,
                "entries":handoff_entries(&manifest.entries,&manifest.waiting,&manifest.sheet_map),
            })),
        }
    }))
}

/// Recreate the exact missing managed package from the still-current sealed
/// originals. Never replace partial files, repair an altered folder, or
/// register a new operation. The detached receipt's bytes are the oracle.
pub(crate) fn recreate(
    root:&Path,project:&str,id:&str,expected_revision:u64,operation_id:&str,
)->R<Value> {
    let operation=Uuid::try_parse(operation_id).ok()
        .filter(|op|!op.is_nil() && op.to_string()==operation_id)
        .ok_or("Use the exact registered photo operation ID.")?;
    let draft=scoped_geometry(root,project,id,expected_revision)?;
    let _lease=request::lock_expected(root,project,&draft)?.into_lease();
    let anchor=read_anchor(root,project,&draft)?
        .filter(|r|r.export_id==operation)
        .ok_or("The exact photo export is no longer registered.")?;
    let plan=make_plan(root,project,&draft)?;
    if plan.files.is_empty() || plan_digest(&plan)?!=anchor.plan_sha256 {
        return Err("The original photo inputs are not the exact current plan. Nothing was recreated.".into());
    }
    let relative=Path::new(STORE).join(id).join(operation.to_string());
    let response=|restored|json!({
        "projectId":project,"jobId":id,"workflowRevision":expected_revision,"operationId":operation,
        "status":if restored{"recreated"}else{"already-intact"},"newOperationRegistered":false,
        "manifestSha256":anchor.manifest_sha256,"directory":format!("{STORE}/{id}/{operation}"),
    });
    if projects::checked(root,&relative)?.is_some() {
        verify_package(root,&relative,&anchor)
            .map_err(|_|"The existing photo package is incomplete or changed. It was not overwritten.")?;
        request::check_expected_read(root,project,&draft)?;
        if read_anchor(root,project,&draft)?.as_ref()!=Some(&anchor) {
            return Err("The registered receipt changed during verification.".into());
        }
        return Ok(response(false));
    }
    let parent=export_parent(root,id)?;
    let folder=root.join(parent);
    let stage=tempfile::Builder::new().prefix(".restoring-").tempdir_in(&folder).map_err(err)?;
    fill_staging(root,project,&draft,operation,&plan,stage.path(),
        anchor.handoff.as_ref().map(|handoff| handoff.workflow_revision))?;
    verify_package(root,stage.path().strip_prefix(root).map_err(err)?,&anchor)
        .map_err(|_|"Package bytes no longer match the exact receipt. Nothing was recreated.")?;
    request::check_expected_read(root,project,&draft)?;
    if read_anchor(root,project,&draft)?.as_ref()!=Some(&anchor)
        || make_plan(root,project,&draft)?!=plan
        || projects::directory(&folder)?!=folder
        || projects::checked(root,&relative)?.is_some() {
        return Err("The source, receipt, or destination changed. Nothing was recreated.".into());
    }
    let directory=root.join(relative);
    crate::production::publish_reference_folder(stage.path(),&directory).map_err(err)?;
    projects::sync_dir(&folder);
    Ok(response(true))
}

/// Explicit recovery is displayed only for a wholly missing saved directory
/// whose exact current plan can be rebuilt. This probe never creates files.
pub(crate) fn restore_offer(root:&Path,project:&str,draft:&Draft)->R<Option<Uuid>> {
    request::check_expected_read(root,project,draft)?;
    let Some(anchor)=read_anchor(root,project,draft)? else{return Ok(None);};
    let relative=Path::new(STORE).join(&draft.id).join(anchor.export_id.to_string());
    if projects::checked(root,&relative)?.is_some(){return Ok(None);}
    let plan=make_plan(root,project,draft)?;
    request::check_expected_read(root,project,draft)?;
    if read_anchor(root,project,draft)?.as_ref()!=Some(&anchor)
        || projects::checked(root,&relative)?.is_some()
        || plan.files.is_empty() || plan_digest(&plan)?!=anchor.plan_sha256 {
        return Ok(None);
    }
    Ok(Some(anchor.export_id))
}

pub(crate) fn recreate_for_desktop(
    root:&Path,project:&str,draft:&Draft,operation:Uuid,
)->R<Option<Outcome>> {
    recreate(root,project,&draft.id,revision(draft,project,b"workflow"),&operation.to_string())?;
    latest(root,project,draft,Some(operation))
}
