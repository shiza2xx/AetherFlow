//! Repackage an explicitly selected local glTF 2.0 and referenced sidecars.
//! No external resolver, mesh conversion, or texture re-encoding is used.
use super::{
    groups::artifact_shape,
    mesh_obj::{Bundle, FILES_LIMIT, TOTAL, extension, relative},
    *,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const JSON_LIMIT: u64 = 8 * 1024 * 1024;
const MAX_BUFFERS: usize = 16;
const MAX_VIEWS: usize = 32_768;
const MAX_IMAGES: usize = 128;
const MAX_EXTERNAL_TEXELS: u64 = 224_000_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct GltfInput {
    pub(super) slot: String,
    pub(super) version: usize,
    model_sha256: String,
    pub(super) originals: Vec<Artifact>,
}

fn uri_path(uri: &str) -> R<String> {
    fn hex(c: u8) -> Option<u8> {
        (c as char).to_digit(16).map(|d| d as u8)
    }
    let reject = || "glTF dependencies must use safe local relative file URIs.".to_string();
    if uri.len() > 480 || uri.contains(['#', '?', '\\', ':']) {
        return Err(reject());
    }
    let mut result = Vec::new();
    for piece in uri.split('/') {
        if !result.is_empty() {
            result.push(b'/');
        }
        if piece.is_empty() {
            return Err(reject());
        }
        let bytes = piece.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let x = bytes.get(i + 1).and_then(|b| hex(*b)).ok_or_else(reject)?;
                let y = bytes.get(i + 2).and_then(|b| hex(*b)).ok_or_else(reject)?;
                let b = x * 16 + y;
                if matches!(b, b'/' | b'\\' | b'%' | b'#' | b'?') {
                    return Err(reject());
                }
                result.push(b);
                i += 3;
            } else {
                result.push(bytes[i]);
                i += 1;
            }
        }
    }
    let decoded = std::str::from_utf8(&result).map_err(|_| reject())?;
    relative(decoded).map_err(|_| reject())
}

