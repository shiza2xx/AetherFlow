//! Saved, exact UV/surface baseline from the approved managed Stage 14 BLEND.
use super::{groups::*, rig::RigMcpScope, *};
use crate::projects;
use serde_json::json;
use std::time::Duration;

mod restore;
pub(crate) use restore::{
    SurfaceRestoreRequest, allowed_restore_payload, backup_restores, restore_surface,
};

const SCRIPT: &str = "stage14_surface_capture.py";
const MASK_HELPER: &str = "stage14_uv_mask.py";
const PROFILE: &str = "native-character-uv-surface-capture";
const MAX_SNAPSHOT: u64 = 64 * 1024 * 1024;
const MAX_OBJECTS: usize = 96;
const MAX_CORNERS: usize = 360_000;
const MAX_UV_POINTS: usize = 1_200_000;
const MAX_LAYERS: usize = 8;
const MAX_MATERIALS: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct SurfaceRequest {
    pub project_id: String,
    pub character_id: String,
    pub expected_revision: u64,
    pub expected_blend_sha256: String,
}

fn name(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.chars().count() <= max && !s.chars().any(char::is_control)
}
impl SurfaceRequest {
    fn scope<'a>(&'a self, root: &'a Path) -> R<RigMcpScope<'a>> {
        RigMcpScope::new(
            root,
            &self.project_id,
            &self.character_id,
            self.expected_revision,
        )
    }

