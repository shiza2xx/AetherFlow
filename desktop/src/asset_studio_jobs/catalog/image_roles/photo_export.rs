//! Geometry photo handoff: export original, accepted bytes, not thumbnails.
use super::{candidate::AcceptedColor, depth_request, request, shared_sheet, *};
use std::collections::BTreeMap;
mod receipt;
pub(crate) use receipt::{export_for_mcp, prepare_geometry_handoff, GeometryHandoffRequest, latest, latest_linked, read, recorded_id, recorded_ids, recreate, restore_offer, recreate_for_desktop};

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

const STORE: &str = "asset-studio-photo-exports";
const HANDOFF: &str = "handoff.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Waiting {
    pub item_name: String,
    pub role: String,
    pub reason: String,
    item_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub directory: Option<PathBuf>,
    pub files: usize,
    pub waiting: Vec<Waiting>,
    pub id: Option<Uuid>,
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileReceipt {
    path: PathBuf,
    bytes: u64,
    sha256: String,
    candidate_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct File {
    source: PathBuf,
    receipt: FileReceipt,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    item_id: Uuid,
    item_name: String,
    role: String,
    purpose: String,
    path: PathBuf,
    sha256: String,
    candidate_id: Uuid,
    paired_color_sha256: Option<String>,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Plan {
    files: BTreeMap<PathBuf, File>,
    entries: Vec<Entry>,
    waiting: Vec<Waiting>,
    sheet_map: Option<SheetMap>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SheetMap {
    path: PathBuf,
    sha256: String,
    sheet_input_fingerprint: String,
}

struct Owner<'a> {
    id: Uuid,
    name: &'a str,
}

impl Plan {
    fn missing(&mut self, item: &Owner<'_>, role: &str, reason: impl Into<String>) {
        self.waiting.push(Waiting {
            item_id: item.id,
            item_name: item.name.into(),
            role: role.into(),
            reason: reason.into(),
        });
    }

    fn file(&mut self, file: File) -> R<()> {
        let path = file.receipt.path.clone();
        match self.files.entry(path) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(file);
            }
            std::collections::btree_map::Entry::Occupied(slot) if slot.get() == &file => {}
            _ => return Err("Two different references would use the same export path.".into()),
        }
        Ok(())
    }

    fn attach(
        &mut self,
        owner: &Owner<'_>,
        role: &str,
        purpose: &'static str,
        file: File,
        paired: Option<String>,
    ) -> R<()> {
        self.entries.push(Entry {
            item_id: owner.id,
            item_name: owner.name.into(),
            role: role.into(),
            purpose: purpose.into(),
            path: file.receipt.path.clone(),
            sha256: file.receipt.sha256.clone(),
            candidate_id: file.receipt.candidate_id,
            paired_color_sha256: paired,
        });
        self.file(file)
    }
}

fn file(path: PathBuf, source: PathBuf, candidate_id: Uuid, bytes: u64, sha256: &str) -> File {
    File {
        source,
        receipt: FileReceipt {
            path,
            candidate_id,
            bytes,
            sha256: sha256.into(),
        },
    }
}

// Short readable names, with full immutable master identity for portable collision safety.
fn photo_path(folder: &str, item: &Owner<'_>, role: &str, ext: &str) -> PathBuf {
    let label: String = item
        .name
        .chars()
        .take(40)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let role = role.split(':').next_back().expect("nonempty role");
    let name = label.trim_matches('-');
    Path::new(folder).join(format!(
        "{}-{role}-{}.{ext}",
        if name.is_empty() { "item" } else { name },
        item.id
    ))
}

fn color_file(root: &Path, owner: &Owner<'_>, role: &str, color: &AcceptedColor) -> R<File> {
    let ext = color
        .path
        .extension()
        .and_then(|v| v.to_str())
        .filter(|v| matches!(*v, "png" | "jpg" | "jpeg" | "webp"))
        .ok_or("Unsupported accepted color file extension.")?;
    Ok(file(
        photo_path("colored", owner, role, ext),
        color
            .path
            .strip_prefix(root)
            .map_err(|_| "Invalid accepted color path.")?
            .into(),
        color.id,
        color.bytes,
        &color.sha256,
    ))
}

