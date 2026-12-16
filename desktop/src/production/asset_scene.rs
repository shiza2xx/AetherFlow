//! Scoped, local Composite assembly through the original Blender surface recipe.
//! Inputs and outputs are separate private snapshots; no project path, arbitrary
//! script, named texture dependency or interactive process is passed to Blender.
use super::{
    asset_foliage::FoliageMedia,
    asset_shared_inspection::same_output_name,
    asset_shared_partition::exact_partition_files,
    asset_shared_verify::{read_worker_report, run_surface_script, stage_surface_scripts},
    *,
};
use crate::projects;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

pub(crate) const SCENE_BLEND: &str = "scene.blend";
pub(crate) const SCENE_GLB: &str = "scene.glb";
const MAX_INPUT: u64 = 768 * 1024 * 1024;
const MAX_MASTERS: usize = 128;
const MAX_PLACED_MESHES: usize = 8192; // same native GLB node budget
const MAX_PLACED_TRIANGLES: usize = 750_000;
const MAX_BLEND: u64 = 512 * 1024 * 1024;
const MAX_REPORT: u64 = 1024 * 1024;
const MAX_GLTF_JSON: usize = 16 * 1024 * 1024;
const BAD_OUTPUT: &str = "Blender did not produce both exact verified scene files.";
const OWNERS: &str = "The assembled GLB does not match the exact placed masters and instances.";
pub(super) const FOLIAGE_POLICY: &str = "native-placed-primitives-v1";
const BAD_FOLIAGE: &str = "The exported foliage lost its exact cutout material, atlas pixels or UV tiles.";

