//! Assemble a new GLB for one audited mesh without rewriting protected buffers.
use super::{asset_copy_audit::GeometryAudit, asset_texture_candidate::extension_bindings, *};
use crate::{workbench_asset::Opened, workspace::Review};
use gltf::binary::Glb;
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap};

const RECORD: usize = 32;

fn read_position(data: &[u8]) -> R<[f32; 3]> {
    if data.len() != 12 {
        return Err("Invalid POSITION vector length.".into());
    }
    let mut xyz = [0.0; 3];
    for (v, slice) in xyz.iter_mut().zip(data.chunks_exact(4)) {
        *v = f32::from_le_bytes(slice.try_into().map_err(err)?);
        if !v.is_finite() || v.abs() > 1e9 {
            return Err("Unbounded source or edited POSITION vector.".into());
        }
    }
    Ok(xyz)
}

pub(super) fn candidate_glb(
    source: &[u8],
    node_id: usize,
    object: &str,
    patch: &[u8],
) -> R<Vec<u8>> {
    super::asset_working_copy::closed_static(source)?;
    let glb = Glb::from_slice(source).map_err(err)?;
    if source.len() != glb.header.length as usize
        || patch.is_empty()
        || patch.len() % RECORD != 0
        || patch.len() / RECORD > 750_000
    {
        return Err("Invalid audited position payload or GLB container length.".into());
    }
    let doc = gltf::Gltf::from_slice(&glb.json).map_err(err)?;
    let old_bin = glb
        .bin
        .as_deref()
        .ok_or("Missing source GLB binary chunk.")?;
    let declared = doc
        .buffers()
        .next()
        .ok_or("Missing source buffer.")?
        .length();
    if old_bin.len() % 4 != 0 || declared > old_bin.len() || old_bin.len() - declared > 3 {
        return Err("Inconsistent source GLB buffer and padding.".into());
    }
    let node = doc
        .nodes()
        .nth(node_id)
        .ok_or("The audited GLB object is missing.")?;
    let mesh = node
        .mesh()
        .filter(|_| node.name() == Some(object))
        .ok_or("The audit does not match the exact GLB mesh object.")?;
    if doc.nodes().filter(|n| n.name() == Some(object)).count() != 1
        || doc
            .nodes()
            .filter(|n| n.mesh().is_some_and(|m| m.index() == mesh.index()))
            .count()
            != 1
    {
        return Err("The GLB mesh name or mesh data is shared.".into());
    }

    let original: Value = serde_json::from_slice(&glb.json).map_err(err)?;
    if extension_bindings(&original) {
        return Err("Position return does not reinterpret extensions.".into());
    }
    let mut owners = BTreeMap::<usize, usize>::new();
    for primitive in doc.meshes().flat_map(|m| m.primitives()) {
        for (_, attr) in primitive.attributes() {
            *owners.entry(attr.index()).or_default() += 1;
        }
        if let Some(idx) = primitive.indices() {
            *owners.entry(idx.index()).or_default() += 1;
        }
    }
    let supported: BTreeMap<_, _> = mesh
        .primitives()
        .filter_map(|p| {
            let attr = p.get(&gltf::mesh::Semantic::Positions)?;
            Some((attr.index(), attr))
        })
        .collect();
    let mut edits = BTreeMap::<usize, BTreeMap<usize, (&[u8], &[u8])>>::new();
    for r in patch.chunks_exact(RECORD) {
        let i = u32::from_le_bytes(r[..4].try_into().map_err(err)?) as usize;
        let v = u32::from_le_bytes(r[4..8].try_into().map_err(err)?) as usize;
        if !supported.contains_key(&i)
            || owners.get(&i) != Some(&1)
            || edits
                .entry(i)
                .or_default()
                .insert(v, (&r[8..20], &r[20..32]))
                .is_some()
        {
            return Err(
                "Position return would modify a shared, duplicate or unselected accessor.".into(),
            );
        }
    }

    let mut json = original.clone();
    let base_views = json["bufferViews"]
        .as_array()
        .ok_or("Missing GLB views.")?
        .len();
    let mut bin = old_bin.to_vec();
    let mut changed_accessors = Vec::new();
    for (idx, changes) in edits {
        let a = &supported[&idx];
        let view = a
            .view()
            .ok_or("The selected POSITION accessor is not dense.")?;
        let stride = view.stride().unwrap_or(12);
        let count = a.count();
        let start = view
            .offset()
            .checked_add(a.offset())
            .ok_or("Bad GLB POSITION offset.")?;
        if a.data_type() != gltf::accessor::DataType::F32
            || a.dimensions() != gltf::accessor::Dimensions::Vec3
            || a.normalized()
            || a.sparse().is_some()
            || stride < 12
            || stride % 4 != 0
            || start % 4 != 0
            || count == 0
            || count > 750_000
            || changes.keys().any(|v| *v >= count)
            || (count - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(a.offset()))
                .and_then(|n| n.checked_add(12))
                .is_none_or(|n| n > view.length())
            || view
                .offset()
                .checked_add(view.length())
                .is_none_or(|v| v > declared)
        {
            return Err("Unsupported, sparse or invalid POSITION range.".into());
        }
        let offset = bin.len();
        if offset
            .checked_add(count * 12)
            .is_none_or(|v| v as u64 > MAX_MODEL)
        {
            return Err("Geometry Candidate exceeds the bounded GLB size.".into());
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for i in 0..count {
            let from = start + stride * i;
            let stored = old_bin
                .get(from..from + 12)
                .ok_or("POSITION outside the source buffer.")?;
            let old = read_position(stored)?;
            let out = if let Some((before, after)) = changes.get(&i) {
                if read_position(before)? != old || read_position(after)? == old {
                    return Err("Original position changed or audited edit is empty.".into());
                }
                *after
            } else {
                stored
            };
            for (dim, x) in read_position(out)?.into_iter().enumerate() {
                min[dim] = min[dim].min(x);
                max[dim] = max[dim].max(x);
            }
            bin.extend_from_slice(out);
        }
        let new_view = base_views + changed_accessors.len();
        let body = json!({"buffer":0, "byteOffset":offset, "byteLength":count*12, "target":34962});
        json["bufferViews"]
            .as_array_mut()
            .ok_or("Missing GLB views.")?
            .push(body);
        let accessor = json["accessors"][idx]
            .as_object_mut()
            .ok_or("Missing selected accessor.")?;
        accessor.insert("bufferView".into(), new_view.into());
        accessor.remove("byteOffset");
        accessor.insert("min".into(), json!(min));
        accessor.insert("max".into(), json!(max));
        changed_accessors.push(idx);
    }
    json["buffers"][0]["byteLength"] = bin.len().into();
    let json = serde_json::to_vec(&json).map_err(err)?;
    if json
        .len()
        .checked_add(bin.len() + 32)
        .is_none_or(|v| v as u64 > MAX_MODEL)
    {
        return Err("Geometry Candidate exceeds the bounded GLB size.".into());
    }
    let output = Glb {
        header: glb.header,
        json: Cow::Owned(json),
        bin: Some(Cow::Owned(bin)),
    }
    .to_vec()
    .map_err(err)?;
    let reread = Glb::from_slice(&output).map_err(err)?;
    let mut protected: Value = serde_json::from_slice(&reread.json).map_err(err)?;
    if !reread
        .bin
        .as_deref()
        .is_some_and(|b| b.starts_with(old_bin))
    {
        return Err("Geometry Candidate rewrote bytes of the original BIN chunk.".into());
    }
    gltf::Gltf::from_slice(&output).map_err(err)?;
    protected["bufferViews"]
        .as_array_mut()
        .ok_or("Missing Candidate views.")?
        .truncate(base_views);
    protected["buffers"][0]["byteLength"] = declared.into();
    for i in changed_accessors {
        protected["accessors"][i] = original["accessors"][i].clone();
    }
    if protected != original {
        return Err("Geometry Candidate changed protected GLB properties.".into());
    }
    Ok(output)
}

pub(crate) fn submit_geometry_candidate(
    source: &Opened,
    audit: &GeometryAudit,
) -> R<(Review, crate::glb::Scene)> {
    submit_with_hook(source, audit, || Ok(()))
}

fn submit_with_hook(
    source: &Opened,
    audit: &GeometryAudit,
    before_commit: impl FnOnce() -> R<()>,
) -> R<(Review, crate::glb::Scene)> {
    source.check_approved_current()?;
    let (proof, origin) = audit.prepare_return(source)?;
    let (node, patch) = proof.position_return()?;
    let candidate = candidate_glb(source.encoded(), node, &proof.object, patch)?;
    let name = format!(
        "{} · geometry edit.glb",
        proof.object.chars().take(128).collect::<String>()
    );
    let scene = crate::glb::parse_staged_bytes(name.into(), candidate)?;
    proof.verify_geometry_candidate(source, &scene.bytes)?;
    before_commit()?;
    let review = source.stage_geometry_edit(&scene.bytes, origin, || {
        proof.check_geometry_package(source)
    })?;
    Ok((review, scene))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind},
        workbench_asset::Request,
        workspace::Slot,
    };
    use std::{path::PathBuf, sync::Barrier};

    #[test]
    #[ignore = "requires actual Blender 5.3 working-copy edit fixtures"]
    fn real_geometry_candidate_keeps_original_bin_exact_and_rejects_stale_submissions() {
        let fixtures = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_GEOMETRY").unwrap());
        let raw = fs::read(fixtures.join("source.glb")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(temp.path().join("app"));
        let project = lib.create("Geometry Candidate test").unwrap();
        let (catalog, review) = Catalog::default()
            .add(&project.root, "Lantern.glb", Kind::Prop, &raw)
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let rev = review.current.as_ref().unwrap();
        catalog.approve(&project.root, &card.id, rev.id()).unwrap();
        let opened = Request {
            root: project.root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: rev.id().into(),
        }
        .open()
        .unwrap()
        .0;
        let package = temp.path().join("working-copy");
        fs::create_dir(&package).unwrap();
        for f in ["source.glb", "baseline.blend", "verification.json"] {
            fs::copy(fixtures.join(f), package.join(f)).unwrap();
        }
        let mut m: Value =
            serde_json::from_slice(&fs::read(fixtures.join("manifest.json")).unwrap()).unwrap();
        m["projectId"] = project.info.id.clone().into();
        m["assetId"] = card.id.clone().into();
        fs::write(
            package.join("manifest.json"),
            serde_json::to_vec(&m).unwrap(),
        )
        .unwrap();
        let workfile = package.join("working.blend");
        let populate = || {
            fs::copy(fixtures.join("vertex.blend"), &workfile).unwrap();
        };
        populate();
        let audit =
            crate::production::audit_asset_copy_geometry(&opened, "Cone", &package).unwrap();
        let original_review = fs::read(folder.join("review.json")).unwrap();
        let original_catalog = fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap();
        assert_eq!(audit.changed_vertices, 1);
        let refused = submit_with_hook(&opened, &audit, || {
            fs::copy(fixtures.join("uv.blend"), &workfile).map_err(err)?;
            Ok(())
        })
        .err()
        .unwrap();
        assert!(refused.contains("changed"), "{refused}");
        assert_eq!(
            fs::read(folder.join("review.json")).unwrap(),
            original_review
        );
        assert!(submit_geometry_candidate(&opened, &audit).is_err());
        populate();
        let barrier = Barrier::new(2);
        let results = std::thread::scope(|s| {
            let one = || {
                barrier.wait();
                submit_geometry_candidate(&opened, &audit)
            };
            let a = s.spawn(one);
            let b = s.spawn(one);
            [a.join().unwrap(), b.join().unwrap()]
        });
        let winner = results
            .into_iter()
            .filter_map(Result::ok)
            .collect::<Vec<_>>();
        let [(review2, scene)] = winner.as_slice() else {
            panic!("Expected exactly one successful publisher");
        };
        let candidate = review2.candidate.as_ref().unwrap();
        let origin = candidate.geometry_edit.as_ref().unwrap();
        assert_eq!(origin.object, "Cone");
        assert_eq!(origin.changed_vertices, 1);
        assert_eq!(origin.baseline_sha256, rev.id());
        assert_eq!(review2.current.as_ref(), Some(rev));
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            original_catalog
        );
        let saved = Review::open(&folder).unwrap();
        assert_eq!(saved.candidate.as_ref(), Some(candidate));
        let old = Glb::from_slice(&raw).unwrap();
        let new = Glb::from_slice(&scene.bytes).unwrap();
        assert!(
            new.bin
                .as_deref()
                .unwrap()
                .starts_with(old.bin.as_deref().unwrap())
        );
        assert!(!String::from_utf8_lossy(&new.json).contains("_AETHERFLOW_POSITION_RETURN_ID"));
        let backup = lib.backup(&project, None).unwrap();
        let moved = temp.path().join("moved-backup");
        fs::rename(backup, &moved).unwrap();
        let restored = lib.restore(&moved).unwrap();
        let copied = Review::open(&card.path(&restored.root)).unwrap();
        assert_eq!(copied.current.as_ref(), Some(rev));
        assert_eq!(copied.candidate.as_ref(), Some(candidate));
        assert!(submit_geometry_candidate(&opened, &audit).is_err());
    }
    #[test]
    #[ignore = "requires actual multi-primitive GLBs and Blender 5.3"]
    fn real_geometry_candidate_maps_identical_positions_by_primitive_not_coordinate() {
        let inputs = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_GEOMETRY_MULTI").unwrap());
        for shared in [false, true] {
            let raw =
                fs::read(inputs.join(if shared { "shared.glb" } else { "multi.glb" })).unwrap();
            let temp = tempfile::tempdir().unwrap();
            let lib = crate::projects::Library::at(temp.path().join("app"));
            let project = lib.create("Multi material test").unwrap();
            let (catalog, review) = Catalog::default()
                .add(&project.root, "Lantern.glb", Kind::Prop, &raw)
                .unwrap();
            let card = &catalog.entries[0];
            let rev = review.current.as_ref().unwrap();
            catalog.approve(&project.root, &card.id, rev.id()).unwrap();
            let opened = Request {
                root: project.root.clone(),
                asset: card.id.clone(),
                slot: Slot::Current,
                digest: rev.id().into(),
            }
            .open()
            .unwrap()
            .0;
            let package =
                crate::production::export_asset_working_copy(&opened, temp.path()).unwrap();
            let python = temp.path().join("edit.py");
            fs::write(
                &python,
                r#"
import bpy
obj = bpy.data.objects["Cone"]
m = obj.data
first = {}
for p in m.polygons:
    first[p.material_index] = min(first.get(p.material_index, len(m.vertices)), *p.vertices)
a, b = [m.vertices[i] for i in sorted(first.values())]
assert a.index != b.index and a.co == b.co
a.co.z += 0.02
b.co.z -= 0.04
m.update()
bpy.context.preferences.filepaths.save_version = 0
bpy.ops.wm.save_as_mainfile(filepath=bpy.data.filepath, compress=True)
"#,
            )
            .unwrap();
            let edited =
                std::process::Command::new(std::env::var_os("AETHERFLOW_BLENDER").unwrap())
                    .args(["-b", "--disable-autoexec"])
                    .arg(package.join("working.blend"))
                    .args(["--python-exit-code", "1", "--python"])
                    .arg(&python)
                    .output()
                    .unwrap();
            assert!(
                edited.status.success(),
                "{}",
                String::from_utf8_lossy(&edited.stdout)
            );
            let audit =
                crate::production::audit_asset_copy_geometry(&opened, "Cone", &package).unwrap();
            assert_eq!(audit.changed_vertices, 2);
            let result = submit_geometry_candidate(&opened, &audit);
            if shared {
                let error = result.err().unwrap();
                assert!(error.contains("distinct"), "{error}");
                assert!(
                    Review::open(&card.path(&project.root))
                        .unwrap()
                        .candidate
                        .is_none()
                );
            } else {
                let (state, scene) = result.unwrap();
                assert_eq!(
                    state
                        .candidate
                        .as_ref()
                        .unwrap()
                        .geometry_edit
                        .as_ref()
                        .unwrap()
                        .changed_vertices,
                    2
                );
                let old = Glb::from_slice(&raw).unwrap();
                let new = Glb::from_slice(&scene.bytes).unwrap();
                let old_json: Value = serde_json::from_slice(&old.json).unwrap();
                let new_json: Value = serde_json::from_slice(&new.json).unwrap();
                assert_eq!(
                    new_json["bufferViews"].as_array().unwrap().len(),
                    old_json["bufferViews"].as_array().unwrap().len() + 2
                );
                assert!(
                    new.bin
                        .as_deref()
                        .unwrap()
                        .starts_with(old.bin.as_deref().unwrap())
                );
            }
        }
    }
}