fn can_repack_extension(key: &str) -> bool {
    // These optional extensions use ordinary texture indices retained unchanged
    // or contain scalar/material data. Do not repack compressed buffer or
    // vendor extensions whose internal offsets/indices aren't known here.
    matches!(
        key,
        "KHR_texture_transform"
            | "KHR_materials_unlit"
            | "KHR_materials_specular"
            | "KHR_materials_sheen"
            | "KHR_materials_anisotropy"
            | "KHR_materials_clearcoat"
            | "KHR_materials_transmission"
            | "KHR_materials_volume"
            | "KHR_materials_ior"
            | "KHR_materials_emissive_strength"
            | "KHR_materials_iridescence"
            | "KHR_materials_dispersion"
            | "KHR_mesh_quantization"
            | "KHR_lights_punctual"
    )
}
fn check_extensions(node: &Value) -> R<()> {
    match node {
        Value::Array(values) => {
            for v in values {
                check_extensions(v)?;
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                if key == "extras" {
                    continue;
                }
                if key == "extensions" {
                    let ext = value.as_object().ok_or("Malformed glTF extensions.")?;
                    if ext.keys().any(|key| !can_repack_extension(key)) {
                        return Err("This glTF contains an unsupported extension; export ordinary glTF 2.0.".into());
                    }
                }
                check_extensions(value)?;
            }
        }
        _ => (),
    }
    Ok(())
}
fn number(v: &Value) -> R<usize> {
    v.as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or("Invalid glTF byte count or index.".into())
}
fn align(bin: &mut Vec<u8>, data: &[u8]) -> R<usize> {
    let at = bin
        .len()
        .checked_add(3)
        .ok_or("glTF package is too large.")?
        & !3;
    if at.checked_add(data.len()).is_none_or(|n| n as u64 > TOTAL) {
        return Err("glTF embedded payload exceeds 192 MiB.".into());
    }
    bin.resize(at, 0);
    bin.extend(data);
    Ok(at)
}
fn mime(ext: &str) -> R<(&'static str, &'static str)> {
    match ext {
        "png" => Ok(("png", "image/png")),
        "jpg" | "jpeg" => Ok(("jpg", "image/jpeg")),
        _ => Err("glTF sidecar textures must be PNG or JPEG.".into()),
    }
}
fn pack(bundle: &mut Bundle, source: &str, output: &Path) -> R<()> {
    let mut doc: Value =
        serde_json::from_slice(&bundle.read(source, "gltf", JSON_LIMIT)?.bytes).map_err(err)?;
    if doc["asset"]["version"] != "2.0" {
        return Err("Select a local glTF 2.0 file.".into());
    }
    if let Some(ext) = doc.get("extensionsUsed") {
        if ext.as_array().is_none_or(|a| {
            a.iter()
                .any(|v| v.as_str().is_none_or(|s| !can_repack_extension(s)))
        }) {
            return Err(
                "This glTF uses an unsupported extension; export ordinary glTF 2.0.".into(),
            );
        }
    }
    check_extensions(&doc)?;
    let buffers = doc["buffers"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= MAX_BUFFERS)
        .ok_or("glTF must contain 1–16 external BIN buffers.")?;
    let mut bin = Vec::new();
    let mut layouts = Vec::new();
    for v in buffers {
        let p = uri_path(
            v["uri"]
                .as_str()
                .ok_or("glTF buffers must refer to local BIN files.")?,
        )?;
        if extension(&p) != "bin" {
            return Err("glTF buffers must refer to local BIN files.".into());
        }
        let size = number(&v["byteLength"])?;
        let bytes = &bundle.read(&p, "bin", TOTAL)?.bytes;
        if bytes.len() != size {
            return Err(format!(
                "glTF buffer does not match the declared byte count: {p}"
            ));
        }
        layouts.push((align(&mut bin, bytes)?, size));
    }
    let views = doc["bufferViews"]
        .as_array_mut()
        .filter(|a| a.len() <= MAX_VIEWS)
        .ok_or("glTF needs a valid buffer-view table.")?;
    for view in views.iter_mut() {
        let (start, len) = *layouts
            .get(number(&view["buffer"])?)
            .ok_or("Unknown glTF buffer.")?;
        let offset = view.get("byteOffset").map(number).transpose()?.unwrap_or(0);
        let len_view = number(&view["byteLength"])?;
        if len_view == 0 || offset.checked_add(len_view).is_none_or(|end| end > len) {
            return Err("glTF buffer view exceeds its original buffer.".into());
        }
        view["buffer"] = json!(0);
        view["byteOffset"] = json!(start + offset);
    }
    let original_views = views.len();
    let mut embedded = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    if let Some(images) = doc.get_mut("images") {
        let images = images
            .as_array_mut()
            .filter(|a| a.len() <= MAX_IMAGES)
            .ok_or("Invalid glTF image table.")?;
        for image in images {
            if let Some(uri) = image.get("uri") {
                if image.get("bufferView").is_some() {
                    return Err("glTF image has two sources.".into());
                }
                let path = uri_path(uri.as_str().ok_or("Invalid glTF image URI.")?)?;
                let (ext, mime) = mime(&extension(&path))?;
                if image.get("mimeType").is_some_and(|v| v != mime) {
                    return Err("glTF texture type does not match its file.".into());
                }
                let bytes = &bundle.read(&path, ext, MAX_IMAGE)?.bytes;
                let id = if let Some(id) = seen.get(&path) {
                    *id
                } else {
                    let offset = align(&mut bin, bytes)?;
                    let id = embedded.len();
                    embedded.push(json!({"buffer":0,"byteOffset":offset,"byteLength":bytes.len()}));
                    seen.insert(path, id);
                    id
                };
                image
                    .as_object_mut()
                    .ok_or("Invalid glTF image record.")?
                    .remove("uri");
                image["bufferView"] = json!(original_views + id);
                image["mimeType"] = json!(mime);
            } else if image.get("bufferView").is_none() {
                return Err("glTF image has no source.".into());
            } else if number(&image["bufferView"])? >= original_views {
                return Err("glTF image has an invalid source view.".into());
            }
        }
    }
    let views = doc["bufferViews"].as_array_mut().unwrap();
    if views.len() + embedded.len() > MAX_VIEWS {
        return Err("glTF has too many buffer views.".into());
    }
    views.extend(embedded);
    doc["buffers"] = json!([{"byteLength":bin.len()}]);
    let mut json_bytes = serde_json::to_vec(&doc).map_err(err)?;
    json_bytes.resize((json_bytes.len() + 3) & !3, b' ');
    bin.resize((bin.len() + 3) & !3, 0);
    let len = 28 + json_bytes.len() + bin.len();
    if len as u64 > TOTAL {
        return Err("Generated GLB exceeds 192 MiB.".into());
    }
    let mut file = io::BufWriter::new(File::create(output).map_err(err)?);
    let mut chunk = |size: usize| file.write_all(&(size as u32).to_le_bytes()).map_err(err);
    // Header and JSON/BIN chunks are built directly within checked size caps.
    chunk(0x4654_6c67)?;
    chunk(2)?;
    chunk(len)?;
    chunk(json_bytes.len())?;
    chunk(0x4e4f_534a)?;
    file.write_all(&json_bytes).map_err(err)?;
    file.write_all(&(bin.len() as u32).to_le_bytes())
        .map_err(err)?;
    file.write_all(b"BIN\0").map_err(err)?;
    file.write_all(&bin).map_err(err)?;
    file.flush().map_err(err)
}

