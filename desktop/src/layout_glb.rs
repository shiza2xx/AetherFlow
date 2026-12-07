//! Assemble a core glTF 2.0 static scene without transcoding source buffer data.
//! Format and four-byte alignment: https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html
use crate::{
    asset_layout::Layout,
    asset_sets::Snapshot,
    glb::{self, Material, Scene, Tex},
    projects::checked_file,
};
use serde::Serialize;
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{Read, Write},
    path::Path,
};

const MAX_BIN: usize = 350 * 1024 * 1024; // below the native 384 MiB GLB reader cap
const MAX_JSON: usize = 16 * 1024 * 1024;
type R<T> = Result<T, String>;
const TABLES: [&str; 8] = [
    "bufferViews",
    "accessors",
    "samplers",
    "images",
    "textures",
    "materials",
    "meshes",
    "nodes",
];

#[derive(Clone, Copy, Debug, Default)]
struct Offset {
    start: usize,
    count: usize,
}
type Tables = BTreeMap<&'static str, Offset>;

#[derive(Debug, Serialize)]
struct PayloadProof {
    sha256: String,
    bin_offset: usize,
    bin_size: usize,
    bin_sha256: String,
}
#[derive(Debug, Serialize)]
struct ParentProof {
    instance: u32,
    asset_sha256: String,
    root: usize,
    children: Vec<usize>,
    name: String,
    matrix_column_major: [f32; 16],
}
#[derive(Debug, Serialize)]
pub struct Audit {
    format: u8,
    scene_sha256: String,
    triangles: usize,
    primitive_instances: usize,
    source_meshes: usize,
    positions_max_abs_delta: f32,
    normals_max_abs_delta: f32,
    tangent_max_abs_delta: f32,
    verified_vertices: usize,
    embedded_payloads: Vec<PayloadProof>,
    placements: Vec<ParentProof>,
    verified_attributes: Vec<&'static str>,
    reopened: bool,
    unity_import_verified: bool,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn array<'a>(j: &'a J, key: &str) -> R<&'a [J]> {
    match j.get(key) {
        None => Ok(&[]),
        Some(v) => v
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| format!("{key} must be an array.")),
    }
}
fn index(j: &J, label: &str) -> R<usize> {
    j.as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("Invalid glTF index or size: {label}."))
}
fn obj(j: &J, fields: &[&str], at: &str) -> R<()> {
    let Some(o) = j.as_object() else {
        return Err(format!("Expected glTF object at {at}."));
    };
    if let Some(key) = o
        .keys()
        .find(|k| k.as_str() != "extras" && !fields.contains(&k.as_str()))
    {
        return Err(format!(
            "Unsupported glTF field {at}.{key}; no combined file published."
        ));
    }
    Ok(())
}
fn rebase(val: &mut J, off: Offset, label: &str) -> R<()> {
    let n = index(val, label)?;
    if n >= off.count {
        return Err(format!("glTF index out of bounds: {label}."));
    }
    *val = json!(off.start + n);
    Ok(())
}
fn maybe(j: &mut J, key: &str, off: Offset) -> R<()> {
    if let Some(v) = j.get_mut(key) {
        rebase(v, off, key)?;
    }
    Ok(())
}
fn required(j: &mut J, key: &str, off: Offset) -> R<()> {
    let v = j
        .get_mut(key)
        .ok_or_else(|| format!("Missing glTF {key}."))?;
    rebase(v, off, key)
}
fn refs(j: &mut J, key: &str, off: Offset) -> R<()> {
    if let Some(v) = j.get_mut(key) {
        for i in v
            .as_array_mut()
            .ok_or_else(|| format!("Invalid glTF {key} list."))?
        {
            rebase(i, off, key)?;
        }
    }
    Ok(())
}
fn texture_info(j: &mut J, key: &str, tex: Offset, extra: &[&str]) -> R<()> {
    if let Some(v) = j.get_mut(key) {
        let mut fields = vec!["index", "texCoord"];
        fields.extend(extra);
        obj(v, &fields, key)?;
        required(v, "index", tex)?;
    }
    Ok(())
}