fn make_plan(root: &Path, project: &str, draft: &Draft) -> R<Plan> {
    require_images_catalog(draft)?;
    let inputs = request::verified_inputs(root, draft)?;
    let mut result = Plan::default();
    let requirements = accepted_requirements(draft);
    for req in &requirements {
        let item = retained_items(draft)
            .iter()
            .find(|i| i.id == Some(req.item_id))
            .ok_or("Missing accepted photo export master.")?;
        let owner = Owner {
            id: req.item_id,
            name: &req.name,
        };
        for role in &req.color_roles {
            let preview = request::render_with_plan(
                root,
                project,
                draft,
                request::Target {
                    item_id: req.item_id,
                    role: role.clone(),
                },
                inputs.as_deref(),
            )?;
            let color = draft
                .color_candidates
                .checked_accepted(root, &draft.id, &preview);
            let depth_role = role
                .strip_prefix("image:")
                .map(|view| format!("depth:{view}"));
            let module = item.route == Route::Module;
            let with_depth = module && item_depth(draft, item);
            match color {
                Ok(color) => {
                    let source = color_file(root, &owner, role, &color)?;
                    result.attach(&owner, role, "texturing-reference", source.clone(), None)?;
                    if module && !with_depth {
                        result.attach(&owner, role, "geometry-view", source, None)?;
                    } else if let Some(depth_role) = depth_role.filter(|_| with_depth) {
                        let target = depth_request::Target {
                            item_id: req.item_id,
                            role: depth_role.clone(),
                        };
                        let (_, lineage) =
                            depth_request::binding(project, draft, &target, role, &color)?;
                        match draft
                            .depth_candidates
                            .checked_accepted(root, &draft.id, &target, &lineage)
                        {
                            Ok(depth) => result.attach(
                                &owner,
                                &depth_role,
                                "geometry-view",
                                file(
                                    photo_path("depth-map", &owner, &depth_role, "png"),
                                    depth.path,
                                    depth.id,
                                    depth.bytes,
                                    &depth.sha256,
                                ),
                                Some(color.sha256),
                            )?,
                            Err(why) => result.missing(&owner, &depth_role, why),
                        }
                    }
                }
                Err(why) => {
                    result.missing(&owner, role, why);
                    if let Some(depth_role) = depth_role.filter(|_| with_depth) {
                        result.missing(
                            &owner,
                            &depth_role,
                            "Accept the corresponding color view first.",
                        );
                    }
                }
            }
        }
    }

    if shared_sheet::applicable(draft) {
        match shared_sheet::for_photo_export(root, project, draft, inputs.as_deref()) {
            Ok(sheet) => {
                let folder = if sheet.members.iter().any(|(_, _, depth)| depth.is_some()) {
                    "depth-map"
                } else {
                    "colored"
                };
                let sheet_path = Path::new(folder).join("shared-props-geometry-sheet.png");
                let map_path = PathBuf::from("sheet-map.json");
                result.file(file(
                    map_path.clone(),
                    sheet.map.path,
                    sheet.id,
                    sheet.map.bytes,
                    &sheet.map.sha256,
                ))?;
                result.sheet_map = Some(SheetMap {
                    path: map_path,
                    sha256: sheet.map.sha256,
                    sheet_input_fingerprint: sheet.fingerprint,
                });
                for (id, name, depth) in sheet.members {
                    let owner = Owner { id, name: &name };
                    result.attach(
                        &owner,
                        "sheet",
                        "shared-geometry-sheet",
                        file(
                            sheet_path.clone(),
                            sheet.png.path.clone(),
                            sheet.id,
                            sheet.png.bytes,
                            &sheet.png.sha256,
                        ),
                        None,
                    )?;
                    // Electron includes only the companion Front depths used by
                    // this accepted sheet, never every pending or saved prop depth.
                    if let Some(depth) = depth {
                        let preview = request::render_with_plan(
                            root,
                            project,
                            draft,
                            request::Target {
                                item_id: id,
                                role: "image:front".into(),
                            },
                            inputs.as_deref(),
                        )?;
                        let color = draft
                            .color_candidates
                            .checked_accepted(root, &draft.id, &preview)?;
                        result.attach(
                            &owner,
                            "depth:front",
                            "geometry-view",
                            file(
                                photo_path("depth-map", &owner, "depth:front", "png"),
                                depth.path,
                                depth.id,
                                depth.bytes,
                                &depth.sha256,
                            ),
                            Some(color.sha256),
                        )?;
                    }
                }
            }
            Err(why) => {
                for item in retained_items(draft)
                    .iter()
                    .filter(|i| i.route == Route::SharedProp)
                {
                    result.missing(
                        &Owner {
                            id: item.id.ok_or("Missing shared master ID.")?,
                            name: &item.name,
                        },
                        "sheet",
                        why.clone(),
                    );
                }
            }
        }
    }
    Ok(result)
}