pub(super) struct PinnedGltf {
    bundle: Bundle,
    model: Artifact,
    bytes: std::sync::Arc<Vec<u8>>,
}

fn pack_pinned_glb(
    root: &Path, member: &Path, budget: u64, manifest: BTreeMap<String, String>,
    expected: &str,
) -> R<(Bundle, tempfile::TempDir, String)> {
    let filename = member.file_name().and_then(|name| name.to_str()).ok_or("Invalid inbox glTF name.")?;
    if manifest.is_empty() || manifest.len() > FILES_LIMIT || !valid_digest(expected)
        || manifest.get(filename).map(String::as_str) != Some(expected)
        || manifest.keys().map(|path| path.to_lowercase()).collect::<BTreeSet<_>>().len() != manifest.len()
        || manifest.iter().any(|(path, sha)| {
            relative(path).as_deref() != Ok(path.as_str()) || !valid_digest(sha)
                || if path == filename { extension(path) != "gltf" }
                    else { !matches!(extension(path).as_str(), "bin" | "png" | "jpg" | "jpeg") }
        }) {
        return Err("Supply the exact safe glTF and sidecar paths with their SHA-256 values.".into());
    }
    let parent = member.parent().ok_or("Missing glTF inbox directory.")?;
    let mut bundle = Bundle::new(root, "glTF").with_pixel_limit(MAX_EXTERNAL_TEXELS)
        .pin_local_members(parent, budget, manifest);
    let scratch = tempfile::Builder::new().prefix("aetherflow-pinned-gltf-").tempdir().map_err(err)?;
    let output = scratch.path().join("model.glb");
    pack(&mut bundle, filename, &output)?;
    if !bundle.uses_every_pin() {
        return Err("The glTF manifest contains files not used by this exact import.".into());
    }
    Ok((bundle, scratch, filename.to_owned()))
}

pub(crate) fn valid_asset_gltf_originals(originals: &[Artifact], source: &str) -> bool {
    relative(source).as_deref() == Ok(source)
        && !source.contains('/')
        && (1..=FILES_LIMIT).contains(&originals.len())
        && originals.iter().filter(|a| a.extension == "gltf").count() == 1
        && originals.iter().any(|a| a.extension == "gltf" && a.original == source)
        && originals.iter().map(|a| a.original.to_lowercase()).collect::<BTreeSet<_>>().len() == originals.len()
        && originals.iter().map(|a| a.bytes).try_fold(0u64, u64::checked_add).is_some_and(|n| n <= TOTAL)
        && originals.iter().all(|a| {
            let (format, cap) = match extension(&a.original).as_str() {
                "gltf" => ("gltf", JSON_LIMIT), "bin" => ("bin", TOTAL),
                "png" => ("png", MAX_IMAGE), "jpg" | "jpeg" => ("jpg", MAX_IMAGE),
                _ => return false,
            };
            relative(&a.original).as_deref() == Ok(a.original.as_str())
                && artifact_shape(a, format) && a.bytes <= cap
        })
}

pub(crate) struct AssetGltfSnapshot {
    bundle: Bundle,
    scene: Option<glb::Scene>,
}

impl AssetGltfSnapshot {
    pub(crate) fn from_inbox(
        root: &Path, member: &Path, budget: u64, manifest: BTreeMap<String, String>,
        expected: &str,
    ) -> R<Self> {
        let (bundle, scratch, _) = pack_pinned_glb(root, member, budget, manifest, expected)?;
        let output = scratch.path().join("model.glb");
        let len = fs::metadata(&output).map_err(err)?.len();
        if len == 0 || len > MAX_MODEL {
            return Err("The prepared glTF model exceeds the GLB storage budget.".into());
        }
        let scene = glb::parse_staged_bytes(root.join(member), fs::read(&output).map_err(err)?)?;
        Ok(Self { bundle, scene: Some(scene) })
    }