#[derive(Default)]
struct Builder {
    bin: Vec<u8>,
    tables: BTreeMap<&'static str, Vec<J>>,
    roots: Vec<J>,
    proof: Vec<PayloadProof>,
    placements: Vec<ParentProof>,
}

struct Source {
    offsets: Tables,
    local_nodes: Vec<J>,
    local_roots: Vec<usize>,
    asset: J,
    scene: J,
    root_extras: J,
    buffer_extras: J,
}

fn binary(bytes: &[u8]) -> R<gltf::binary::Glb<'_>> {
    let glb = gltf::binary::Glb::from_slice(bytes).map_err(err)?;
    if glb.header.version != 2
        || glb.header.length as usize != bytes.len()
        || glb.json.len() > MAX_JSON
    {
        return Err("Invalid glTF 2.0 container or oversized JSON.".into());
    }
    Ok(glb)
}

impl Builder {
    fn add_source(&mut self, bytes: &[u8], sha: &str) -> R<Source> {
        let glb = binary(bytes)?;
        let d: J = serde_json::from_slice(&glb.json).map_err(err)?;
        obj(
            &d,
            &[
                "asset",
                "scene",
                "scenes",
                "nodes",
                "meshes",
                "materials",
                "textures",
                "samplers",
                "images",
                "accessors",
                "bufferViews",
                "buffers",
                "extensionsUsed",
                "extensionsRequired",
                "animations",
                "skins",
                "cameras",
            ],
            "document",
        )?;
        for key in [
            "extensionsUsed",
            "extensionsRequired",
            "animations",
            "skins",
            "cameras",
        ] {
            if !array(&d, key)?.is_empty() {
                return Err(format!(
                    "Combined export cannot preserve {key}; export layout + source GLBs instead."
                ));
            }
        }
        let asset = d["asset"].clone();
        obj(
            &asset,
            &["version", "minVersion", "copyright", "generator"],
            "asset",
        )?;
        if asset["version"] != "2.0" || asset.get("minVersion").is_some_and(|v| v != "2.0") {
            return Err("Combined export supports core glTF 2.0 only.".into());
        }
        let buffer = array(&d, "buffers")?;
        if buffer.len() != 1 {
            return Err("Expected one embedded source GLB buffer.".into());
        }
        obj(&buffer[0], &["byteLength", "name"], "buffers[0]")?;
        let data = glb.bin.as_deref().ok_or("Missing source buffer.")?;
        let size = index(&buffer[0]["byteLength"], "buffers[0].byteLength")?;
        if size == 0 || size > data.len() || data.len() - size > 3 {
            return Err("Source BIN size does not match the declared buffer.".into());
        }
        let offset = self.bin.len().next_multiple_of(4);
        if offset.saturating_add(size) > MAX_BIN {
            return Err("Combined GLB exceeds its binary size limit.".into());
        }
        let mut offsets = Tables::new();
        for table in TABLES {
            let count = array(&d, table)?.len();
            if count > 32768 {
                return Err(format!("Source GLB table {table} is too large."));
            }
            offsets.insert(
                table,
                Offset {
                    start: self.tables.get(table).map_or(0, Vec::len),
                    count,
                },
            );
        }
        let mut decoded = BTreeMap::<&'static str, Vec<J>>::new();
        for table in TABLES.into_iter().filter(|t| *t != "nodes") {
            let mut rows = array(&d, table)?.to_vec();
            for item in &mut rows {
                match table {
                    "bufferViews" => {
                        obj(
                            item,
                            &[
                                "name",
                                "buffer",
                                "byteLength",
                                "byteOffset",
                                "byteStride",
                                "target",
                            ],
                            table,
                        )?;
                        if item["buffer"] != 0 {
                            return Err(
                                "Source GLB bufferView does not reference its BIN chunk.".into()
                            );
                        }
                        let start = item
                            .get("byteOffset")
                            .map_or(Ok(0), |v| index(v, "bufferView.byteOffset"))?;
                        let len = index(&item["byteLength"], "bufferView.byteLength")?;
                        if start.checked_add(len).is_none_or(|n| n > size) {
                            return Err("Source GLB buffer view outside BIN.".into());
                        }
                        item["byteOffset"] = json!(offset + start);
                    }
                    "accessors" => {
                        obj(
                            item,
                            &[
                                "name",
                                "bufferView",
                                "byteOffset",
                                "componentType",
                                "normalized",
                                "count",
                                "type",
                                "max",
                                "min",
                                "sparse",
                            ],
                            table,
                        )?;
                        maybe(item, "bufferView", offsets["bufferViews"])?;
                        if let Some(s) = item.get_mut("sparse") {
                            obj(s, &["count", "indices", "values"], "accessor.sparse")?;
                            obj(
                                &s["indices"],
                                &["bufferView", "byteOffset", "componentType"],
                                "sparse.indices",
                            )?;
                            obj(&s["values"], &["bufferView", "byteOffset"], "sparse.values")?;
                            required(&mut s["indices"], "bufferView", offsets["bufferViews"])?;
                            required(&mut s["values"], "bufferView", offsets["bufferViews"])?;
                        }
                    }
                    "samplers" => obj(
                        item,
                        &["name", "magFilter", "minFilter", "wrapS", "wrapT"],
                        table,
                    )?,
                    "images" => {
                        obj(item, &["name", "bufferView", "mimeType"], table)?;
                        required(item, "bufferView", offsets["bufferViews"])?;
                        if !matches!(item["mimeType"].as_str(), Some("image/png" | "image/jpeg")) {
                            return Err(
                                "Combined export requires embedded PNG or JPEG maps.".into()
                            );
                        }
                    }
                    "textures" => {
                        obj(item, &["name", "source", "sampler"], table)?;
                        required(item, "source", offsets["images"])?;
                        maybe(item, "sampler", offsets["samplers"])?;
                    }
                    "materials" => {
                        obj(
                            item,
                            &[
                                "name",
                                "pbrMetallicRoughness",
                                "normalTexture",
                                "occlusionTexture",
                                "emissiveTexture",
                                "emissiveFactor",
                                "alphaMode",
                                "alphaCutoff",
                                "doubleSided",
                            ],
                            table,
                        )?;
                        if let Some(p) = item.get_mut("pbrMetallicRoughness") {
                            obj(
                                p,
                                &[
                                    "baseColorTexture",
                                    "baseColorFactor",
                                    "metallicRoughnessTexture",
                                    "metallicFactor",
                                    "roughnessFactor",
                                ],
                                "PBR",
                            )?;
                            texture_info(p, "baseColorTexture", offsets["textures"], &[])?;
                            texture_info(p, "metallicRoughnessTexture", offsets["textures"], &[])?;
                        }
                        texture_info(item, "normalTexture", offsets["textures"], &["scale"])?;
                        texture_info(item, "occlusionTexture", offsets["textures"], &["strength"])?;
                        texture_info(item, "emissiveTexture", offsets["textures"], &[])?;
                    }
                    "meshes" => {
                        obj(item, &["name", "primitives"], table)?;
                        let ps = item["primitives"]
                            .as_array_mut()
                            .ok_or("Invalid mesh primitives.")?;
                        for p in ps {
                            obj(
                                p,
                                &["attributes", "indices", "material", "mode"],
                                "mesh primitive",
                            )?;
                            if p.get("mode").is_some_and(|v| v != 4) {
                                return Err("Only triangle-list meshes can be combined.".into());
                            }
                            let attrs = p["attributes"]
                                .as_object_mut()
                                .ok_or("Invalid primitive attributes.")?;
                            for (name, v) in attrs {
                                if name.starts_with("WEIGHTS_") || name.starts_with("JOINTS_") {
                                    return Err("Skinned geometry is unsupported in combined static scene export.".into());
                                }
                                rebase(v, offsets["accessors"], name)?;
                            }
                            maybe(p, "indices", offsets["accessors"])?;
                            maybe(p, "material", offsets["materials"])?;
                        }
                    }
                    _ => unreachable!(),
                }
            }
            decoded.insert(table, rows);
        }
        let local_nodes = array(&d, "nodes")?.to_vec();
        for n in &local_nodes {
            obj(
                n,
                &[
                    "name",
                    "mesh",
                    "children",
                    "matrix",
                    "translation",
                    "rotation",
                    "scale",
                ],
                "node",
            )?;
        }
        let scene_id = d.get("scene").map_or(Ok(0), |v| index(v, "scene"))?;
        let scene = array(&d, "scenes")?
            .get(scene_id)
            .ok_or("Source GLB has no active scene.")?
            .clone();
        obj(&scene, &["nodes", "name"], "active scene")?;
        let local_roots = array(&scene, "nodes")?
            .iter()
            .map(|n| index(n, "scene node"))
            .collect::<R<Vec<_>>>()?;
        if local_roots.is_empty() || local_roots.iter().any(|&i| i >= local_nodes.len()) {
            return Err("Invalid source scene roots.".into());
        }
        self.bin.resize(offset, 0);
        self.bin.extend_from_slice(&data[..size]);
        for (table, rows) in decoded {
            self.tables.entry(table).or_default().extend(rows);
        }
        self.proof.push(PayloadProof {
            sha256: sha.into(),
            bin_offset: offset,
            bin_size: size,
            bin_sha256: digest(&data[..size]),
        });
        Ok(Source {
            offsets,
            local_nodes,
            local_roots,
            asset,
            scene,
            root_extras: d["extras"].clone(),
            buffer_extras: buffer[0]["extras"].clone(),
        })
    }

