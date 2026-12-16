//! Legacy face partition, with exact native assignment and artifact custody.
//! No project paths or writes are exposed to Blender.
use super::{
    asset_shared_inspection::same_output_name,
    asset_shared_inventory::{Component, Inventory, component_id_valid},
    asset_shared_verify::{WorkerReport, partition_checked_source},
    *,
};
use crate::projects;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Seek, SeekFrom},
};
use uuid::Uuid;

pub(crate) const MAX_PARTITION_ROWS: usize = 10_000;
pub(crate) const MAX_PARTITION_ROW_FACES: usize = 100_000;
pub(crate) const MAX_PARTITION_FACES: usize = 200_000;
pub(crate) const MAX_PARTITION_TARGETS: usize = 100;
const MAX_FBX: u64 = 512 * 1024 * 1024; // Legacy geometry model limit
const MAX_BATCH: u64 = 1024 * 1024 * 1024;
const TOLERANCE: f64 = 0.00001;
const FBX_MAGIC: &[u8] = b"Kaydara FBX Binary  \x00\x1a\x00";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FaceAssignment {
    pub(crate) component_id: String,
    pub(crate) item_id: String,
    pub(crate) face_indices: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}

impl Bounds {
    fn empty() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    fn extend(&mut self, other: Self) {
        for i in 0..3 {
            self.min[i] = self.min[i].min(other.min[i]);
            self.max[i] = self.max[i].max(other.max[i]);
        }
    }

    fn valid(self) -> bool {
        self.min
            .into_iter()
            .zip(self.max)
            .all(|(a, b)| a.is_finite() && b.is_finite() && a <= b && a.abs().max(b.abs()) <= 1e9)
            && (0..3).any(|i| self.min[i] < self.max[i])
    }

    fn contains(self, inner: Self) -> bool {
        (0..3).all(|i| {
            let close = |a: f64, b: f64| (a - b).abs() <= 2e-5 + 1e-6 * a.abs().max(b.abs());
            (self.min[i] <= inner.min[i] || close(self.min[i], inner.min[i]))
                && (self.max[i] >= inner.max[i] || close(self.max[i], inner.max[i]))
        })
    }

    fn matches(self, other: Self) -> bool {
        self.contains(other) && other.contains(self)
    }
}

struct Target {
    face_count: usize,
    row_count: usize,
    bounds: Bounds,
    all_components_whole: bool,
}

pub(crate) struct PartitionPlan {
    pub(crate) assignments: Vec<FaceAssignment>,
    targets: BTreeMap<Uuid, Target>,
    source_faces: usize,
    bounds: Bounds,
}