    pub(crate) fn take_scene(&mut self) -> R<glb::Scene> { self.scene.take().ok_or_else(|| "Missing prepared glTF model.".into()) }
    pub(crate) fn originals(&self) -> impl Iterator<Item = (&Artifact, &[u8])> {
        self.bundle.contents().map(|entry| (&entry.raw, entry.bytes.as_slice()))
    }
    pub(crate) fn check_input_members(&self) -> R<()> { self.bundle.check() }
}

impl PinnedGltf {
    pub(super) fn from_inbox(
        root: &Path, member: &Path, budget: u64, manifest: BTreeMap<String, String>,
        expected: &str, slot: Slot,
    ) -> R<Self> {
        let (bundle, scratch, filename) = pack_pinned_glb(root, member, budget, manifest, expected)?;
        let output = scratch.path().join("model.glb");
        let (mut model, bytes) = Route::prepare_ingest(slot, &output, marked(&output)?, None, None)?;
        model.original = filename;
        Ok(Self { bundle, model, bytes })
    }

    pub(super) fn member_count(&self) -> usize { self.bundle.contents().count() }
    pub(super) fn encoded_bytes(&self) -> u64 { self.bundle.contents().map(|entry|entry.raw.bytes).sum() }

    pub(super) fn publish(&self, route: &Route, dir: &Path, slot: Slot) -> R<Route> {
        self.bundle.check()?;
        route.publish_gltf_bundle(dir, slot, &self.bundle, &self.model, self.bytes.as_slice())
    }
}

pub(super) enum PairMesh {
    Gltf(PinnedGltf),
    Fbx(super::mesh_fbx::PreparedMeshFbx),
    Obj(super::ObjSourceSnapshot, Artifact, glb::Scene),
    Glb(Artifact, std::sync::Arc<Vec<u8>>),
}

impl PairMesh {
    pub(super) fn recheck(&self)->R<()>{
        match self {
            Self::Gltf(value)=>value.bundle.check(),
            Self::Obj(snapshot,..)=>snapshot.check_input_members(),
            _=>Ok(()),
        }
    }
}

#[cfg(test)]
pub(crate) use tests::tiny as minimal_gltf_bundle;