    fn place(&mut self, src: &Source, i: &crate::asset_layout::Instance, label: &str) -> R<()> {
        let nodes = self.tables.entry("nodes").or_default();
        let base = nodes.len();
        let off = Offset {
            start: base,
            count: src.local_nodes.len(),
        };
        if base + off.count + 1 > 8192 {
            return Err("Combined scene exceeds the 8,192 node limit.".into());
        }
        for mut node in src.local_nodes.iter().cloned() {
            maybe(&mut node, "mesh", src.offsets["meshes"])?;
            refs(&mut node, "children", off)?;
            nodes.push(node);
        }
        let children = src.local_roots.iter().map(|x| base + x).collect::<Vec<_>>();
        let root = nodes.len();
        let matrix = i.transform.matrix().to_cols_array();
        let name = format!("Instance {:03} · {label}", i.id);
        nodes.push(json!({"name":name,"matrix":matrix,"children":children,
            "extras":{"aetherflow": {"instance":i.id,"sourceSHA256":i.sha256,
             "sourceAsset":src.asset,"sourceSceneName":src.scene.get("name"),"sourceSceneExtras":src.scene.get("extras"),
             "sourceDocumentExtras":src.root_extras,"sourceBufferExtras":src.buffer_extras}}}));
        self.roots.push(json!(root));
        self.placements.push(ParentProof {
            instance: i.id,
            asset_sha256: i.sha256.clone(),
            root,
            children,
            name,
            matrix_column_major: matrix,
        });
        Ok(())
    }