impl PartitionPlan {
    pub(crate) fn new(
        inventory: &Inventory,
        members: &[Uuid],
        mut assignments: Vec<FaceAssignment>,
    ) -> R<Self> {
        const BUDGET: &str = "Partition assignments exceed their row, face or target limit.";
        if !(1..=MAX_PARTITION_ROWS).contains(&assignments.len())
            || !(1..=MAX_PARTITION_TARGETS).contains(&members.len())
            || assignments
                .iter()
                .any(|a| !(1..=MAX_PARTITION_ROW_FACES).contains(&a.face_indices.len()))
        {
            return Err(BUDGET.into());
        }
        let face_count = assignments
            .iter()
            .map(|a| a.face_indices.len())
            .sum::<usize>();
        let source_faces = usize::try_from(inventory.dimensions().1).map_err(|_| BUDGET)?;
        if face_count > MAX_PARTITION_FACES || source_faces > MAX_PARTITION_FACES {
            return Err(BUDGET.into());
        }
        let mut source_bounds = Bounds::empty();
        let mut components: HashMap<_, _> = inventory
            .rows()
            .iter()
            .map(|component| {
                let (id, faces, min, max) = component.face_scope();
                // Blender Z-up to the legacy Blender exporter's glTF Y-up.
                let bounds = Bounds {
                    min: [min[0], min[2], -max[1]],
                    max: [max[0], max[2], -min[1]],
                };
                source_bounds.extend(bounds);
                (id, (faces, vec![false; faces.len()], bounds))
            })
            .collect();
        let members: HashSet<_> = members.iter().copied().collect();
        let mut targets = BTreeMap::<Uuid, Target>::new();
        let mut contributed = HashMap::<(Uuid, &str), usize>::new();
        for a in &mut assignments {
            let item = Uuid::try_parse(&a.item_id)
                .ok()
                .filter(|id| !id.is_nil() && id.to_string() == a.item_id && members.contains(id))
                .ok_or(
                    "A partition target is not an exact member of the accepted shared prop sheet.",
                )?;
            if !component_id_valid(&a.component_id) {
                return Err("Choose exact component IDs from this completed inventory.".into());
            }
            let (faces, seen, bounds) = components
                .get_mut(a.component_id.as_str())
                .ok_or("Choose exact component IDs from this completed inventory.")?;
            a.face_indices.sort_unstable();
            for face in &a.face_indices {
                let index = faces
                    .binary_search(face)
                    .map_err(|_| "A partition face is not owned by its exact component.")?;
                if std::mem::replace(&mut seen[index], true) {
                    return Err("A partition face was assigned more than once.".into());
                }
            }
            let target = targets.entry(item).or_insert(Target {
                face_count: 0,
                row_count: 0,
                bounds: Bounds::empty(),
                all_components_whole: true,
            });
            target.face_count += a.face_indices.len();
            target.row_count += 1;
            target.bounds.extend(*bounds);
            // Borrow the inventory's immutable ID, not a mutable request row.
            let (&id, _) = components
                .get_key_value(a.component_id.as_str())
                .ok_or("Missing exact inventory component.")?;
            *contributed.entry((item, id)).or_default() += a.face_indices.len();
        }
        if targets.len() > MAX_PARTITION_TARGETS {
            return Err(BUDGET.into());
        }
        if face_count != source_faces
            || components
                .values()
                .any(|(_, seen, _)| seen.contains(&false))
        {
            return Err(
                "Partition must cover every exact source face once; some faces are missing.".into(),
            );
        }
        for ((item, component), count) in contributed {
            if let Some(target) = targets.get_mut(&item) {
                target.all_components_whole &= count == components[component].0.len();
            }
        }
        // Canonical order while preserving every explicit split row.
        assignments.sort_unstable_by(|a, b| {
            (&a.item_id, &a.component_id, &a.face_indices).cmp(&(
                &b.item_id,
                &b.component_id,
                &b.face_indices,
            ))
        });
        Ok(Self {
            assignments,
            targets,
            source_faces,
            bounds: source_bounds,
        })
    }