// A module click depends on the exact accepted Front and all other exported
// color and enabled depth roles for that module, not on the export UUID itself.
fn module_lineages(draft: &Draft, plan: &Plan) -> R<BTreeMap<Uuid, String>> {
    let mut bindings = BTreeMap::new();
    for item in retained_items(draft)
        .iter()
        .filter(|i| i.route == Route::Module)
    {
        let id = item.id.ok_or("Missing module identity.")?;
        let roles: Vec<_> = plan.entries.iter().filter(|e| e.item_id == id).collect();
        let depth = item_depth(draft, item);
        let role = if depth { "depth:front" } else { "image:front" };
        if !roles
            .iter()
            .any(|e| e.role == role && e.purpose == "geometry-view")
        {
            continue;
        }
        let missing: Vec<_> = plan
            .waiting
            .iter()
            .filter(|r| r.item_id == id)
            .map(|w| &w.role)
            .collect();
        let material =
            serde_json::to_vec(&(&draft.id, &draft.workflow_id, id, depth, roles, missing))
                .map_err(err)?;
        let mut sha = Sha256::new();
        sha.update(b"asset-studio/module-return/v1\0");
        sha.update(material);
        bindings.insert(id, format!("{:x}", sha.finalize()));
    }
    Ok(bindings)
}

pub(in crate::asset_studio_jobs) fn current_module_lineages(
    root: &Path,
    project: &str,
    draft: &Draft,
) -> R<BTreeMap<Uuid, String>> {
    module_lineages(draft, &make_plan(root, project, draft)?)
}

/// Only original-color guidance; depth and exported filesystem paths are not
/// color references. Bind this result to the same approved Module lineage.
pub(super) fn module_color_pins(
    root: &Path,
    project: &str,
    draft: &Draft,
    item: Uuid,
    expected_lineage: &str,
) -> R<Vec<serde_json::Value>> {
    let plan = make_plan(root, project, draft)?;
    if module_lineages(draft,&plan)?.get(&item).map(String::as_str) != Some(expected_lineage) {
        return Err("The approved Module reference lineage changed.".into());
    }
    let source = draft.source.as_ref().ok_or("Missing source image.")?;
    let [(_, sha256, bytes), _] = source.members(&draft.id);
    let mut output = vec![serde_json::json!({"role":"original","sha256":sha256,"bytes":bytes})];
    for entry in plan.entries.iter().filter(|e| e.item_id == item
        && e.purpose == "texturing-reference" && e.role.starts_with("image:"))
    {
        output.push(serde_json::json!({
            "role":entry.role,"acceptedCandidateId":entry.candidate_id,"sha256":entry.sha256
        }));
    }
    Ok(output)
}

pub(super) fn module_inputs(
    root: &Path,
    project: &str,
    draft: &Draft,
    shown_export: Option<Uuid>,
) -> R<(Uuid, BTreeMap<Uuid, String>)> {
    let (export, bindings) = module_review_inputs(root, project, draft, shown_export)?;
    let export =
        export.ok_or("Export the current accepted reference photos before importing a module.")?;
    Ok((export, bindings))
}

pub(super) fn module_review_inputs(
    root: &Path,
    project: &str,
    draft: &Draft,
    shown_export: Option<Uuid>,
) -> R<(Option<Uuid>, BTreeMap<Uuid, String>)> {
    let plan = make_plan(root, project, draft)?;
    let bindings = module_lineages(draft, &plan)?;
    let export = receipt::latest_draft(root, project, draft, shown_export, Some(plan))?
        .filter(|out| out.current && out.files > 0)
        .and_then(|r| r.id);
    Ok((export, bindings))
}

fn export_parent(root: &Path, job: &str) -> R<PathBuf> {
    let mut path = PathBuf::new();
    for piece in [STORE, job] {
        path.push(piece);
        match projects::checked(root, &path)? {
            Some(m) if m.is_dir() => {}
            None => {
                fs::create_dir(root.join(&path)).map_err(err)?;
                projects::sync_dir(&root.join(path.parent().unwrap_or(Path::new(""))));
            }
            _ => return Err("Unsafe photo export folder.".into()),
        }
    }
    Ok(path)
}

pub(crate) fn export(root: &Path, project: &str, expected: &Draft) -> R<Outcome> {
    write_package(root, project, expected, None).map(|(outcome, _, _, _)| outcome)
}