    fn write(&mut self, path: &Path, name: &str) -> R<()> {
        let mut d = json!({"asset":{"version":"2.0","generator":"AetherFlow Static Layout"},"scene":0,
            "scenes":[{"name":name,"nodes":self.roots}],"buffers":[{"byteLength":self.bin.len()}]});
        for (table, rows) in std::mem::take(&mut self.tables) {
            if !rows.is_empty() {
                d[table] = J::Array(rows);
            }
        }
        let mut header = serde_json::to_vec(&d).map_err(err)?;
        if header.len() > MAX_JSON {
            return Err("Combined GLB metadata exceeds its size limit.".into());
        }
        header.resize(header.len().next_multiple_of(4), b' ');
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(err)?;
        let size = 12 + 8 + header.len() + 8 + self.bin.len();
        f.write_all(b"glTF").map_err(err)?;
        for word in [2, size as u32, header.len() as u32, 0x4e4f534a] {
            f.write_all(&word.to_le_bytes()).map_err(err)?;
        }
        f.write_all(&header).map_err(err)?;
        for word in [self.bin.len() as u32, 0x004e4942] {
            f.write_all(&word.to_le_bytes()).map_err(err)?;
        }
        f.write_all(&self.bin).map_err(err)?;
        f.sync_all().map_err(err)?;
        self.bin = Vec::new();
        Ok(())
    }
}