    pub(super) fn blender_assignments(&self) -> Value {
        Value::Array(
            self.assignments
                .iter()
                .map(|a| json!({"componentId":a.component_id,"group":a.item_id,"faceIndices":a.face_indices}))
                .collect(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PartitionFormat {
    Fbx,
    Glb,
    Blend,
}

impl PartitionFormat {
    pub(crate) fn file_name(self, index: usize) -> String {
        match self {
            Self::Fbx => format!("part-{index}.fbx"),
            Self::Glb => format!("part-{index}.glb"),
            Self::Blend => "partition.blend".to_owned(),
        }
    }

    pub(crate) fn safe_file_name(name: &str) -> bool {
        if name == Self::Blend.file_name(0) {
            return true;
        }
        let Some((number, ext)) = name.strip_prefix("part-").and_then(|s| s.split_once('.')) else {
            return false;
        };
        number
            .parse::<usize>()
            .is_ok_and(|n| n < MAX_PARTITION_TARGETS && n.to_string() == number)
            && matches!(ext, "fbx" | "glb")
    }

    fn size_valid(self, bytes: u64) -> bool {
        match self {
            Self::Fbx => (64..=MAX_FBX).contains(&bytes),
            Self::Glb => (32..=glb::MAX_FILE).contains(&bytes),
            Self::Blend => (16..=MAX_MODEL).contains(&bytes),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PartitionFile {
    pub(crate) sha256: String,
    pub(crate) bytes: u64,
}

impl PartitionFile {
    fn valid(&self, format: PartitionFormat) -> bool {
        valid_digest(&self.sha256) && format.size_valid(self.bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JoinProof {
    source_object_count: usize,
    mesh_object_count: usize,
    source_connected_component_count: usize,
    connected_component_count: usize,
    vertex_count: usize,
    face_count: usize,
    material_names: Vec<String>,
    uv_layer_names: Vec<String>,
    world_surface_preserved: bool,
    uv_and_material_preserved: bool,
    corner_normals_preserved: bool,
    max_surface_residual: f64,
    tolerance: f64,
    source_object_names: Vec<String>,
}

impl JoinProof {
    fn valid(&self, target: &Target) -> bool {
        fn label(name: &str) -> bool {
            !name.is_empty()
                && name.len() <= 255
                && !name
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
        }
        let labels = |names: &[String], max: usize| {
            names.len() <= max
                && names.iter().all(|s| label(s))
                && names.windows(2).all(|p| p[0] < p[1])
        };
        self.source_object_count == target.row_count
            && self.mesh_object_count == 1
            && self.source_connected_component_count == self.connected_component_count
            && (target.row_count..=target.face_count).contains(&self.connected_component_count)
            && (3..=target.face_count * 3).contains(&self.vertex_count)
            && self.face_count == target.face_count
            && self.world_surface_preserved
            && self.uv_and_material_preserved
            && self.corner_normals_preserved
            && self.tolerance == TOLERANCE
            && (0.0..=TOLERANCE).contains(&self.max_surface_residual)
            && labels(&self.material_names, 512)
            && labels(&self.uv_layer_names, 64)
            && self.source_object_names.len() == target.row_count
            && self
                .source_object_names
                .iter()
                .all(|name| label(name) && name.starts_with("group_"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Conservation {
    source_faces: usize,
    assigned_faces: usize,
    duplicates: usize,
    omitted: usize,
}

impl Conservation {
    fn exact(&self, count: usize) -> bool {
        self.source_faces == count
            && self.assigned_faces == count
            && self.duplicates == 0
            && self.omitted == 0
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PartitionEvidence {
    pub(crate) report_sha256: String,
    pub(crate) conservation: Conservation,
    pub(crate) groups: Vec<PartitionGroup>,
    pub(crate) blend: PartitionFile,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PartitionGroup {
    pub(crate) item_id: Uuid,
    pub(crate) fbx: PartitionFile,
    pub(crate) glb: PartitionFile,
    preview_bounds: Bounds,
    join: JoinProof,
}

impl PartitionGroup {
    pub(crate) fn faces(&self) -> usize {
        self.join.face_count
    }
}

impl PartitionEvidence {
    pub(crate) fn diagnostic_files(&self) -> Vec<(String, &PartitionFile)> {
        let mut files = Vec::with_capacity(self.groups.len() * 2 + 1);
        for (index, group) in self.groups.iter().enumerate() {
            files.push((PartitionFormat::Fbx.file_name(index), &group.fbx));
            files.push((PartitionFormat::Glb.file_name(index), &group.glb));
        }
        files.push((PartitionFormat::Blend.file_name(0), &self.blend));
        files
    }

    pub(crate) fn valid(&self, plan: &PartitionPlan) -> bool {
        let mut bounds = Bounds::empty();
        if self.groups.len() != plan.targets.len()
            || !valid_digest(&self.report_sha256)
            || !self.conservation.exact(plan.source_faces)
            || !self.blend.valid(PartitionFormat::Blend)
            || self
                .diagnostic_files()
                .iter()
                .map(|(_, f)| f.bytes)
                .try_fold(0u64, u64::checked_add)
                .is_none_or(|n| n > MAX_BATCH)
        {
            return false;
        }
        self.groups
            .iter()
            .zip(&plan.targets)
            .all(|(group, (id, target))| {
                bounds.extend(group.preview_bounds);
                group.item_id == *id
                    && group.fbx.valid(PartitionFormat::Fbx)
                    && group.glb.valid(PartitionFormat::Glb)
                    && group.join.valid(target)
                    && group.preview_bounds.valid()
                    && target.bounds.contains(group.preview_bounds)
                    && (!target.all_components_whole || target.bounds.matches(group.preview_bounds))
            })
            && plan.bounds.matches(bounds)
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
    components: Vec<Component>,
    outputs: Vec<Value>,
    conservation: Conservation,
}

fn output_fields(
    raw: Value,
    expected: PartitionFormat,
    path: &Path,
    group: Option<Uuid>,
) -> R<(String, Option<JoinProof>)> {
    const ERROR: &str = "Blender partition did not return the exact expected output metadata.";
    let Value::Object(mut meta) = raw else {
        return Err(ERROR.into());
    };
    if meta.remove("format") != Some(json!(expected))
        || !meta
            .remove("path")
            .and_then(|p| p.as_str().map(|p| same_output_name(path, p)))
            .unwrap_or(false)
        || meta.remove("group") != group.map(|g| json!(g))
    {
        return Err(ERROR.into());
    }
    let hash = match meta.remove("hash") {
        Some(Value::String(sha)) if valid_digest(&sha) => sha,
        _ => return Err(ERROR.into()),
    };
    let proof = if group.is_some() {
        Some(serde_json::from_value(Value::Object(meta)).map_err(|_| ERROR)?)
    } else {
        if !meta.is_empty() {
            return Err(ERROR.into());
        }
        None
    };
    Ok((hash, proof))
}

// Reproduce the legacy FBX submission's checked top-level node bounds, plus
// require the standard binary footer and one Objects table. No arbitrary FBX
// programs or linked files are opened by this parser.
pub(super) fn fbx_container(file: &mut File, size: u64) -> io::Result<bool> {
    const FOOTER: [u8; 16] = [
        0xf8, 0x5a, 0x8c, 0x6a, 0xde, 0xf5, 0xd9, 0x7e, 0xec, 0xe9, 0x0c, 0xe3, 0x75, 0x8f, 0x29,
        0x0b,
    ];
    let mut header = [0; 27];
    file.read_exact(&mut header)?;
    let version = u32::from_le_bytes(header[23..].try_into().unwrap());
    if !header.starts_with(FBX_MAGIC) || !(7000..=8000).contains(&version) {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-16))?;
    let mut footer = [0; 16];
    file.read_exact(&mut footer)?;
    if footer != FOOTER {
        return Ok(false);
    }
    let wide = version >= 7500;
    let field = if wide { 8 } else { 4 };
    let node_size = 3 * field + 1;
    let uint = |data: &[u8]| {
        let mut bytes = [0; 8];
        bytes[..field].copy_from_slice(data);
        u64::from_le_bytes(bytes)
    };
    let mut offset = 27;
    let mut objects = 0;
    for _ in 0..1024 {
        if offset + node_size as u64 > size - 16 {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut node = [0; 25];
        file.read_exact(&mut node[..node_size])?;
        let end = uint(&node[..field]);
        if end == 0 {
            return Ok(objects == 1 && node.iter().all(|b| *b == 0));
        }
        let name_len = usize::from(node[node_size - 1]);
        let start = offset + node_size as u64 + name_len as u64;
        let property_bytes = uint(&node[2 * field..3 * field]);
        if name_len == 0 || end < start || end > size - 16 || property_bytes > end - start {
            return Ok(false);
        }
        let mut name = [0; 255];
        file.read_exact(&mut name[..name_len])?;
        if &name[..name_len] == b"Objects" {
            objects += 1;
        }
        offset = end;
    }
    Ok(false)
}

fn verify_asset(
    dir: &Path,
    name: &str,
    format: PartitionFormat,
    sha256: String,
    faces: usize,
    budget: &mut u64,
) -> R<(PartitionFile, Option<Bounds>)> {
    let mut file = projects::open_regular_member(dir, Path::new(name))
        .map_err(|_| "A required Blender partition output is missing or unsafe.")?;
    let bytes = file
        .metadata()
        .map_err(|_| "Cannot inspect a Blender partition output size.")?
        .len();
    let info = PartitionFile { sha256, bytes };
    if !info.valid(format) || info.bytes > *budget {
        return Err("A Blender partition output exceeds its format or 1 GiB batch limit.".into());
    }
    *budget -= info.bytes;
    if format == PartitionFormat::Glb {
        let scene = glb::load_sized_verified_stream(name.into(), file, info.bytes, &info.sha256)
            .map_err(|_| "A partition GLB did not pass native self-contained geometry checks.")?;
        super::asset_working_copy::closed_static(&scene.bytes).map_err(
            |_| "A partition GLB is not a supported static model with embedded PNG or JPEG images.",
        )?;
        if scene.triangles != faces || scene.nodes.len() != 1 || scene.bones != 0 {
            return Err("A partition GLB does not contain exactly its assigned mesh faces.".into());
        }
        let bounds = Bounds {
            min: scene.min.to_array().map(f64::from),
            max: scene.max.to_array().map(f64::from),
        };
        if !bounds.valid() {
            return Err("A partition GLB has invalid world bounds.".into());
        }
        return Ok((info, Some(bounds)));
    }
    let valid = if format == PartitionFormat::Fbx {
        fbx_container(&mut file, info.bytes)
            .map_err(|_| "Cannot verify the binary FBX partition container.")?
    } else {
        let mut magic = [0; 7];
        file.read_exact(&mut magic).is_ok()
            && (&magic == b"BLENDER" || magic.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]))
    };
    if !valid {
        return Err("A partition FBX or BLEND container is malformed.".into());
    }
    file.rewind()
        .map_err(|_| "Cannot recheck a Blender partition output.")?;
    if projects::stream(file, io::sink(), info.bytes)
        .map_err(|_| "A Blender partition output changed while checking its size.")?
        .1
        != info.sha256
    {
        return Err("A Blender partition output failed its SHA-256 check.".into());
    }
    Ok((info, None))
}

pub(crate) fn exact_partition_files(dir: &Path, names: impl IntoIterator<Item = String>) -> R<()> {
    let mut wanted: HashSet<_> = names.into_iter().collect();
    if projects::directory(dir).ok().as_deref() != Some(dir) {
        return Err("The partition storage folder is missing or unsafe.".into());
    }
    for file in fs::read_dir(dir).map_err(|_| "Cannot inspect the exact partition files.")? {
        let file = file.map_err(|_| "Cannot inspect the exact partition files.")?;
        if !file
            .file_name()
            .to_str()
            .is_some_and(|name| wanted.remove(name))
            || !file.file_type().is_ok_and(|kind| kind.is_file())
        {
            return Err("The partition folder contains an extra or unsafe file.".into());
        }
    }
    if !wanted.is_empty() {
        return Err("The partition folder is incomplete.".into());
    }
    Ok(())
}

fn verify_report(
    raw: WorkerReport,
    dir: &Path,
    sha256: &str,
    inventory: &Inventory,
    plan: &PartitionPlan,
) -> R<PartitionEvidence> {
    let report: Report = serde_json::from_slice(&raw.bytes)
        .map_err(|_| "Invalid Blender shared partition report.")?;
    let count = plan.targets.len();
    if report.schema_version != 1
        || report.mode != "partition"
        || !report.ok
        || report.autoexec != "disabled"
        || report.source_hash != sha256
        || !inventory.same_components(&report.components)
        || !report.conservation.exact(plan.source_faces)
        || report.outputs.len() != 2 * count + 1
    {
        return Err(
            "Blender partition did not verify the exact source, inventory and face conservation."
                .into(),
        );
    }
    use PartitionFormat::*;
    exact_partition_files(
        dir,
        (0..count)
            .flat_map(|i| [Fbx.file_name(i), Glb.file_name(i)])
            .chain(std::iter::once(Blend.file_name(0))),
    )?;
    let mut outputs = report.outputs.into_iter();
    let mut groups = Vec::with_capacity(count);
    let mut budget = MAX_BATCH;
    for (i, (item, target)) in plan.targets.iter().enumerate() {
        let fbx_name = Fbx.file_name(i);
        let glb_name = Glb.file_name(i);
        let (fbx_hash, Some(join)) = output_fields(
            outputs.next().unwrap(),
            Fbx,
            &dir.join(&fbx_name),
            Some(*item),
        )?
        else {
            return Err("A partition group lacks its verified join evidence.".into());
        };
        let (glb_hash, glb_join) = output_fields(
            outputs.next().unwrap(),
            Glb,
            &dir.join(&glb_name),
            Some(*item),
        )?;
        if glb_join.as_ref() != Some(&join) || !join.valid(target) {
            return Err("Partition join did not preserve the assigned geometry, UVs, normals and materials.".into());
        }
        let (fbx, _) = verify_asset(
            dir,
            &fbx_name,
            Fbx,
            fbx_hash,
            target.face_count,
            &mut budget,
        )?;
        let (glb, Some(preview_bounds)) = verify_asset(
            dir,
            &glb_name,
            Glb,
            glb_hash,
            target.face_count,
            &mut budget,
        )?
        else {
            return Err("A partition GLB has no checked preview bounds.".into());
        };
        groups.push(PartitionGroup {
            item_id: *item,
            fbx,
            glb,
            preview_bounds,
            join,
        });
    }
    let name = Blend.file_name(0);
    let (blend_hash, _) = output_fields(outputs.next().unwrap(), Blend, &dir.join(&name), None)?;
    let (blend, _) = verify_asset(dir, &name, Blend, blend_hash, 0, &mut budget)?;
    let result = PartitionEvidence {
        report_sha256: raw.sha256,
        conservation: report.conservation,
        groups,
        blend,
    };
    if !result.valid(plan) {
        return Err("The exported partition bounds or preserved surfaces do not match the assigned inventory.".into());
    }
    Ok(result)
}

pub(crate) fn partition_shared_model<T>(
    input: File,
    bytes: u64,
    sha256: &str,
    inventory: &Inventory,
    plan: &PartitionPlan,
    receive: impl FnOnce(PartitionEvidence, &Path) -> R<T>,
) -> R<T> {
    partition_checked_source(input, bytes, sha256, plan, |report, folder| {
        receive(
            verify_report(report, folder, sha256, inventory, plan)?,
            folder,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";
    const SECOND: &str = "bbbbbbbbbbbbbbbbbbbbbbbb";
    const TARGET_A: &str = "184fd87d-5ea0-4165-abe5-8396e72dacf1";
    const TARGET_B: &str = "5afa3b9b-410c-43e8-b10f-f8c8daba896f";
    const OMITTED: &str = "ef99aa29-4a9d-4b15-aabd-c1acef5c2131";

    fn plan() -> (Inventory, Vec<Uuid>, Vec<FaceAssignment>) {
        let id = |s| Uuid::parse_str(s).unwrap();
        let inventory = serde_json::from_value(json!({
            "objects":[{"object":"North","faceCount":3},{"object":"South","faceCount":2}],
            "components":[
                {"object":"North","componentId":FIRST,"faceCount":3,"faceIndices":[0,1,2],"materials":[],
                    "bounds":{"min":[1,-9,4],"max":[3,-7,8]}},
                {"object":"South","componentId":SECOND,"faceCount":2,"faceIndices":[0,1],"materials":[],
                    "bounds":{"min":[-3,5,0],"max":[-2,6,1]}}
            ],
        })).unwrap();
        let row = |group: &str, component: &str, faces: &[u32]| FaceAssignment {
            item_id: group.into(),
            component_id: component.into(),
            face_indices: faces.to_vec(),
        };
        (
            inventory,
            vec![id(TARGET_A), id(TARGET_B), id(OMITTED)],
            vec![
                row(TARGET_B, FIRST, &[1]),
                row(TARGET_A, SECOND, &[1, 0]),
                row(TARGET_A, FIRST, &[2, 0]),
            ],
        )
    }

    #[test]
    fn directed_partition_canonicalizes_only_explicit_rows_and_checks_exact_face_union() {
        let (inventory, members, rows) = plan();
        let accepted = PartitionPlan::new(&inventory, &members, rows.clone()).unwrap();
        assert_eq!(accepted.source_faces, 5);
        assert_eq!(accepted.targets.len(), 2);
        assert!(!accepted.targets.contains_key(&members[2]));
        assert_eq!(
            accepted.blender_assignments(),
            json!([
                {"componentId":FIRST,"group":TARGET_A,"faceIndices":[0,2]},
                {"componentId":SECOND,"group":TARGET_A,"faceIndices":[0,1]},
                {"componentId":FIRST,"group":TARGET_B,"faceIndices":[1]},
            ])
        );
        for (index, key, value, error) in [
            (0, "faceIndices", json!([2]), "more than once"),
            (0, "faceIndices", json!([4]), "not owned"),
            (0, "itemId", json!(Uuid::new_v4()), "not an exact member"),
            (
                0,
                "componentId",
                json!(FIRST.to_uppercase()),
                "exact component IDs",
            ),
        ] {
            let mut bad = json!(rows);
            bad[index][key] = value;
            assert!(
                PartitionPlan::new(&inventory, &members, serde_json::from_value(bad).unwrap())
                    .err()
                    .unwrap()
                    .contains(error)
            );
        }
        let mut short = rows;
        short.pop();
        assert!(
            PartitionPlan::new(&inventory, &members, short)
                .err()
                .unwrap()
                .contains("missing")
        );
    }

    #[test]
    fn partition_file_schema_and_join_proof_are_closed_and_scope_exact() {
        let (inventory, members, rows) = plan();
        let plan = PartitionPlan::new(&inventory, &members, rows).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().canonicalize().unwrap().join("part-0.fbx");
        let valid = json!({
            "path":path,"hash":"a".repeat(64),"group":TARGET_A,"format":"fbx",
            "sourceObjectCount":2,"meshObjectCount":1,"sourceConnectedComponentCount":3,"connectedComponentCount":3,
            "vertexCount":8,"faceCount":4,"materialNames":["Paint","Steel"],"uvLayerNames":["UV"],
            "worldSurfacePreserved":true,"uvAndMaterialPreserved":true,"cornerNormalsPreserved":true,
            "maxSurfaceResidual":0.0000007,"tolerance":1e-5,"sourceObjectNames":["group_A","group_B"],
        });
        let proof = |input| output_fields(input, PartitionFormat::Fbx, &path, Some(members[0]));
        assert!(
            proof(valid.clone())
                .unwrap()
                .1
                .unwrap()
                .valid(&plan.targets[&members[0]])
        );
        for (key, value) in [
            ("path", json!("/not-our-outputs/part-0.fbx")),
            ("format", json!("glb")),
            ("group", json!(TARGET_B)),
            ("unknown", json!(true)),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            assert!(proof(bad).is_err(), "{key}");
        }
        for (key, value) in [
            ("cornerNormalsPreserved", json!(false)),
            ("connectedComponentCount", json!(2)),
            ("tolerance", json!(0.001)),
            ("maxSurfaceResidual", json!(0.0000101)),
            ("faceCount", json!(3)),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            assert!(
                !proof(bad)
                    .unwrap()
                    .1
                    .unwrap()
                    .valid(&plan.targets[&members[0]]),
                "{key}"
            );
        }
        for (name, ok) in [
            ("part-0.fbx", true),
            ("part-99.glb", true),
            ("partition.blend", true),
            ("part-100.fbx", false),
            ("part-00.fbx", false),
            ("part-0.obj", false),
            ("part-1/extra.glb", false),
            ("part--1.fbx", false),
        ] {
            assert_eq!(PartitionFormat::safe_file_name(name), ok, "{name}");
        }
    }
}