pub(crate) fn assembly_input_budget(
    masters: usize,
    instances: usize,
    sizes: impl IntoIterator<Item = u64>,
) -> bool {
    (1..=MAX_MASTERS).contains(&masters)
        && (1..=MAX_PLACED_MESHES).contains(&instances)
        && sizes
            .into_iter()
            .try_fold(0u64, |sum, bytes| {
                if !(1..=glb::MAX_FILE).contains(&bytes) {
                    return None;
                }
                sum.checked_add(bytes).filter(|n| *n <= MAX_INPUT)
            })
            .is_some()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssemblyTransform {
    position: [f64; 3],
    rotation: [f64; 3],
    scale: [f64; 3],
}

impl AssemblyTransform {
    pub(crate) fn new(position: [f64; 3], rotation: [f64; 3], scale: [f64; 3]) -> Self {
        // Signed zero is not a placement edit.
        let zero = |n: f64| if n == 0. { 0. } else { n };
        Self {
            position: position.map(zero),
            rotation: rotation.map(zero),
            scale,
        }
    }

    fn valid(&self) -> bool {
        let representable = |n: &f64| n.is_finite() && (*n as f32).is_finite();
        self.position
            .iter()
            .chain(&self.rotation)
            .chain(&self.scale)
            .all(representable)
            && self.scale.iter().all(|n| (*n as f32) > 0.)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AssemblyPlacement {
    pub(crate) id: Uuid,
    pub(crate) master_item_id: Uuid,
    pub(crate) transform: AssemblyTransform,
}

impl AssemblyPlacement {
    pub(crate) fn valid(&self) -> bool {
        self.valid_metadata() && self.transform.valid()
    }

    pub(crate) fn valid_metadata(&self) -> bool {
        !self.id.is_nil()
            && !self.master_item_id.is_nil()
            && self.id != self.master_item_id
            && self
                .transform
                .position
                .iter()
                .chain(&self.transform.rotation)
                .chain(&self.transform.scale)
                .all(|n| n.is_finite())
            && self.transform.scale.iter().all(|n| *n > 0.)
    }
}

pub(crate) struct AssemblyInput<'a> {
    pub(crate) item_id: Uuid,
    pub(crate) route: &'a str,
    pub(crate) bytes: u64,
    pub(crate) sha256: &'a str,
    pub(crate) file: File,
    pub(crate) foliage: Option<FoliageMedia>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SceneFile {
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

impl SceneFile {
    fn valid(&self, max: u64) -> bool {
        (1..=max).contains(&self.bytes) && valid_digest(&self.sha256)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AssemblyEvidence {
    pub(crate) blend: SceneFile,
    pub(crate) glb: SceneFile,
    pub(crate) report_sha256: String,
    pub(crate) instance_count: usize,
    pub(crate) mesh_count: usize,
    pub(crate) triangle_count: usize,
}

impl AssemblyEvidence {
    pub(crate) fn valid(&self) -> bool {
        self.blend.valid(MAX_BLEND)
            && self.glb.valid(glb::MAX_FILE)
            && valid_digest(&self.report_sha256)
            && (1..=MAX_PLACED_MESHES).contains(&self.instance_count)
            && (self.instance_count..=MAX_PLACED_MESHES).contains(&self.mesh_count)
            && (self.mesh_count..=MAX_PLACED_TRIANGLES).contains(&self.triangle_count)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Report {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: String,
    source_hashes: BTreeMap<Uuid, String>,
    instance_count: usize,
    shared_geometry: bool,
    outputs: [Output; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    path: String,
    hash: String,
    format: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AssemblyCounts {
    meshes: usize,
    triangles: usize,
}

pub(crate) fn assembly_placed_budget(counts: impl IntoIterator<Item = AssemblyCounts>) -> bool {
    counts
        .into_iter()
        .try_fold(AssemblyCounts::default(), |sum, next| {
            let meshes = sum
                .meshes
                .checked_add(next.meshes)
                .filter(|n| *n <= MAX_PLACED_MESHES)?;
            let triangles = sum
                .triangles
                .checked_add(next.triangles)
                .filter(|n| *n <= MAX_PLACED_TRIANGLES)?;
            Some(AssemblyCounts { meshes, triangles })
        })
        .is_some()
}

fn create(path: &Path) -> R<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "Cannot stage files for the private Blender scene worker.".into())
}

fn open_output(dir: &Path, name: &str, hash: &str, limit: u64) -> R<(File, SceneFile)> {
    let file = projects::open_regular_member(dir, Path::new(name)).map_err(|_| BAD_OUTPUT)?;
    let info = SceneFile {
        bytes: file.metadata().map_err(|_| BAD_OUTPUT)?.len(),
        sha256: hash.into(),
    };
    if !info.valid(limit) {
        return Err(
            "An assembled file exceeds its native size limit or has no verified digest.".into(),
        );
    }
    Ok((file, info))
}

// The normal Asset Studio admission/approval already decodes these exact
// digests. Check the same additional assembly profile in readiness and in
// the private worker snapshot, without decoding huge texture pixels again.
pub(crate) fn assembly_source_profile(root: &Path, member: &Path, size: u64) -> R<AssemblyCounts> {
    const PROFILE: &str = "Native Assembly requires a static triangle GLB with embedded PNG/JPEG images and no external resources. Check the exact model in Geometry.";
    let mut f = projects::open_regular_member(root, member).map_err(|_| PROFILE)?;
    let mut header = [0; 20];
    f.read_exact(&mut header).map_err(|_| PROFILE)?;
    let u32word = |at| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    let n = u32word(12) as usize;
    if &header[0..4] != b"glTF"
        || u32word(4) != 2
        || u64::from(u32word(8)) != size
        || f.metadata().map_err(|_| PROFILE)?.len() != size
        || &header[16..20] != b"JSON"
        || n == 0
        || n > MAX_GLTF_JSON
        || size < (28 + n) as u64
    {
        return Err(PROFILE.into());
    }
    let mut json_bytes = vec![0; n];
    f.read_exact(&mut json_bytes).map_err(|_| PROFILE)?;
    let doc = static_document(&json_bytes).map_err(|_| PROFILE)?;
    let mut stack: Vec<_> = doc.scenes().next().ok_or(PROFILE)?.nodes().collect();
    let mut visited = BTreeSet::new();
    let mut counts = AssemblyCounts::default();
    while let Some(node) = stack.pop() {
        if !visited.insert(node.index()) {
            return Err(PROFILE.into());
        }
        stack.extend(node.children());
        if let Some(mesh) = node.mesh() {
            counts.meshes = counts
                .meshes
                .checked_add(1)
                .filter(|n| *n <= MAX_PLACED_MESHES)
                .ok_or(PROFILE)?;
            for p in mesh.primitives() {
                let faces = primitive_triangles(&p).ok_or(PROFILE)?;
                counts.triangles = counts
                    .triangles
                    .checked_add(faces)
                    .filter(|n| *n <= MAX_PLACED_TRIANGLES)
                    .ok_or(PROFILE)?;
            }
        }
    }
    if counts.meshes == 0 || counts.triangles < counts.meshes {
        return Err(PROFILE.into());
    }
    Ok(counts)
}

fn primitive_triangles(primitive: &gltf::Primitive<'_>) -> Option<usize> {
    let values = primitive
        .indices()
        .or_else(|| primitive.get(&gltf::Semantic::Positions))?
        .count();
    (primitive.mode() == gltf::mesh::Mode::Triangles && values > 0 && values % 3 == 0)
        .then_some(values / 3)
}

fn static_document(bytes: &[u8]) -> R<gltf::Document> {
    // asset_safe_import also inspects all nested URI keys (not just images
    // and buffers). Never show Ready for a master it would refuse.
    let doc = gltf::Gltf::from_slice(bytes)
        .map_err(|_| BAD_OUTPUT)?
        .document;
    let json: Value = serde_json::from_slice(bytes).map_err(|_| BAD_OUTPUT)?;
    fn no_external_uri(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.iter().all(|(k, v)| {
                (!k.eq_ignore_ascii_case("uri")
                    || v.as_str().is_some_and(|s| s.starts_with("data:")))
                    && no_external_uri(v)
            }),
            Value::Array(a) => a.iter().all(no_external_uri),
            _ => true,
        }
    }
    if !no_external_uri(&json)
        || doc.scenes().len() != 1
        || doc.animations().len() != 0
        || doc.cameras().len() != 0
        || doc.skins().len() != 0
        || doc.nodes().len() > MAX_PLACED_MESHES
        || doc.buffers().len() != 1
        || doc
            .buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin))
        || doc.images().any(|i| {
            !matches!(
                i.source(),
                gltf::image::Source::View {
                    mime_type: "image/png" | "image/jpeg",
                    ..
                }
            )
        })
        || doc
            .meshes()
            .flat_map(|m| m.primitives())
            .any(|p| p.morph_targets().len() != 0 || primitive_triangles(&p).is_none())
    {
        return Err(BAD_OUTPUT.into());
    }
    Ok(doc)
}

fn foliage_primitive(
    scene: &glb::Scene,
    binary: &[u8],
    primitive: &gltf::Primitive<'_>,
    expected: &FoliageMedia,
    image_hashes: &mut BTreeMap<usize, [u8; 32]>,
) -> R<()> {
    use gltf::{Semantic, image::Source, material::AlphaMode};
    let material = primitive.material();
    let pbr = material.pbr_metallic_roughness();
    let uv = primitive.get(&Semantic::TexCoords(0)).ok_or(BAD_FOLIAGE)?;
    let texture = pbr.base_color_texture().ok_or(BAD_FOLIAGE)?;
    let source = texture.texture().source();
    if material.index().is_none()
        || material.alpha_mode() != AlphaMode::Mask
        || material.alpha_cutoff() != Some(0.5)
        || material.double_sided()
        || pbr.base_color_factor() != [1.; 4]
        || texture.tex_coord() != 0
        || primitive.get(&Semantic::Colors(0)).is_some()
        || !matches!(source.source(), Source::View { mime_type: "image/png", .. })
        || primitive_triangles(primitive) != Some(12)
        || !(4..=36).contains(&uv.count())
    {
        return Err(BAD_FOLIAGE.into());
    }
    let image = scene.images.get(source.index()).ok_or(BAD_FOLIAGE)?;
    if image.dimensions() != (2048, 2048)
        || *image_hashes.entry(source.index()).or_insert_with(|| {
            Sha256::digest(image.as_raw()).into()
        }) != expected.pixel_sha256
    {
        return Err(BAD_FOLIAGE.into());
    }
    let reader = primitive.reader(|buffer| (buffer.index() == 0).then_some(binary));
    let uvs = reader
        .read_tex_coords(0)
        .ok_or(BAD_FOLIAGE)?
        .into_f32()
        .collect::<Vec<_>>();
    let indices = reader.read_indices().map_or_else(
        || (0..uvs.len() as u32).collect::<Vec<_>>(),
        |r| r.into_u32().collect(),
    );
    if indices.len() != 36 {
        return Err(BAD_FOLIAGE.into());
    }
    let mut masks = [[0u8; 16]; 4];
    for t in indices.chunks_exact(3) {
        let points = [t[0], t[1], t[2]]
            .map(|index| uvs.get(index as usize).copied());
        let [Some(a), Some(b), Some(c)] = points else {
            return Err(BAD_FOLIAGE.into());
        };
        let original_winding =
            (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if !(original_winding.is_finite() && original_winding < 0.) {
            return Err(BAD_FOLIAGE.into());
        }
        let (role, mask) = expected
            .uv_rects
            .iter()
            .enumerate()
            .find_map(|(role, rect)| {
                let [l, t, r, bottom] = rect.map(|v| f32::from(v) / 2048.);
                let corners = [[l, bottom], [r, bottom], [r, t], [l, t]];
                let mut mask = 0usize;
                for [x, y] in [a, b, c] {
                    let at = corners.iter().position(|[u, v]| {
                        (x - u).abs() < 1e-6 && (y - v).abs() < 1e-6
                    })?;
                    mask |= 1 << at;
                }
                matches!(mask, 7 | 11 | 13 | 14).then_some((role, mask))
            })
            .ok_or(BAD_FOLIAGE)?;
        masks[role][mask] += 1;
    }
    if masks.iter().zip([1, 1, 2, 2]).any(|(m, n)| {
        m[7] != m[13] || m[11] != m[14] || m[7] + m[11] != n
    }) {
        return Err(BAD_FOLIAGE.into());
    }
    Ok(())
}

pub(super) fn verify_foliage_delivery_glb(scene: &glb::Scene, expected: &FoliageMedia) -> R<()> {
    let binary = gltf::binary::Glb::from_slice(&scene.bytes).map_err(|_| BAD_FOLIAGE)?;
    if binary.json.len() > MAX_GLTF_JSON {
        return Err(BAD_FOLIAGE.into());
    }
    let doc = static_document(&binary.json).map_err(|_| BAD_FOLIAGE)?;
    if scene.nodes.len() != 1 || doc.meshes().len() != 1 {
        return Err(BAD_FOLIAGE.into());
    }
    let mesh = doc.meshes().next().ok_or(BAD_FOLIAGE)?;
    if mesh.primitives().len() != 1 {
        return Err(BAD_FOLIAGE.into());
    }
    foliage_primitive(
        scene,
        binary.bin.as_deref().ok_or(BAD_FOLIAGE)?,
        &mesh.primitives().next().ok_or(BAD_FOLIAGE)?,
        expected,
        &mut BTreeMap::new(),
    )
}

fn glb_counts(
    scene: &glb::Scene,
    instances: &BTreeMap<Uuid, (Uuid, AssemblyCounts)>,
    counts: AssemblyCounts,
    foliage: &BTreeMap<Uuid, FoliageMedia>,
) -> R<()> {
    let binary = gltf::binary::Glb::from_slice(&scene.bytes).map_err(|_| BAD_OUTPUT)?;
    if binary.json.len() > MAX_GLTF_JSON {
        return Err("The assembled GLB metadata exceeds its bound.".into());
    }
    #[derive(Deserialize)]
    struct Labels {
        nodes: Vec<OwnedNode>,
    }
    #[derive(Deserialize)]
    struct OwnedNode {
        mesh: Option<usize>,
        extras: Option<Value>,
    }
    let json: Labels = serde_json::from_slice(&binary.json).map_err(|_| OWNERS)?;
    let doc = static_document(&binary.json)?;
    let meshes: Vec<_> = doc.meshes().collect();
    let mut seen = BTreeMap::<Uuid, AssemblyCounts>::new();
    let mut material_routes = BTreeMap::new();
    let mut image_hashes = BTreeMap::new();
    let bin = binary.bin.as_deref().ok_or(BAD_OUTPUT)?;
    let read_id = |label: Option<&Value>, key| -> R<Uuid> {
        let s = label
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .ok_or(OWNERS)?;
        Uuid::try_parse(s)
            .ok()
            .filter(|id| !id.is_nil() && id.to_string() == s)
            .ok_or_else(|| OWNERS.into())
    };
    for node in json.nodes.into_iter().filter(|n| n.mesh.is_some()) {
        let instance = read_id(node.extras.as_ref(), "asset_instance_id")?;
        let master = read_id(node.extras.as_ref(), "asset_item_id")?;
        if instances.get(&instance).is_none_or(|(m, _)| *m != master) {
            return Err(OWNERS.into());
        }
        let per_instance = seen.entry(instance).or_default();
        per_instance.meshes += 1;
        let mesh = meshes.get(node.mesh.unwrap()).ok_or(OWNERS)?;
        let media = foliage.get(&master);
        if media.is_some() && mesh.primitives().len() != 1 {
            return Err(BAD_FOLIAGE.into());
        }
        for part in mesh.primitives() {
            per_instance.triangles += primitive_triangles(&part).ok_or(OWNERS)?;
            if let Some(material) = part.material().index()
                && material_routes.insert(material, media.is_some()).is_some_and(|was| was != media.is_some())
            {
                return Err(BAD_FOLIAGE.into());
            }
            if let Some(expected) = media {
                foliage_primitive(scene, bin, &part, expected, &mut image_hashes)?;
            }
        }
    }
    if scene.nodes.len() != counts.meshes
        || scene.triangles != counts.triangles
        || seen.len() != instances.len()
        || instances.iter().any(|(id, (_, n))| seen.get(id) != Some(n))
    {
        return Err(OWNERS.into());
    }
    Ok(())
}

pub(crate) fn run_asset_assembly<T>(
    sources: Vec<AssemblyInput<'_>>,
    instances: &[AssemblyPlacement],
    fingerprint: &str,
    finish: impl FnOnce(AssemblyEvidence, &Path) -> R<T>,
) -> R<T> {
    let source_ids: BTreeSet<_> = sources.iter().map(|s| s.item_id).collect();
    let placed_ids: BTreeSet<_> = instances.iter().map(|i| i.master_item_id).collect();
    if source_ids != placed_ids
        || source_ids.len() != sources.len()
        || instances
            .iter()
            .map(|a| a.id)
            .collect::<BTreeSet<_>>()
            .len()
            != instances.len()
        || !instances.iter().all(AssemblyPlacement::valid)
        || !valid_digest(fingerprint)
        || !assembly_input_budget(
            sources.len(),
            instances.len(),
            sources.iter().map(|s| s.bytes),
        )
    {
        return Err(
            "The exact placed masters, instances or scene input budgets did not match.".into(),
        );
    }

    let scratch = tempfile::Builder::new()
        .prefix("aetherflow-asset-assemble-")
        .tempdir()
        .map_err(|_| "Cannot allocate private Blender Assembly storage.")?;
    let work = scratch
        .path()
        .canonicalize()
        .map_err(|_| "Cannot inspect private Assembly storage.")?;
    let outputs = work.join("outputs");
    fs::create_dir(&outputs).map_err(|_| "Cannot prepare private Assembly outputs.")?;
    stage_surface_scripts(&work)?;
    let mut pins = BTreeMap::new();
    let mut foliage = BTreeMap::new();
    let mut meshes = HashMap::new();
    let mut staged = Vec::new();
    let mut input_files = Vec::new();
    for (i, source) in sources.into_iter().enumerate() {
        match (source.route, source.foliage) {
            ("foliage", Some(media)) => { foliage.insert(source.item_id, media); }
            ("module" | "shared-prop", None) => (),
            _ => return Err("Only exact accepted masters can build a native scene.".into()),
        }
        if !valid_digest(source.sha256) { return Err(BAD_OUTPUT.into()); }
        let input_root = work.join(format!("input-{i:03}"));
        fs::create_dir(&input_root).map_err(|_| "Cannot stage an accepted master for Assembly.")?;
        let file = input_root.join("master.glb");
        if projects::stream(source.file, create(&file)?, source.bytes)
            .map_err(|_| "An accepted master changed during scene input staging.")?
            .1
            != source.sha256
        {
            return Err("An accepted master failed its exact scene input hash.".into());
        }
        let local = file
            .strip_prefix(&work)
            .map_err(|_| "Invalid private Assembly storage.")?
            .to_path_buf();
        meshes.insert(
            source.item_id,
            assembly_source_profile(&work, &local, source.bytes)?,
        );
        input_files.push((local, source.bytes, source.sha256));
        pins.insert(source.item_id, source.sha256.to_owned());
        staged.push(json!({"itemId":source.item_id,"route":source.route,"hash":source.sha256,"path":file,
            "manifest":{"inputRoot":input_root,"scratchRoot":work,"sourceHash":source.sha256,"dependencies":[]}}));
    }
    let mut total = AssemblyCounts::default();
    let mut placed = BTreeMap::new();
    for i in instances {
        let counts = meshes[&i.master_item_id];
        total.meshes += counts.meshes;
        total.triangles += counts.triangles;
        if total.meshes > MAX_PLACED_MESHES || total.triangles > MAX_PLACED_TRIANGLES {
            return Err("The placed scene exceeds the native GLB mesh or triangle budget.".into());
        }
        placed.insert(i.id, (i.master_item_id, counts));
    }
    let mut cfg = json!({"mode":"assemble","sourceHash":fingerprint,"sources":staged,"instances":instances,
        "outputDirectory":outputs,"report":work.join("report.json")});
    if !foliage.is_empty() { cfg["nativeFoliagePolicy"] = json!(FOLIAGE_POLICY); }
    serde_json::to_writer(create(&work.join("request.json"))?, &cfg)
        .map_err(|_| "Cannot stage the exact local Assembly request.")?;
    run_surface_script(&work, "Building a scene requires local Blender 5.3.")?;
    let raw = read_worker_report(&work, MAX_REPORT)?;
    let report: Report = serde_json::from_slice(&raw.bytes).map_err(|_| BAD_OUTPUT)?;
    if report.mode != "assemble"
        || !report.ok
        || report.schema_version != 1
        || report.autoexec != "disabled"
        || report.source_hash != fingerprint
        || report.source_hashes != pins
        || report.instance_count != placed.len()
        || !report.shared_geometry
    {
        return Err(
            "The Blender scene report did not verify the exact masters and placements.".into(),
        );
    }
    for (local, n, sha) in input_files {
        if projects::open_regular_member(&work, &local)
            .and_then(|f| projects::stream(f, io::sink(), n))
            .map_err(|_| BAD_OUTPUT)?
            .1
            != sha
        {
            return Err("A private Assembly input changed while Blender was running.".into());
        }
    }
    exact_partition_files(&outputs, [SCENE_BLEND.into(), SCENE_GLB.into()])
        .map_err(|_| BAD_OUTPUT)?;
    let by_format = |format, name| -> R<&str> {
        report
            .outputs
            .iter()
            .find(|out| out.format == format && same_output_name(&outputs.join(name), &out.path))
            .map(|out| out.hash.as_str())
            .ok_or_else(|| BAD_OUTPUT.into())
    };
    let (mut blend_stream, blend) = open_output(
        &outputs,
        SCENE_BLEND,
        by_format("blend", SCENE_BLEND)?,
        MAX_BLEND,
    )?;
    let mut magic = [0; 7];
    blend_stream
        .read_exact(&mut magic)
        .map_err(|_| BAD_OUTPUT)?;
    if &magic != b"BLENDER" && !magic.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Err(BAD_OUTPUT.into());
    }
    use std::io::Seek;
    blend_stream.rewind().map_err(|_| BAD_OUTPUT)?;
    if projects::stream(blend_stream, io::sink(), blend.bytes)
        .map_err(|_| BAD_OUTPUT)?
        .1
        != blend.sha256
    {
        return Err(BAD_OUTPUT.into());
    }
    let (glb_stream, glb) = open_output(
        &outputs,
        SCENE_GLB,
        by_format("glb", SCENE_GLB)?,
        glb::MAX_FILE,
    )?;
    let scene =
        glb::load_sized_verified_stream(SCENE_GLB.into(), glb_stream, glb.bytes, &glb.sha256)
            .map_err(|_| BAD_OUTPUT)?;
    glb_counts(&scene, &placed, total, &foliage)?;
    drop(scene);
    let result = AssemblyEvidence {
        blend,
        glb,
        report_sha256: raw.sha256,
        instance_count: placed.len(),
        mesh_count: total.meshes,
        triangle_count: total.triangles,
    };
    if !result.valid() {
        return Err(BAD_OUTPUT.into());
    }
    finish(result, &outputs)
}