fn verify_placements(bytes: &[u8], payloads: &[PayloadProof], placements: &[ParentProof]) -> R<()> {
    let glb = binary(bytes)?;
    let document: J = serde_json::from_slice(&glb.json).map_err(err)?;
    let data = glb.bin.ok_or("Reopened GLB has no embedded data.")?;
    for p in payloads {
        let payload = data
            .get(p.bin_offset..p.bin_offset + p.bin_size)
            .ok_or("Missing copied source payload.")?;
        if digest(payload) != p.bin_sha256 {
            return Err("Reopened GLB changed its exact source BIN payload.".into());
        }
    }
    let scene = &document["scenes"][0];
    let roots = array(scene, "nodes")?;
    if roots.len() != placements.len() {
        return Err("Reopened GLB placement count differs.".into());
    }
    for (r, p) in roots.iter().zip(placements) {
        if index(r, "scene root")? != p.root {
            return Err("Reopened GLB changed instance ordering.".into());
        }
        let node = document["nodes"]
            .get(p.root)
            .ok_or("Missing reopened placement node.")?;
        let matrix: [f32; 16] = serde_json::from_value(node["matrix"].clone()).map_err(err)?;
        if matrix != p.matrix_column_major
            || node["children"] != json!(p.children)
            || node["name"] != p.name
            || node["extras"]["aetherflow"]["instance"] != p.instance
            || node["extras"]["aetherflow"]["sourceSHA256"] != p.asset_sha256
        {
            return Err("Reopened GLB placement transform, hierarchy or identity differs.".into());
        }
    }
    Ok(())
}

fn same_material(a: &Material, b: &Material, sa: &Scene, sb: &Scene) -> bool {
    let texture = |a: Option<Tex>, b: Option<Tex>| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.wrap == b.wrap
                && sa.image_keys.get(a.image) == sb.image_keys.get(b.image)
                && sa.image_keys.get(a.image).is_some()
        }
        _ => false,
    };
    let channel = |a: Option<(Tex, f32)>, b: Option<(Tex, f32)>| match (a, b) {
        (None, None) => true,
        (Some((a, x)), Some((b, y))) => x == y && texture(Some(a), Some(b)),
        _ => false,
    };
    a.base == b.base
        && a.emission == b.emission
        && a.alpha == b.alpha
        && a.cutoff == b.cutoff
        && a.two_sided == b.two_sided
        && a.metallic == b.metallic
        && a.roughness == b.roughness
        && texture(a.albedo, b.albedo)
        && texture(a.mr, b.mr)
        && texture(a.emissive, b.emissive)
        && channel(a.normal, b.normal)
        && channel(a.occlusion, b.occlusion)
}