impl Route {
    pub(super) fn publish_gltf_pair(&self,dir:&Path,rows:&[(Slot,&PairMesh)])->R<Self>{
        if rows.iter().map(|(_,item)| match item {
            PairMesh::Gltf(value)=>value.model.bytes,
            PairMesh::Glb(value,_) | PairMesh::Obj(_,value,_)=>value.bytes,
            PairMesh::Fbx(value)=>value.derived_len(),
        }).try_fold(0u64,u64::checked_add).is_none_or(|total|total>MAX_MODEL) {
            return Err("The prepared GLB pair exceeds the 384 MiB storage budget.".into());
        }
        let mut next=self.clone();
        for (slot,item) in rows {
            self.check_stage(*slot)?;
            if next.items.get(&slot.key()).is_some_and(|versions| versions.len()>=8) {return Err("This slot has reached its immutable revision limit.".into());}
            if let PairMesh::Fbx(fbx)=item {
                fbx.index_for_empty_pair(&mut next,*slot);
                continue;
            }
            let models=next.items.entry(slot.key()).or_default();
            match item {
                PairMesh::Gltf(gltf)=>{
                    next.gltf_inputs.push(GltfInput{slot:slot.key(),version:models.len(),
                        model_sha256:gltf.model.sha256.clone(),
                        originals:gltf.bundle.contents().map(|entry|entry.raw.clone()).collect()});
                    models.push(gltf.model.clone());
                }
                PairMesh::Glb(model,_)=>models.push(model.clone()),
                PairMesh::Obj(source,model,_)=>{
                    next.obj_inputs.push(super::mesh_obj::ObjInput{slot:slot.key(),version:models.len(),
                        model_sha256:model.sha256.clone(),originals:source.originals().map(|(a,_)|a.clone()).collect()});
                    models.push(model.clone());
                }
                PairMesh::Fbx(_)=>unreachable!("FBX already indexed"),
            }
        }
        next.validate()?;
        for (_,item) in rows{
            match item {
                PairMesh::Gltf(gltf)=>{
                    for entry in gltf.bundle.contents(){store_bytes(dir,&entry.raw,&entry.bytes)?;}
                    store_bytes(dir,&gltf.model,&gltf.bytes)?;
                }
                PairMesh::Glb(model,bytes)=>store_bytes(dir,model,bytes)?,
                PairMesh::Fbx(fbx)=>fbx.write_pair_members(dir)?,
                PairMesh::Obj(source,model,scene)=>{
                    for (artifact,bytes) in source.originals(){store_bytes(dir,artifact,bytes)?;}
                    store_bytes(dir,model,&scene.bytes)?;
                }
            }
        }
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn gltf_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.gltf_inputs.iter().flat_map(|r| &r.originals)
    }
    pub(super) fn validate_gltf_inputs(&self) -> R<()> {
        let mut keys = BTreeSet::new();
        if self.gltf_inputs.len() > 32 {
            return Err("Invalid glTF input history.".into());
        }
        for r in &self.gltf_inputs {
            let item = self.items.get(&r.slot).and_then(|v| v.get(r.version));
            let original = r
                .originals
                .iter()
                .find(|f| f.extension == "gltf")
                .ok_or("Missing source glTF.")?;
            if !matches!(slot_for(&r.slot), Some(Slot::Mesh(..)))
                || !keys.insert((&r.slot, r.version))
                || item
                    .is_none_or(|a| a.sha256 != r.model_sha256 || a.original != original.original)
                || r.originals.len() > FILES_LIMIT
                || r.originals.iter().filter(|a| a.extension == "gltf").count() != 1
                || !r.originals.iter().any(|a| a.extension == "bin")
                || r.originals
                    .iter()
                    .map(|a| a.bytes)
                    .try_fold(0u64, u64::checked_add)
                    .is_none_or(|n| n > TOTAL)
                || r.originals
                    .iter()
                    .map(|a| &a.original)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != r.originals.len()
                || r.originals.iter().any(|a| {
                    let ext = extension(&a.original);
                    let (ty, cap) = match ext.as_str() {
                        "gltf" => ("gltf", JSON_LIMIT),
                        "bin" => ("bin", TOTAL),
                        "png" => ("png", MAX_IMAGE),
                        "jpg" | "jpeg" => ("jpg", MAX_IMAGE),
                        _ => return true,
                    };
                    !artifact_shape(a, ty)
                        || a.bytes > cap
                        || relative(&a.original).as_deref() != Ok(a.original.as_str())
                })
            {
                return Err(
                    "glTF originals do not match their stored mesh version and local paths.".into(),
                );
            }
        }
        Ok(())
    }
    fn current_gltf(&self, slot: Slot) -> Option<&GltfInput> {
        let key = slot.key();
        self.get(slot)?;
        let version = self.items.get(&key)?.len().checked_sub(1)?;
        self.gltf_inputs
            .iter()
            .find(|r| r.slot == key && r.version == version)
    }
    pub(super) fn check_gltf_source(&self, dir: &Path, slot: Slot) -> R<()> {
        if let Some(r) = self.current_gltf(slot) {
            for a in &r.originals {
                check_artifact(dir, a)?;
            }
        }
        Ok(())
    }
    pub fn ingest_mesh_gltf(&self, dir: &Path, slot: Slot, path: &Path) -> R<Self> {
        if !matches!(slot, Slot::Mesh(..)) || !path.is_absolute() {
            return Err("Select a local glTF for a head or body mesh slot.".into());
        }
        self.check_stage(slot)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Unsupported glTF filename.")?;
        if relative(name).as_deref() != Ok(name) || extension(name) != "gltf" {
            return Err("Select a local .gltf file.".into());
        }
        let folder =
            crate::projects::directory(path.parent().ok_or("Missing glTF parent folder.")?)?;
        let private = tempfile::Builder::new()
            .prefix("aetherflow-mesh-gltf-")
            .tempdir()
            .map_err(err)?;
        let output = private.path().join("model.glb");
        let mut bundle = Bundle::new(&folder, "glTF").with_pixel_limit(MAX_EXTERNAL_TEXELS);
        pack(&mut bundle, name, &output)?;
        let originals = bundle.contents().map(|i| i.raw.clone()).collect::<Vec<_>>();
        if self
            .current_gltf(slot)
            .is_some_and(|r| r.originals == originals)
        {
            let _guard = self.guard(dir)?;
            bundle.check()?;
            self.check_gltf_source(dir, slot)?;
            check_artifact(dir, self.get(slot).ok_or("Missing saved glTF version.")?)?;
            return Ok(self.clone());
        }
        if self.revision == u64::MAX || self.items.get(&slot.key()).is_some_and(|v| v.len() >= 8) {
            return Err("This slot has reached its immutable revision limit.".into());
        }
        let generated = marked(&output)?;
        let (mut model, bytes) = Self::prepare_ingest(slot, &output, generated, None, None)?;
        model.original = name.into();
        let _guard = self.guard(dir)?;
        bundle.check()?;
        self.publish_gltf_bundle(dir, slot, &bundle, &model, &bytes)
    }