// Return the mapping from this exact publication, not a second read of "latest":
// another explicit export can replace the anchor as soon as the lease is dropped.
fn write_package(
    root: &Path,
    project: &str,
    expected: &Draft,
    handoff_revision: Option<u64>,
) -> R<(Outcome, Vec<Entry>, Option<SheetMap>, Option<receipt::HandoffSeal>)> {
    if expected.stage != Stage::Geometry {
        return Err("Open Geometry before exporting photos.".into());
    }
    let _lease = request::lock_expected(root, project, expected)?.into_lease();
    let planned = make_plan(root, project, expected)?;
    if handoff_revision.is_some() && handoff_entries(&planned.entries,&planned.waiting,&planned.sheet_map).is_empty() {
        return Err("No complete accepted Geometry inputs are eligible for handoff.".into());
    }
    if planned.files.is_empty() {
        let empty = Outcome {
            directory: None,
            files: 0,
            waiting: planned.waiting,
            id: None,
            current: true,
        };
        return Ok((empty, vec![], None, None));
    }
    let index = receipt::index_for_write(root, &expected.id)?;
    let parent = export_parent(root, &expected.id)?;
    let folder = root.join(&parent);
    let stage = tempfile::Builder::new()
        .prefix(".staging-")
        .tempdir_in(&folder)
        .map_err(err)?;
    let id = Uuid::new_v4();
    let relative = parent.join(id.to_string());
    fill_staging(root,project,expected,id,&planned,stage.path(),handoff_revision)?;
    let anchor = receipt::Anchor::from_export(root, project, expected, id, stage.path(), &planned, handoff_revision)?;
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(expected)
        || make_plan(root, project, expected)? != planned
    {
        return Err("The job or selected photos changed during export. Try again.".into());
    }
    if projects::checked(root, &relative)?.is_some() {
        return Err("The photo export folder already exists.".into());
    }
    let directory = root.join(relative);
    if projects::directory(&folder)? != folder {
        return Err("Unsafe photo export folder.".into());
    }
    crate::production::publish_reference_folder(stage.path(), &directory).map_err(err)?;
    projects::sync_dir(&folder);
    if let Err(error) = anchor.register(root, &index, expected) {
        fs::remove_dir_all(&directory).map_err(|cleanup|
            format!("The export could not be registered ({error}); its unregistered folder also could not be removed ({cleanup}).")
        )?;
        projects::sync_dir(&folder);
        return Err(error);
    }
    let outcome = Outcome {
        directory: Some(directory),
        files: planned.files.len(),
        waiting: planned.waiting,
        id: Some(id),
        current: true,
    };
    Ok((outcome, planned.entries, planned.sheet_map, anchor.handoff))
}

fn handoff_entries(entries: &[Entry], waiting: &[Waiting], sheet_map: &Option<SheetMap>) -> Vec<Value> {
    let waiting: std::collections::BTreeSet<_> = waiting.iter().map(|w| w.item_id).collect();
    entries.iter().filter(|e|
        matches!(e.purpose.as_str(), "geometry-view" | "shared-geometry-sheet")
        && !waiting.contains(&e.item_id)
    ).map(|e| {
        let mut dependencies = Vec::new();
        if e.role == "sheet" {
            if let Some(map) = sheet_map {
                dependencies.push(json!({"path":map.path,"hash":map.sha256}));
            }
        }
        json!({
            "itemId":e.item_id,"itemName":e.item_name,"role":e.role,"artifactId":e.candidate_id,
            "hash":e.sha256,"path":e.path.to_string_lossy().replace('\\', "/"),
            "dependencies":dependencies,"pairedColorSha256":e.paired_color_sha256
        })
    }).collect()
}

fn fill_staging(
    root:&Path,project:&str,expected:&Draft,id:Uuid,planned:&Plan,stage:&Path,
    handoff_revision:Option<u64>,
)->R<()> {
    for directory in ["colored", "depth-map"] {
        fs::create_dir(stage.join(directory)).map_err(err)?;
    }
    for f in planned.files.values() {
        let source = projects::open_regular_member(root, &f.source)?;
        let dest = stage.join(&f.receipt.path);
        let mut target = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(err)?;
        let (_, actual) = projects::stream(source, &mut target, f.receipt.bytes)?;
        if actual != f.receipt.sha256 {
            return Err(format!(
                "Source changed while exporting {}.",
                f.receipt.path.display()
            ));
        }
        target.sync_all().map_err(err)?;
    }
    let receipt = json!({
        "schemaVersion": 1, "jobId": expected.id, "workflowId": expected.workflow_id,
        "exportId": id, "projectId": project, "status": if planned.waiting.is_empty() { "ready" } else { "partial" },
        "entries": planned.entries, "waiting": planned.waiting, "sheetMap": planned.sheet_map,
        "files": planned.files.values().map(|f| &f.receipt).collect::<Vec<_>>(),
    });
    projects::write_json(stage, "photos.json", &receipt, true)?;
    if let Some(revision) = handoff_revision {
        let entries = handoff_entries(&planned.entries,&planned.waiting,&planned.sheet_map);
        if entries.is_empty() { return Err("No complete accepted Geometry inputs are eligible for handoff.".into()); }
        let handoff = json!({
            "schemaVersion":1,"projectId":project,"jobId":expected.id,"operationId":id,
            "kind":"geometry","workflowRevision":revision,"entries":entries,
            "waiting":planned.waiting,"sheetMap":planned.sheet_map,
        });
        projects::write_json(stage, HANDOFF, &handoff, true)?;
    }
    for directory in ["colored", "depth-map"] {
        projects::sync_dir(&stage.join(directory));
    }
    Ok(())
}