fn compare(expected: &Scene, actual: &Scene) -> R<(f32, f32, f32, usize)> {
    if actual.triangles != expected.triangles
        || actual.parts.len() != expected.parts.len()
        || actual.bones != 0
    {
        return Err("Reopened scene topology count differs from the native layout.".into());
    }
    let (mut dp, mut dn, mut dt, mut count) = (0.0_f32, 0.0_f32, 0.0_f32, 0);
    for (i, (a, b)) in expected.parts.iter().zip(&actual.parts).enumerate() {
        if a.tris != b.tris || a.verts.len() != b.verts.len() {
            return Err(format!(
                "Primitive {} lost triangle order, winding or vertices.",
                i + 1
            ));
        }
        let ma = expected
            .materials
            .get(a.mat)
            .ok_or("Missing source primitive material.")?;
        let mb = actual
            .materials
            .get(b.mat)
            .ok_or("Missing reopened primitive material.")?;
        if !same_material(ma, mb, expected, actual) {
            return Err(format!(
                "Primitive {} changed PBR factors, map bytes or sampler settings.",
                i + 1
            ));
        }
        for (v, w) in a.verts.iter().zip(&b.verts) {
            let p = (v.pos - w.pos).abs().max_element();
            let n = (v.normal - w.normal).abs().max_element();
            let t = (v.tangent - w.tangent).abs().max_element();
            // The raw buffers are exact; float deltas come only from the
            // different association of world matrices on native reopen.
            let position_budget = 2e-5 + 2e-7 * v.pos.abs().max_element();
            if p > position_budget
                || n > 0.00015
                || t > 0.00015
                || v.uv != w.uv
                || v.color != w.color
            {
                return Err(format!(
                    "Primitive {} changed world geometry, normals, tangents, UV or vertex color (deltas: {p}, {n}, {t}).",
                    i + 1
                ));
            }
            dp = dp.max(p);
            dn = dn.max(n);
            dt = dt.max(t);
            count += 1;
        }
    }
    Ok((dp, dn, dt, count))
}