    fn publish_gltf_bundle(&self, dir: &Path, slot: Slot, bundle: &Bundle, model: &Artifact, bytes: &[u8]) -> R<Self> {
        self.check_stage(slot)?;
        let originals = bundle.contents().map(|i| i.raw.clone()).collect();
        let mut next = self.clone();
        let versions = next.items.entry(slot.key()).or_default();
        next.gltf_inputs.push(GltfInput {
            slot: slot.key(),
            version: versions.len(),
            model_sha256: model.sha256.clone(),
            originals,
        });
        versions.push(model.clone());
        next.validate()?;
        for entry in bundle.contents() {
            store_bytes(dir, &entry.raw, &entry.bytes)?;
        }
        store_bytes(dir, model, bytes)?;
        next.save(dir)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        characters::Catalog,
        projects::{Library, Project},
    };

    pub(crate) fn tiny(folder: &Path) -> PathBuf {
        let glb = crate::glb::test_triangle(1);
        let chunks = gltf::binary::Glb::from_slice(&glb).unwrap();
        let data = chunks.bin.unwrap();
        fs::write(folder.join("positions.bin"), &data[..36]).unwrap();
        fs::write(folder.join("sparse.bin"), &data[36..]).unwrap();
        fs::create_dir(folder.join("Local maps")).unwrap();
        image::save_buffer(
            folder.join("Local maps/red.png"),
            &[181, 16, 24],
            1,
            1,
            image::ColorType::Rgb8,
        )
        .unwrap();
        let mut doc: Value = serde_json::from_slice(&chunks.json).unwrap();
        doc["buffers"] =
            json!([{"uri":"positions.bin","byteLength":36},{"uri":"sparse.bin","byteLength":16}]);
        doc["bufferViews"][1]["buffer"] = json!(1);
        doc["bufferViews"][1]["byteOffset"] = json!(0);
        doc["bufferViews"][2]["buffer"] = json!(1);
        doc["bufferViews"][2]["byteOffset"] = json!(4);
        doc["images"] = json!([{"uri":"Local%20maps/red.png"}]);
        doc["textures"] = json!([{"source":0}]);
        doc["materials"] = json!([{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}]);
        doc["meshes"][0]["primitives"][0]["material"] = json!(0);
        let file = folder.join("Sample one.gltf");
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        file
    }
    #[test]
    fn scoped_asset_gltf_packs_exact_sources_before_asset_registration() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("inbox");
        fs::create_dir(&folder).unwrap();
        let source = tiny(&folder);
        let names = ["Sample one.gltf", "positions.bin", "sparse.bin", "Local maps/red.png"];
        let pins: BTreeMap<String, String> = names.iter().map(|name| {
            (name.to_string(), digest(&fs::read(folder.join(name)).unwrap()))
        }).collect();
        let expected = pins["Sample one.gltf"].clone();
        let member = source.strip_prefix(root.path()).unwrap();
        let run = |pins| AssetGltfSnapshot::from_inbox(root.path(), member, TOTAL, pins, &expected);
        let mut snapshot = run(pins.clone()).unwrap();
        assert_eq!(snapshot.take_scene().unwrap().triangles, 1);
        assert_eq!(snapshot.originals().count(), names.len());
        for (artifact, bytes) in snapshot.originals() {
            assert_eq!(pins[&artifact.original], digest(bytes));
        }
        snapshot.check_input_members().unwrap();
        fs::write(folder.join("positions.bin"), vec![0; 36]).unwrap();
        assert!(snapshot.check_input_members().is_err());
        assert!(run(pins).is_err());
    }

    fn route(root: &Path, phase: usize) -> Route {
        let mut r = Route {
            completed: phase,
            source: vec!["a".repeat(64)],
            ..Route::default()
        };
        for previous in [1, 4].into_iter().filter(|previous| *previous < phase) {
            for slot in slots(previous) {
                let bytes = slot.key().into_bytes();
                let a = Artifact {
                    sha256: digest(&bytes),
                    original: slot.key(),
                    extension: if slot.model() { "glb" } else { "png" }.into(),
                    bytes: bytes.len() as u64,
                    triangles: slot.model().then_some(1),
                };
                store_bytes(root, &a, &bytes).unwrap();
                r.items.insert(slot.key(), vec![a]);
            }
        }
        r.save(root).unwrap();
        r
    }
    fn verify_pair(path: &Path, root: &Path, slot: Slot, route: &Route) {
        let expected: Value = serde_json::from_reader(File::open(path).unwrap()).unwrap();
        let model = route.get(slot).unwrap();
        let saved = fs::read(model.path(root)).unwrap();
        let chunks = gltf::binary::Glb::from_slice(&saved).unwrap();
        let actual: Value = serde_json::from_slice(&chunks.json).unwrap();
        let bin = chunks.bin.unwrap();
        for field in [
            "asset",
            "scenes",
            "scene",
            "nodes",
            "meshes",
            "accessors",
            "materials",
            "textures",
            "samplers",
            "animations",
            "skins",
            "extensionsUsed",
        ] {
            assert_eq!(expected[field], actual[field], "{field}");
        }
        for (src, dst) in expected["bufferViews"]
            .as_array()
            .unwrap()
            .iter()
            .zip(actual["bufferViews"].as_array().unwrap())
        {
            let buffer = &expected["buffers"][number(&src["buffer"]).unwrap()];
            let original = fs::read(
                path.parent()
                    .unwrap()
                    .join(uri_path(buffer["uri"].as_str().unwrap()).unwrap()),
            )
            .unwrap();
            let at = src
                .get("byteOffset")
                .map(number)
                .transpose()
                .unwrap()
                .unwrap_or(0);
            let start = number(&dst["byteOffset"]).unwrap();
            let len = number(&src["byteLength"]).unwrap();
            assert_eq!(dst["byteLength"], src["byteLength"]);
            assert_eq!(dst["byteStride"], src["byteStride"]);
            assert_eq!(dst["buffer"], 0);
            assert_eq!(&bin[start..start + len], &original[at..at + len]);
        }
        for (src, dst) in expected["images"]
            .as_array()
            .unwrap()
            .iter()
            .zip(actual["images"].as_array().unwrap())
        {
            let file = fs::read(
                path.parent()
                    .unwrap()
                    .join(uri_path(src["uri"].as_str().unwrap()).unwrap()),
            )
            .unwrap();
            let view = &actual["bufferViews"][number(&dst["bufferView"]).unwrap()];
            let start = number(&view["byteOffset"]).unwrap();
            let len = number(&view["byteLength"]).unwrap();
            assert_eq!(&bin[start..start + len], &file);
            assert_eq!(dst["name"], src["name"]);
            assert!(dst.get("uri").is_none());
        }
    }
    #[test]
    fn gltf_multi_buffer_repack_preserves_sparse_geometry_and_exact_embedded_map() {
        let source = tempfile::tempdir().unwrap();
        let selected = tiny(source.path());
        let target = tempfile::tempdir().unwrap();
        let r = route(target.path(), 4);
        let slot = Slot::Mesh(Part::Head, false);
        let next = r.ingest_mesh_gltf(target.path(), slot, &selected).unwrap();
        assert_eq!(r.completed, next.completed);
        assert_eq!(next.revision, r.revision + 1);
        assert!(next.get(Slot::Mesh(Part::Body, false)).is_none());
        verify_pair(&selected, target.path(), slot, &next);
        let model = next.get(slot).unwrap();
        let scene = crate::glb::load(&model.path(target.path())).unwrap();
        assert_eq!(scene.triangles, 1);
        assert_eq!(scene.max, glam::Vec3::new(5., 1., 0.));
        assert_eq!(scene.images[0].get_pixel(0, 0).0, [181, 16, 24, 255]);
        assert_eq!(next, Route::open(target.path()).unwrap());
        assert_eq!(
            next,
            next.ingest_mesh_gltf(target.path(), slot, &selected)
                .unwrap()
        );
        assert!(r.ingest_mesh_gltf(target.path(), slot, &selected).is_err());
    }
    #[test]
    fn gltf_missing_bad_references_bounds_and_extensions_never_publish() {
        let source = tempfile::tempdir().unwrap();
        let selected = tiny(source.path());
        let target = tempfile::tempdir().unwrap();
        let r = route(target.path(), 4);
        let slot = Slot::Mesh(Part::Head, false);
        let doc: Value = serde_json::from_reader(File::open(&selected).unwrap()).unwrap();
        for uri in [
            "https://example.test/x.bin",
            "file:x.bin",
            "/%74mp/a.bin",
            "//host/a.bin",
            "../a.bin",
            "%2e%2e/a.bin",
            "%2fetc/a.bin",
            "Dir%5Cfile.bin",
            "C%3A/a.bin",
            "%00bad.bin",
            "x.bin?arg=x",
            "x.bin#x",
            "malformed%.bin",
            "nonexisting.bin",
            "positions.bin.dll",
        ] {
            let mut bad = doc.clone();
            bad["buffers"][0]["uri"] = json!(uri);
            fs::write(&selected, serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(
                r.ingest_mesh_gltf(target.path(), slot, &selected).is_err(),
                "{uri}"
            );
            assert_eq!(r, Route::open(target.path()).unwrap());
        }
        let mut bad = doc.clone();
        bad["bufferViews"][1]["byteOffset"] = json!(16);
        fs::write(&selected, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(r.ingest_mesh_gltf(target.path(), slot, &selected).is_err());
        let mut bad = doc.clone();
        bad["bufferViews"][1]["extensions"] = json!({"EXT_meshopt_compression":{"buffer":1}});
        fs::write(&selected, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(r.ingest_mesh_gltf(target.path(), slot, &selected).is_err());
        fs::write(&selected, serde_json::to_vec(&doc).unwrap()).unwrap();
        fs::remove_file(source.path().join("Local maps/red.png")).unwrap();
        assert!(r.ingest_mesh_gltf(target.path(), slot, &selected).is_err());
        assert_eq!(r, Route::open(target.path()).unwrap());
    }
    #[cfg(unix)]
    #[test]
    fn gltf_does_not_follow_links_to_sidecars() {
        let source = tempfile::tempdir().unwrap();
        let selected = tiny(source.path());
        let target = tempfile::tempdir().unwrap();
        let r = route(target.path(), 4);
        let buf = source.path().join("positions.bin");
        let copy = source.path().join("outside.bin");
        fs::rename(&buf, &copy).unwrap();
        std::os::unix::fs::symlink(&copy, &buf).unwrap();
        assert!(
            r.ingest_mesh_gltf(target.path(), Slot::Mesh(Part::Head, false), &selected)
                .is_err()
        );
        assert_eq!(r, Route::open(target.path()).unwrap());
    }
    #[test]
    #[ignore = "Requires the actual Atelier split glTF fixture"]
    fn real_mesh_gltf_separate_materials_reopen_and_backup() {
        let selected = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MESH_GLTF").unwrap());
        let d = tempfile::tempdir().unwrap();
        let lib = Library::at(d.path().join("app"));
        let project = lib.create("Atelier Separate glTF QA").unwrap();
        let cat = Catalog::default().create(&project.root, "Atelier").unwrap();
        let c = cat.selected().unwrap();
        let dir = c.path(&project.root);
        let r = route(&dir, 6);
        let slot = Slot::Mesh(Part::Head, true);
        let next = r.ingest_mesh_gltf(&dir, slot, &selected).unwrap();
        assert_eq!(next.completed, 6);
        assert!(next.get(Slot::Mesh(Part::Body, true)).is_none());
        assert_eq!(next.get(slot).unwrap().triangles, Some(34_861));
        verify_pair(&selected, &dir, slot, &next);
        let originals = &next.current_gltf(slot).unwrap().originals;
        assert_eq!(originals.len(), 17);
        let root = project.root.clone();
        drop(project);
        let project = Project::open(&root).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let new = lib.restore(&backup).unwrap();
        assert_ne!(project.info.id, new.info.id);
        let restored = c.path(&new.root);
        assert_eq!(Route::open(&restored).unwrap(), next);
        for f in originals {
            check_artifact(&restored, f).unwrap();
            assert_eq!(
                fs::read(f.path(&restored)).unwrap(),
                fs::read(selected.parent().unwrap().join(&f.original)).unwrap()
            );
        }
        let stored = next.get(slot).unwrap();
        check_artifact(&restored, stored).unwrap();
        let map = originals.iter().find(|f| f.extension == "png").unwrap();
        fs::write(map.path(&dir), vec![0; map.bytes as usize]).unwrap();
        assert!(next.check_gltf_source(&dir, slot).is_err());
        assert!(lib.backup(&project, None).is_err());
    }
}