    fn checked(&self, root: &Path) -> R<(Route, Artifact)> {
        if !valid_digest(&self.expected_blend_sha256) {
            return Err("Supply the saved approved BLEND SHA-256.".into());
        }
        let (_, route) = self.scope(root)?.load()?;
        if route.completed != uv_mask::AT_STAGE || route.pending_character_correction().is_some() {
            return Err(
                "Open Texture repair and finish any pending Workbench review first.".into(),
            );
        }
        let source = route
            .accepted_character_correction()
            .map(|c| &c.model)
            .or_else(|| route.returned_rig().map(|r| &r.model))
            .filter(|a| a.extension == "blend" && a.sha256 == self.expected_blend_sha256)
            .ok_or("The exact approved Texture repair BLEND changed.")?
            .clone();
        Ok((route, source))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Surface {
    format: u8,
    profile: String,
    source_hash: String,
    meshes: BTreeMap<String, MeshSurface>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MeshSurface {
    topology_fingerprint: String,
    vertices: usize,
    edges: usize,
    faces: usize,
    corners: usize,
    uv_layers: BTreeMap<String, Vec<[f64; 2]>>,
    #[serde(default)]
    uv_layer_order: Option<Vec<String>>,
    active_uv_layer: Option<String>,
    render_uv_layer: Option<String>,
    material_slots: Vec<MaterialBinding>,
    face_material_indices: Vec<usize>,
    corner_normals: Vec<[f64; 3]>,
    has_custom_normals: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaterialBinding {
    name: Option<String>,
    link: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Proof {
    format: u8,
    profile: String,
    input_hash: String,
    output_hash: String,
    objects: usize,
    corners: usize,
    uv_points: usize,
    autoexec: String,
}

impl MeshSurface {
    fn verify(&self) -> R<()> {
        if !valid_digest(&self.topology_fingerprint)
            || !(3..=MAX_CORNERS).contains(&self.corners)
            || !(3..=MAX_CORNERS).contains(&self.vertices)
            || !(3..=MAX_CORNERS * 2).contains(&self.edges)
            || self.faces == 0
            || self.faces > self.corners / 3
            || self.uv_layers.len() > MAX_LAYERS
            || self.uv_layer_order.as_ref().is_some_and(|order| {
                order.len() != self.uv_layers.len()
                    || order.iter().collect::<std::collections::BTreeSet<_>>()
                        != self.uv_layers.keys().collect()
            })
            || self.material_slots.len() > MAX_MATERIALS
            || self.face_material_indices.len() != self.faces
            || self
                .face_material_indices
                .iter()
                .any(|&i| i >= self.material_slots.len().max(1))
            || self.corner_normals.len() != self.corners
            || self.material_slots.iter().any(|m| {
                m.name.as_ref().is_some_and(|s| !name(s, 160))
                    || !matches!(m.link.as_str(), "OBJECT" | "DATA")
            })
            || [&self.active_uv_layer, &self.render_uv_layer]
                .into_iter()
                .flatten()
                .any(|s| !self.uv_layers.contains_key(s))
            || self.uv_layers.iter().any(|(s, uv)| {
                !name(s, 120)
                    || uv.len() != self.corners
                    || uv.iter().flatten().any(|v| !v.is_finite())
            })
            || self.corner_normals.iter().any(|v| {
                v.iter().any(|x| !x.is_finite()) || v.iter().map(|x| x * x).sum::<f64>() > 1.0003
            })
        {
            return Err(
                "The captured surface does not contain valid exact corner or material mappings."
                    .into(),
            );
        }
        Ok(())
    }
}

impl Proof {
    fn verify(&self, data: &[u8], source: &str) -> R<serde_json::Value> {
        if self.format != 1
            || self.profile != PROFILE
            || self.autoexec != "disabled-by-runner"
            || self.input_hash != source
            || !valid_digest(source)
            || self.output_hash != digest(data)
            || !(1..=MAX_OBJECTS).contains(&self.objects)
            || !(3..=MAX_CORNERS).contains(&self.corners)
            || self.uv_points > MAX_UV_POINTS
            || data.len() as u64 > MAX_SNAPSHOT
        {
            return Err("The surface-capture receipt did not match the approved source.".into());
        }
        let surface: Surface = serde_json::from_slice(data).map_err(err)?;
        if surface.format != 1
            || surface.profile != PROFILE
            || surface.source_hash != source
            || surface.meshes.len() != self.objects
        {
            return Err("The saved surface snapshot does not match its receipt.".into());
        }
        let mut rows = vec![];
        let (mut corners, mut points) = (0usize, 0usize);
        for (mesh_name, mesh) in &surface.meshes {
            if !name(mesh_name, 160) {
                return Err("A captured mesh name is invalid.".into());
            }
            mesh.verify()?;
            corners += mesh.corners;
            points += mesh.corners * mesh.uv_layers.len();
            if corners > MAX_CORNERS || points > MAX_UV_POINTS {
                return Err("The captured mesh data exceeded the exact corner budget.".into());
            }
            rows.push(
                json!({"object":mesh_name,"topologyFingerprint":mesh.topology_fingerprint,
                "faces":mesh.faces,"corners":mesh.corners,
                "uvLayerNames":mesh.uv_layers.keys().collect::<Vec<_>>(),
                "materialSlots":mesh.material_slots.len(),"customNormals":mesh.has_custom_normals}),
            );
        }
        if corners != self.corners || points != self.uv_points {
            return Err("The captured corner counts did not match the receipt.".into());
        }
        Ok(json!(rows))
    }
}

struct Pending {
    bytes: Vec<u8>,
    proof: Proof,
    route: Route,
    source: Artifact,
    pin: fs::Metadata,
}
fn run_capture(work: &Path, input: &Path, sha: &str) -> R<(Vec<u8>, Proof)> {
    let output = work.join("surface.json");
    let report = work.join("surface-report.json");
    write_json(
        &work.join("surface-request.json"),
        &json!({
            "source":input,"inputHash":sha,"output":output,"report":report,
        }),
    )?;
    let args = [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "--threads",
        "1",
        "--python-exit-code",
        "2",
        "--python",
        SCRIPT,
        "--",
        "surface-request.json",
    ]
    .map(std::ffi::OsStr::new);
    run_blender(work, &args, "surface.log", Duration::from_secs(90))?;
    let proof: Proof = serde_json::from_value(json_read(&report, 32 * 1024)?).map_err(err)?;
    let opened = marked(&output)?;
    let size = opened.metadata().map_err(err)?.len();
    if size == 0 || size > MAX_SNAPSHOT {
        return Err("The captured surface file is outside the expected size.".into());
    }
    let mut bytes = vec![];
    projects::stream(opened, &mut bytes, size)?;
    proof.verify(&bytes, sha)?;
    Ok((bytes, proof))
}

fn capture(root: &Path, req: &SurfaceRequest) -> R<Pending> {
    let (route, source) = req.checked(root)?;
    let temp = tempfile::Builder::new()
        .prefix("af-uv-surface-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let input = work.join("input.blend");
    let output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&input)
        .map_err(err)?;
    let pin = req
        .scope(root)?
        .verify(&source, output, "approved surface BLEND")?;
    fs::write(
        work.join(SCRIPT),
        include_str!("stage14_surface_capture.py"),
    )
    .map_err(err)?;
    fs::write(work.join(MASK_HELPER), include_str!("stage14_uv_mask.py")).map_err(err)?;
    let (bytes, proof) = run_capture(&work, &input, &source.sha256)?;
    Ok(Pending {
        bytes,
        proof,
        route,
        source,
        pin,
    })
}

const PREFIX: &str = "uv-surface-";
const SNAPSHOT: &str = "surface.json";
const RECEIPT: &str = "receipt.json";
const MAX_RESULTS: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Receipt {
    format: u8,
    character_id: String,
    route_revision: u64,
    snapshot_bytes: u64,
    proof: Proof,
}

pub(crate) fn allowed_surface_payload(card: &str, package: &str, file: &str) -> bool {
    crate::characters::valid_id(card)
        && package.strip_prefix(PREFIX).is_some_and(valid_digest)
        && matches!(file, SNAPSHOT | RECEIPT)
}

fn relative(card: &str) -> PathBuf {
    Path::new("characters").join(card)
}

fn listed(root: &Path, card: &str) -> R<Vec<String>> {
    let member = relative(card);
    let Some(meta) = projects::checked(root, &member)? else {
        return Ok(vec![]); // Legacy empty portable cards have no folder.
    };
    if !meta.is_dir() {
        return Err("The exact Character workspace is not an ordinary directory.".into());
    }
    let mut list = Vec::new();
    for (i, entry) in fs::read_dir(root.join(member)).map_err(err)?.enumerate() {
        if i >= 4096 {
            return Err("The character workspace has too many members to verify.".into());
        }
        let entry = entry.map_err(err)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(PREFIX) {
            continue;
        }
        if !allowed_surface_payload(card, name, RECEIPT) || list.len() >= MAX_RESULTS {
            return Err("Invalid or oversized UV surface snapshot history.".into());
        }
        list.push(name.to_owned());
    }
    Ok(list)
}

fn read(root: &Path, path: &Path, limit: u64) -> R<(Vec<u8>, String)> {
    let file = projects::open_regular_member(root, path)?;
    let len = file.metadata().map_err(err)?.len();
    if len == 0 || len > limit {
        return Err("The saved surface snapshot package exceeds the expected file size.".into());
    }
    let mut bytes = vec![];
    let (_, sha) = projects::stream(file, &mut bytes, len)?;
    Ok((bytes, sha))
}

fn check_package(
    root: &Path,
    card: &str,
    leaf: &str,
    route: &Route,
) -> R<(Receipt, serde_json::Value, [(PathBuf, String); 2])> {
    if !allowed_surface_payload(card, leaf, RECEIPT) {
        return Err("Use an exact saved surface snapshot ID.".into());
    }
    let folder = relative(card).join(leaf);
    let receipt_path = folder.join(RECEIPT);
    let (meta, receipt_sha) = read(root, &receipt_path, 32 * 1024)?;
    let receipt: Receipt = serde_json::from_slice(&meta).map_err(err)?;
    if leaf.strip_prefix(PREFIX) != Some(receipt_sha.as_str())
        || receipt.format != 1
        || receipt.character_id != card
        || receipt.route_revision > route.revision
        || !route
            .rig_artifacts()
            .chain(route.polish_artifacts())
            .any(|a| a.extension == "blend" && a.sha256 == receipt.proof.input_hash)
    {
        return Err("The exact surface snapshot owner or approved source is not retained.".into());
    }
    let file = folder.join(SNAPSHOT);
    let (data, hash) = read(root, &file, MAX_SNAPSHOT)?;
    if receipt.snapshot_bytes != data.len() as u64 || receipt.proof.output_hash != hash {
        return Err("The surface snapshot did not match the saved checksum.".into());
    }
    let summary = receipt.proof.verify(&data, &receipt.proof.input_hash)?;
    Ok((
        receipt,
        summary,
        [(receipt_path, receipt_sha), (file, hash)],
    ))
}

pub(crate) fn backup_surfaces(root: &Path, card: &str, route: &Route) -> R<Vec<(PathBuf, String)>> {
    listed(root, card)?
        .iter()
        .map(|leaf| check_package(root, card, leaf, route).map(|(_, _, files)| files))
        .collect::<R<Vec<_>>>()
        .map(|all| all.into_iter().flatten().collect())
}

pub(crate) fn save_surface(root: &Path, req: &SurfaceRequest) -> R<serde_json::Value> {
    req.checked(root)?;
    let dir = root.join(relative(&req.character_id));
    let _worker = projects::lease(&dir, ".uv-surface-worker.lock")
        .map_err(|_| "A surface snapshot is already being prepared for this character.")?;
    let Pending {
        bytes,
        proof,
        route,
        source,
        pin,
    } = capture(root, req)?;
    let _catalog = projects::lease(root, ".characters.lock")?;
    let _route = route.guard(&dir)?;
    let (latest, active) = req.checked(root)?;
    if latest != route
        || active != source
        || !crate::viewer_inspect::same_object(
            &pin,
            &req.scope(root)?
                .verify(&source, io::sink(), "approved surface BLEND")?,
        )
    {
        return Err("The exact surface source changed before saving. Capture it again.".into());
    }
    let receipt = Receipt {
        format: 1,
        character_id: req.character_id.clone(),
        route_revision: req.expected_revision,
        snapshot_bytes: bytes.len() as u64,
        proof,
    };
    let meta = serde_json::to_vec_pretty(&receipt).map_err(err)?;
    let id = digest(&meta);
    let leaf = format!("{PREFIX}{id}");
    let names = listed(root, &req.character_id)?;
    let already = names.contains(&leaf);
    if !already {
        if names.len() >= MAX_RESULTS {
            return Err(
                "This character already has the maximum number of saved surface snapshots.".into(),
            );
        }
        uv_mask::publish_surface_sidecar(
            &dir,
            dir.join(&leaf),
            [(SNAPSHOT, bytes.as_slice()), (RECEIPT, meta.as_slice())],
        )?;
    }
    let (saved, summary, files) = check_package(root, &req.character_id, &leaf, &route)?;
    if saved != receipt {
        return Err("Saved surface snapshot receipt did not match the capture.".into());
    }
    Ok(json!({
        "id":id,"projectId":req.project_id,"characterId":req.character_id,
        "revision":req.expected_revision,"alreadySaved":already,"proof":saved.proof,"meshes":summary,
        "files":files.iter().map(|(path,sha)|json!({
            "projectFile":path.to_string_lossy().replace('\\',"/"),"sha256":sha,
        })).collect::<Vec<_>>(),
        "modelChanged":false
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_surface_receipt_refuses_wrong_corner_counts_and_uv_binding() {
        let hash = "a".repeat(64);
        let mut state = json!({"format":1,"profile":PROFILE,"sourceHash":hash,"meshes":{"Test Mesh":{
            "topologyFingerprint":"b".repeat(64),"vertices":3,"edges":3,"faces":1,"corners":3,
            "uvLayers":{"UV":[[0.,0.],[1.,0.],[0.,1.]]},"activeUvLayer":"UV","renderUvLayer":"UV",
            "materialSlots":[{"name":"Sample","link":"DATA"}],"faceMaterialIndices":[0],
            "cornerNormals":[[0.,0.,1.],[0.,0.,1.],[0.,0.,1.]],"hasCustomNormals":false
        }}});
        let proof = |bytes: &[u8]| Proof {
            format: 1,
            profile: PROFILE.into(),
            input_hash: hash.clone(),
            output_hash: digest(bytes),
            objects: 1,
            corners: 3,
            uv_points: 3,
            autoexec: "disabled-by-runner".into(),
        };
        let bytes = serde_json::to_vec(&state).unwrap();
        assert!(proof(&bytes).verify(&bytes, &hash).is_ok());
        state["meshes"]["Test Mesh"]["renderUvLayer"] = json!("foreign");
        let bytes = serde_json::to_vec(&state).unwrap();
        assert!(proof(&bytes).verify(&bytes, &hash).is_err());
        state["meshes"]["Test Mesh"]["renderUvLayer"] = json!("UV");
        state["meshes"]["Test Mesh"]["cornerNormals"] = json!([[0., 0., 1.], [0., 0., 1.]]);
        let bytes = serde_json::to_vec(&state).unwrap();
        assert!(proof(&bytes).verify(&bytes, &hash).is_err());
    }

    #[test]
    #[ignore = "requires genuine Blender 5.3 and a synthetic Stage 14 portable fixture"]
    fn real_surface_capture_saves_typed_bytes_rejects_stale_and_roundtrips_portable() {
        let seed = PathBuf::from(std::env::var_os("AETHERFLOW_QA_SURFACE_PORTABLE").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let library = projects::Library::at(scratch.path().join("library"));
        let project = library.restore(&seed).unwrap();
        let root = &project.root;
        let catalog = crate::characters::Catalog::open(root).unwrap();
        let card = catalog.selected().unwrap();
        let dir = card.path(root);
        let route = Route::open(&dir).unwrap();
        assert_eq!(route.completed, uv_mask::AT_STAGE);
        let source = &route.returned_rig().unwrap().model;
        let req = SurfaceRequest {
            project_id: project.info.id.clone(),
            character_id: card.id.clone(),
            expected_revision: route.revision,
            expected_blend_sha256: source.sha256.clone(),
        };
        let before = fs::read(dir.join(INDEX)).unwrap();
        let raw = fs::read(source.path(&dir)).unwrap();

        let mut stale = req.clone();
        stale.expected_revision -= 1;
        assert!(save_surface(root, &stale).is_err());
        let mut wrong = req.clone();
        wrong.expected_blend_sha256 = "b".repeat(64);
        assert!(save_surface(root, &wrong).is_err());
        assert!(backup_surfaces(root, &card.id, &route).unwrap().is_empty());

        let saved = save_surface(root, &req).unwrap();
        assert_eq!(saved["alreadySaved"], false);
        assert_eq!(saved["proof"]["objects"], 4);
        assert_eq!(saved["proof"]["corners"], 12);
        assert_eq!(saved["modelChanged"], false);
        let again = save_surface(root, &req).unwrap();
        assert_eq!(again["id"], saved["id"]);
        assert_eq!(again["alreadySaved"], true);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        assert_eq!(fs::read(source.path(&dir)).unwrap(), raw);
        let files = backup_surfaces(root, &card.id, &route).unwrap();
        let snapshot = files
            .iter()
            .find(|f| f.0.ends_with(SNAPSHOT))
            .unwrap()
            .0
            .clone();
        let exact = fs::read(root.join(&snapshot)).unwrap();

        let mut bad = exact.clone();
        bad[0] ^= 1;
        fs::write(root.join(&snapshot), bad).unwrap();
        assert!(library.backup(&project, None).is_err());
        fs::write(root.join(&snapshot), &exact).unwrap();
        let archived =
            crate::characters::Catalog::lifecycle_preview(root, &project.info.id, &card.id, false)
                .unwrap();
        crate::characters::Catalog::apply_lifecycle(root, &project.info.id, &archived).unwrap();
        assert!(save_surface(root, &req).is_err());
        let portable = library.backup(&project, None).unwrap();
        let reopened = library.restore(&portable).unwrap();
        assert_eq!(fs::read(reopened.root.join(&snapshot)).unwrap(), exact);
        assert_eq!(
            backup_surfaces(&reopened.root, &card.id, &route).unwrap(),
            files
        );
    }
}