pub fn write_checked(
    root: &Path,
    layout: &Layout,
    snap: &Snapshot,
    name: &str,
    path: &Path,
) -> R<Audit> {
    let mut builder = Builder::default();
    let mut sources = BTreeMap::new();
    for i in &layout.instances {
        let p = snap
            .parts
            .iter()
            .find(|p| p.asset == i.asset && p.sha256 == i.sha256)
            .ok_or("Missing frozen scene source.")?;
        if !sources.contains_key(&i.sha256) {
            let (f, len) = checked_file(root, &p.relative())?;
            if len != p.bytes || len > MAX_BIN as u64 {
                return Err(format!("{}: incorrect source size.", p.name));
            }
            let mut bytes = Vec::new();
            f.take(len + 1).read_to_end(&mut bytes).map_err(err)?;
            if bytes.len() as u64 != len || digest(&bytes) != p.sha256 {
                return Err(format!("{}: frozen source checksum mismatch.", p.name));
            }
            let src = builder
                .add_source(&bytes, &p.sha256)
                .map_err(|e| format!("{}: {e}", p.name))?;
            sources.insert(i.sha256.clone(), src);
        }
        builder.place(&sources[&i.sha256], i, &p.name)?;
    }
    let meshes = builder.tables.get("meshes").map_or(0, Vec::len);
    builder.write(path, name)?;
    let expected = layout.preview(root)?;
    let actual = glb::load_reusing(path, None)?;
    verify_placements(&actual.bytes, &builder.proof, &builder.placements)?;
    let (dp, dn, dt, count) = compare(&expected, &actual)?;
    Ok(Audit {
        format: 1,
        scene_sha256: digest(&actual.bytes),
        triangles: actual.triangles,
        primitive_instances: actual.parts.len(),
        source_meshes: meshes,
        positions_max_abs_delta: dp,
        normals_max_abs_delta: dn,
        tangent_max_abs_delta: dt,
        verified_vertices: count,
        embedded_payloads: builder.proof,
        placements: builder.placements,
        verified_attributes: vec![
            "positions",
            "winding",
            "normals",
            "tangents",
            "UV0",
            "color0",
            "PBR factors",
            "sampler wrap modes",
            "image payloads",
        ],
        reopened: true,
        unity_import_verified: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        asset_layout::{Instance, Transform},
        assets_catalog::tests::triangle,
    };

    fn repack(mut doc: J, bin: &[u8]) -> Vec<u8> {
        doc["buffers"][0]["byteLength"] = json!(bin.len());
        let mut j = serde_json::to_vec(&doc).unwrap();
        j.resize(j.len().next_multiple_of(4), b' ');
        let padded = bin.len().next_multiple_of(4);
        let mut glb = b"glTF".to_vec();
        let size = 12 + 8 + j.len() + 8 + padded;
        for n in [2, size as u32, j.len() as u32, 0x4e4f534a] {
            glb.extend(n.to_le_bytes());
        }
        glb.extend(j);
        glb.extend((padded as u32).to_le_bytes());
        glb.extend(0x004e4942u32.to_le_bytes());
        glb.extend(bin);
        glb.resize(size, 0);
        glb
    }

    #[test]
    fn keeps_sparse_accessor_and_bin_ranges_without_transcoding() {
        let a = triangle(1.);
        let first = binary(&a).unwrap();
        let mut document: J = serde_json::from_slice(&first.json).unwrap();
        let mut bin = first.bin.unwrap().into_owned();
        bin.extend([1, 0, 0, 0]);
        for x in [2f32, 0., 0.] {
            bin.extend(x.to_le_bytes());
        }
        document["bufferViews"].as_array_mut().unwrap().extend([
            json!({"buffer":0,"byteOffset":36,"byteLength":1}),
            json!({"buffer":0,"byteOffset":40,"byteLength":12}),
        ]);
        document["accessors"][0]["sparse"] = json!({"count":1,"indices":{"componentType":5121,"bufferView":1},"values":{"bufferView":2}});
        document["accessors"][0]["max"] = json!([2, 1, 0]);
        let b = repack(document.clone(), &bin);
        let mut merged = Builder::default();
        for (i, p) in [&a, &b, &a].into_iter().enumerate() {
            let sha = digest(p);
            let mut first = None;
            if i < 2 {
                first = Some(merged.add_source(p, &sha).unwrap());
            }
            // Last placement reuses exactly the first mesh and binary range.
            let reuse = Source {
                offsets: Tables::from([("meshes", Offset { start: 0, count: 1 })]),
                local_nodes: array(&document, "nodes").unwrap().to_vec(),
                local_roots: vec![0],
                asset: document["asset"].clone(),
                scene: document["scenes"][0].clone(),
                root_extras: J::Null,
                buffer_extras: J::Null,
            };
            let transform = Transform {
                translation: [i as f32 * 3., 0., 0.],
                ..Default::default()
            };
            merged
                .place(
                    first.as_ref().unwrap_or(&reuse),
                    &Instance {
                        id: i as u32 + 1,
                        asset: "test".into(),
                        sha256: sha,
                        transform,
                    },
                    "piece",
                )
                .unwrap();
        }
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("scene.glb");
        merged.write(&out, "test").unwrap();
        let actual = glb::load_reusing(&out, None).unwrap();
        verify_placements(&actual.bytes, &merged.proof, &merged.placements).unwrap();
        assert_eq!(actual.triangles, 3);
        assert_eq!(
            actual.parts[1]
                .verts
                .iter()
                .map(|v| v.pos.x)
                .fold(0., f32::max),
            5.
        );
        let raw = binary(&actual.bytes).unwrap();
        let tree: J = serde_json::from_slice(&raw.json).unwrap();
        assert_eq!(tree["meshes"].as_array().unwrap().len(), 2);
        assert_eq!(tree["accessors"][1]["sparse"]["indices"]["bufferView"], 2);
        assert_eq!(tree["accessors"][1]["sparse"]["values"]["bufferView"], 3);
        let mut damaged = actual.bytes.as_ref().clone();
        let start = damaged.len() - raw.bin.unwrap().len();
        damaged[start] ^= 1;
        assert!(verify_placements(&damaged, &merged.proof, &merged.placements).is_err());
        let mut moving = actual;
        moving.parts[0].verts[0].pos.x += 0.1;
        let unmodified = glb::load_reusing(&out, None).unwrap();
        assert!(compare(&unmodified, &moving).is_err());

        document["extensionsUsed"] = json!(["KHR_materials_unlit"]);
        let e = Builder::default().add_source(&repack(document, &bin), &"1".repeat(64));
        assert!(matches!(e,Err(e) if e.contains("extensionsUsed")));
    }
}
