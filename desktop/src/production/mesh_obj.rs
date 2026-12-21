//! Manual Wavefront intake. Blender receives only a rewritten private bundle.
use super::{groups::artifact_shape, polish::polish_request, *};
use crate::{projects::open_regular_member, viewer_inspect::same_object};
use serde_json::json;
use std::collections::BTreeSet;

pub(super) const TOTAL: u64 = 192 * 1024 * 1024;
const OBJ_LIMIT: u64 = 64 * 1024 * 1024;
const MTL_LIMIT: u64 = 1024 * 1024;
pub(super) const FILES_LIMIT: usize = 32;
const MAX_TEXELS: u64 = 192_000_000;
const SCRIPT: &str = "mesh_obj.py";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ObjInput {
    pub(super) slot: String,
    pub(super) version: usize,
    pub(super) model_sha256: String,
    pub(super) originals: Vec<Artifact>,
}

pub(super) fn relative(value: &str) -> R<String> {
    let path = value.replace('\\', "/");
    if path.len() > 160
        || path
            .chars()
            .any(|c| c.is_control() || "<>:\"|?*".contains(c))
        || path.split('/').any(|p| {
            p.is_empty()
                || p.trim() != p
                || p.ends_with('.')
                || matches!(
                    p.split('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "con"
                        | "prn"
                        | "aux"
                        | "nul"
                        | "com1"
                        | "com2"
                        | "com3"
                        | "com4"
                        | "com5"
                        | "com6"
                        | "com7"
                        | "com8"
                        | "com9"
                        | "lpt1"
                        | "lpt2"
                        | "lpt3"
                        | "lpt4"
                        | "lpt5"
                        | "lpt6"
                        | "lpt7"
                        | "lpt8"
                        | "lpt9"
                )
        })
    {
        return Err("OBJ/MTL dependencies must use safe local relative paths.".into());
    }
    Ok(path)
}
pub(super) fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}
fn reference(value: &str) -> R<String> {
    let value = value.trim();
    let value = ['"', '\'']
        .iter()
        .find_map(|&q| value.strip_prefix(q).and_then(|v| v.strip_suffix(q)))
        .unwrap_or(value);
    relative(value)
}
pub(super) struct Input {
    pub(super) raw: Artifact,
    pub(super) bytes: Vec<u8>,
    stamp: Option<fs::Metadata>,
}
pub(super) struct Bundle {
    root: PathBuf,
    archive: Option<super::mesh_zip_return::AssetZipObjReader>,
    prefix: PathBuf,
    pinned: Option<BTreeMap<String, String>>,
    format: &'static str,
    originals: BTreeMap<String, Input>,
    size: u64,
    pixels: u64,
    max_pixels: u64,
    max_bytes: u64,
}
impl Bundle {
    pub(super) fn new(root: &Path, format: &'static str) -> Self {
        Self {
            root: root.into(),
            archive: None,
            prefix: PathBuf::new(),
            pinned: None,
            format,
            originals: BTreeMap::new(),
            size: 0,
            pixels: 0,
            max_pixels: MAX_TEXELS,
            max_bytes: TOTAL,
        }
    }
    pub(super) fn with_pixel_limit(mut self, max_pixels: u64) -> Self {
        self.max_pixels = max_pixels;
        self
    }
    pub(super) fn pin_local_members(mut self, prefix: &Path, budget: u64, pins: BTreeMap<String, String>) -> Self {
        self.prefix = prefix.to_owned();
        self.max_bytes = TOTAL.min(budget);
        self.pinned = Some(pins);
        self
    }
    pub(super) fn uses_every_pin(&self) -> bool {
        self.pinned.as_ref().is_some_and(|pins| pins.len() == self.originals.len())
    }
    pub(super) fn contents(&self) -> impl Iterator<Item = &Input> {
        self.originals.values()
    }
    pub(super) fn read(&mut self, path: &str, ext: &str, limit: u64) -> R<&Input> {
        if !self.originals.contains_key(path) {
            if self.originals.len() >= FILES_LIMIT {
                return Err(format!("{} package has more than 32 files.", self.format));
            }
            let pinned_sha = self.pinned.as_ref().map(|manifest| {
                manifest.get(path).cloned().ok_or_else(|| format!("{} source or dependency was not pinned in the request.", self.format))
            }).transpose()?;
            let max = limit.min(self.max_bytes - self.size);
            let (bytes, hash, stamp) = if let Some(archive) = &self.archive {
                let bytes = archive.read(path, max)?;
                let hash = digest(&bytes);
                (bytes, hash, None)
            } else {
                let member = self.prefix.join(path);
                let file = open_regular_member(&self.root, &member).map_err(|_| {
                    format!(
                        "Required {} package file is missing or unsafe: {path}",
                        self.format
                    )
                })?;
                let stamp = file.metadata().map_err(err)?;
                let size = stamp.len();
                if size == 0 || size > max {
                    return Err(format!(
                        "{} package exceeds its input limits or contains an empty file.",
                        self.format
                    ));
                }
                let mut bytes = Vec::new();
                let (len, hash) = crate::projects::stream(file, &mut bytes, size)?;
                if len != size
                    || !same_object(
                        &stamp,
                        &open_regular_member(&self.root, &member)?
                            .metadata()
                            .map_err(err)?,
                    )
                {
                    return Err(format!("{} package changed while copying.", self.format));
                }
                (bytes, hash, Some(stamp))
            };
            if pinned_sha.as_ref().is_some_and(|expected| expected != &hash) {
                return Err(format!("Pinned {} source or dependency SHA-256 does not match.", self.format));
            }
            let size = bytes.len() as u64;
            if matches!(ext, "png" | "jpg") {
                let reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
                    .with_guessed_format()
                    .map_err(err)?;
                let expected = if ext == "png" {
                    image::ImageFormat::Png
                } else {
                    image::ImageFormat::Jpeg
                };
                if reader.format() != Some(expected) {
                    return Err(format!(
                        "{} maps must be genuine PNG or JPEG files.",
                        self.format
                    ));
                }
                let (w, h) = reader.into_dimensions().map_err(err)?;
                self.pixels += u64::from(w) * u64::from(h);
                if w == 0 || h == 0 || w > 8192 || h > 8192 || self.pixels > self.max_pixels {
                    return Err(format!(
                        "{} textures exceed the supported image dimensions or package pixel limit.",
                        self.format
                    ));
                }
            }
            self.size += size;
            self.originals.insert(
                path.into(),
                Input {
                    raw: Artifact {
                        sha256: hash,
                        original: path.into(),
                        extension: ext.into(),
                        bytes: size,
                        triangles: None,
                    },
                    bytes,
                    stamp,
                },
            );
        }
        let item = &self.originals[path];
        if item.raw.extension != ext || item.raw.bytes > limit {
            return Err("A package file has incompatible declared uses.".into());
        }
        Ok(item)
    }
    pub(super) fn check(&self) -> R<()> {
        for (path, f) in &self.originals {
            let Some(stamp) = &f.stamp else {
                // In-memory checked archive members cannot be changed here. The
                // Assets batch checks the archive file before publishing.
                continue;
            };
            let current = open_regular_member(&self.root, &self.prefix.join(path))?;
            if !same_object(stamp, &current.metadata().map_err(err)?) {
                return Err(format!(
                    "{} package changed during conversion; select it again.",
                    self.format
                ));
            }
        }
        Ok(())
    }
}
fn record(line: &str) -> R<(&str, &str)> {
    if line.len() > 16_384 || line.chars().any(|c| c.is_control() && c != '\t') {
        return Err("OBJ/MTL contains an invalid or overly long line.".into());
    }
    let body = line.split('#').next().unwrap_or("").trim();
    if body.ends_with('\\') {
        return Err("OBJ/MTL continuation lines are unsupported.".into());
    }
    Ok(body
        .split_once(char::is_whitespace)
        .map_or((body, ""), |(key, args)| (key, args.trim())))
}
fn write_record(out: &mut impl Write, key: &str, args: &str) -> R<()> {
    writeln!(out, "{key} {args}").map_err(err)
}
fn material_package(
    work: &Path,
    bundle: &mut Bundle,
    libraries: &BTreeSet<String>,
) -> R<(BTreeSet<String>, BTreeMap<String, String>)> {
    let mut rewritten = io::BufWriter::new(File::create(work.join("source.mtl")).map_err(err)?);
    let mut names = BTreeSet::new();
    let mut maps = BTreeMap::new();
    for lib in libraries {
        let f = bundle.read(lib, "mtl", MTL_LIMIT)?;
        let material = std::str::from_utf8(&f.bytes).map_err(err)?.to_owned();
        let mut current = None;
        for line in material.trim_start_matches('\u{feff}').lines() {
            let (key, args) = record(line)?;
            if key.is_empty() {
                continue;
            }
            if key == "newmtl" {
                if args.is_empty()
                    || args.len() > 63
                    || !names.insert(args.to_owned())
                    || names.len() > 256
                {
                    return Err("OBJ material names must be distinct and at most 63 bytes.".into());
                }
                current = Some(args);
                write_record(&mut rewritten, key, args)?;
                continue;
            }
            let name = current.ok_or("MTL properties must follow a named material.")?;
            match key {
                "map_Kd" => {
                    // Converters interpret MTL map options differently. Do not silently drop them.
                    if args.starts_with('-') {
                        return Err(
                            "OBJ map options are unsupported; use a plain relative map path."
                                .into(),
                        );
                    }
                    let map = reference(args)?;
                    let (folder, _) = lib.rsplit_once('/').unwrap_or(("", lib));
                    let map = if folder.is_empty() {
                        map
                    } else {
                        relative(&format!("{folder}/{map}"))?
                    };
                    let ext = match extension(&map).as_str() {
                        "png" => "png",
                        "jpg" | "jpeg" => "jpg",
                        _ => {
                            return Err(
                                "OBJ base color maps must be local PNG or JPEG files.".into()
                            );
                        }
                    };
                    let input = bundle.read(&map, ext, MAX_IMAGE)?;
                    if maps
                        .insert(name.to_owned(), input.raw.sha256.clone())
                        .is_some()
                    {
                        return Err("OBJ material has ambiguous duplicate base color maps.".into());
                    }
                    let alias = format!("map-{}.{}", input.raw.sha256, ext);
                    let dest = work.join(&alias);
                    if !dest.exists() {
                        fs::write(dest, &input.bytes).map_err(err)?;
                    }
                    write_record(&mut rewritten, key, &alias)?;
                }
                "Ka" | "Kd" | "Ks" | "Ke" | "Ns" | "Ni" | "d" | "Tr" | "illum" | "Pr" | "Pm" => {
                    let values = args.split_whitespace().collect::<Vec<_>>();
                    let count = if matches!(key, "Ka" | "Kd" | "Ks" | "Ke") {
                        3
                    } else {
                        1
                    };
                    if values.len() != count
                        || !values
                            .iter()
                            .all(|v| v.parse::<f32>().is_ok_and(|f| f.is_finite()))
                    {
                        return Err(format!("Unsupported MTL material setting: {key}"));
                    }
                    write_record(&mut rewritten, key, args)?;
                }
                _ => return Err(format!("Unsupported MTL material statement: {key}")),
            }
        }
    }
    rewritten.flush().map_err(err)?;
    Ok((names, maps))
}
fn stage(work: &Path, bundle: &mut Bundle, name: &str) -> R<(usize, BTreeMap<String, String>)> {
    let f = bundle.read(name, "obj", OBJ_LIMIT)?;
    let source = std::str::from_utf8(&f.bytes).map_err(err)?;
    let mut output = io::BufWriter::new(File::create(work.join("source.obj")).map_err(err)?);
    // Always use one fixed internal library name, with explicitly parsed materials only.
    write_record(&mut output, "mtllib", "source.mtl")?;
    let mut libs = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut counts = [0_i64; 3];
    let mut triangles = 0;
    for line in source.trim_start_matches('\u{feff}').lines() {
        let (key, args) = record(line)?;
        match key {
            "" => continue,
            "mtllib" => {
                let path = reference(args)?;
                if extension(&path) != "mtl" || libs.len() >= FILES_LIMIT {
                    return Err("OBJ must reference local MTL files.".into());
                }
                libs.insert(path);
                continue;
            }
            "v" | "vt" | "vn" => {
                let num = args.split_whitespace().count();
                if (if key == "v" {
                    !matches!(num, 3 | 6)
                } else if key == "vt" {
                    num != 2
                } else {
                    num != 3
                }) || !args
                    .split_whitespace()
                    .all(|t| t.parse::<f32>().is_ok_and(|v| v.is_finite()))
                {
                    return Err("Invalid OBJ position, UV or normal.".into());
                }
                let i = if key == "v" {
                    0
                } else if key == "vt" {
                    1
                } else {
                    2
                };
                counts[i] += 1;
                if counts[i] > 3_000_000 {
                    return Err("OBJ has too many position, UV or normal entries.".into());
                }
            }
            "f" => {
                let corners = args.split_whitespace().count();
                if !(3..=128).contains(&corners) {
                    return Err("OBJ face exceeds the supported polygon size.".into());
                }
                let mut references = BTreeSet::new();
                for corner in args.split_whitespace() {
                    let mut position = 0;
                    for (i, index) in corner.split('/').enumerate() {
                        if i >= 3 {
                            return Err("Malformed OBJ face indices.".into());
                        }
                        if i != 0 && index.is_empty() {
                            continue;
                        }
                        let n = index
                            .parse::<i64>()
                            .map_err(|_| "Malformed OBJ face index.")?;
                        if n == 0 || n > counts[i] || n < -counts[i] {
                            return Err(
                                "An OBJ face references an unavailable position, UV or normal."
                                    .into(),
                            );
                        }
                        if i == 0 {
                            position = if n > 0 { n } else { 1 + counts[0] + n };
                        }
                    }
                    if !references.insert(position) {
                        return Err("OBJ face repeats a vertex.".into());
                    }
                }
                triangles += corners - 2;
                if triangles > 750_000 {
                    return Err("OBJ has more than 750,000 triangles.".into());
                }
            }
            "usemtl" => {
                if args.is_empty() || args.len() > 63 {
                    return Err("Invalid OBJ material name.".into());
                }
                used.insert(args.to_owned());
            }
            "o" | "g" | "s" => (),
            _ => return Err(format!("Unsupported OBJ statement: {key}")),
        }
        write_record(&mut output, key, args)?;
    }
    if triangles == 0 {
        return Err("OBJ contains no mesh faces.".into());
    }
    output.flush().map_err(err)?;
    let (materials, maps) = material_package(work, bundle, &libs)?;
    if !used.is_subset(&materials) {
        return Err("OBJ references a material not found in its MTL files.".into());
    }
    Ok((
        triangles,
        maps.into_iter().filter(|(k, _)| used.contains(k)).collect(),
    ))
}

pub(crate) struct ObjSourceCheck {
    root: PathBuf,
    files: Vec<(PathBuf, fs::Metadata)>,
}
impl ObjSourceCheck {
    pub fn check(&self) -> R<()> {
        for (path, stamp) in &self.files {
            let current = open_regular_member(&self.root, path)?;
            if !same_object(stamp, &current.metadata().map_err(err)?) {
                return Err("OBJ package changed during conversion; select it again.".into());
            }
        }
        Ok(())
    }
}
pub(crate) struct ObjSourceSnapshot {
    _scratch: tempfile::TempDir,
    work: PathBuf,
    name: String,
    bundle: Bundle,
    triangles: usize,
    expected: BTreeMap<String, String>,
}
impl ObjSourceSnapshot {
    pub fn from_path(path: &Path, budget: u64) -> R<Self> {
        if !path.is_absolute() {
            return Err("Select an absolute path to a local OBJ.".into());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Unsupported OBJ filename.")?;
        if relative(name)?.as_str() != name || extension(name) != "obj" {
            return Err("Select a local OBJ.".into());
        }
        let root = crate::projects::directory(path.parent().ok_or("Missing OBJ parent folder.")?)?;
        let mut bundle = Bundle::new(&root, "OBJ");
        bundle.max_bytes = TOTAL.min(budget);
        Self::from_bundle(bundle, name)
    }
    pub(crate) fn check_inbox_manifest(member: &Path, manifest: &BTreeMap<String, String>) -> R<()> {
        let name = member.file_name().and_then(|n| n.to_str()).ok_or("Invalid inbox OBJ name.")?;
        if manifest.is_empty() || manifest.len() > FILES_LIMIT || !manifest.contains_key(name)
            || manifest.keys().map(|p| p.to_lowercase()).collect::<BTreeSet<_>>().len() != manifest.len()
            || manifest.iter().any(|(path, sha)| {
                relative(path).as_deref() != Ok(path.as_str()) || !valid_digest(sha)
                    || if path == name { extension(path) != "obj" }
                        else { !matches!(extension(path).as_str(), "mtl" | "png" | "jpeg" | "jpg") }
            }) {
            return Err("Supply the exact safe OBJ and sidecar paths with their SHA-256 values.".into());
        }
        Ok(())
    }
    pub(crate) fn from_inbox(
        root: &Path, member: &Path, budget: u64, manifest: BTreeMap<String, String>,
    ) -> R<Self> {
        Self::check_inbox_manifest(member, &manifest)?;
        let name = member.file_name().and_then(|n| n.to_str()).ok_or("Invalid inbox OBJ name.")?;
        let mut bundle = Bundle::new(root, "OBJ");
        bundle.prefix = member.parent().ok_or("Missing OBJ inbox directory.")?.to_owned();
        bundle.max_bytes = TOTAL.min(budget);
        bundle.pinned = Some(manifest);
        Self::from_bundle(bundle, name)
    }
    pub(super) fn from_asset_zip(
        archive: super::mesh_zip_return::AssetZipObjReader,
        name: &str,
        budget: u64,
    ) -> R<Self> {
        let mut bundle = Bundle::new(Path::new(""), "OBJ");
        bundle.archive = Some(archive);
        bundle.max_bytes = TOTAL.min(budget);
        Self::from_bundle(bundle, name)
    }
    fn from_bundle(mut bundle: Bundle, name: &str) -> R<Self> {
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-mesh-obj-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        let (triangles, expected) = stage(&work, &mut bundle, name)?;
        if bundle.pinned.as_ref().is_some_and(|keys| keys.len() != bundle.originals.len()) {
            return Err("The OBJ sidecar list contains files not used by this exact import.".into());
        }
        Ok(Self {
            _scratch: temp,
            work,
            name: name.into(),
            bundle,
            triangles,
            expected,
        })
    }
    pub fn encoded_size(&self) -> u64 {
        self.bundle.size
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn originals(&self) -> impl Iterator<Item = (&Artifact, &[u8])> {
        self.bundle.contents().map(|i| (&i.raw, i.bytes.as_slice()))
    }
    pub(crate) fn check_input_members(&self) -> R<()> {
        for (name, input) in &self.bundle.originals {
            if let Some(stamp)=&input.stamp {
                let f=open_regular_member(&self.bundle.root,&self.bundle.prefix.join(name))?;
                if !same_object(stamp,&f.metadata().map_err(err)?) {
                    return Err("OBJ package changed during conversion; select it again.".into());
                }
            }
        }
        Ok(())
    }
    pub fn into_source_check(self) -> ObjSourceCheck {
        let prefix = self.bundle.prefix;
        ObjSourceCheck {
            root: self.bundle.root,
            files: self
                .bundle
                .originals
                .into_iter()
                .filter_map(|(path, i)| i.stamp.map(|stamp| (prefix.join(path), stamp)))
                .collect(),
        }
    }
    fn convert(&self) -> R<(glb::Scene, String)> {
        let work = &self.work;
        super::groups::blender_version(work)?;
        fs::write(work.join(SCRIPT), include_str!("mesh_obj.py")).map_err(err)?;
        fs::write(work.join("mesh_fbx.py"), include_str!("mesh_fbx.py")).map_err(err)?;
        fs::write(work.join("fbx.py"), include_str!("../workbench/fbx.py")).map_err(err)?;
        let input = work.join("source.obj");
        let sanitized = marked(&input)?;
        let sanitized_len = sanitized.metadata().map_err(err)?.len();
        if sanitized_len > OBJ_LIMIT + 128 {
            return Err("Checked OBJ snapshot exceeds its size limit.".into());
        }
        let (_, input_hash) = crate::projects::stream(sanitized, io::sink(), sanitized_len)?;
        let output = work.join("model.glb");
        let proof = polish_request(
            work,
            SCRIPT,
            "import-mesh-obj",
            &json!({"input":input,"inputHash":input_hash,"output":output,"baseMaps":self.expected,"triangles":self.triangles}),
        )?;
        let proof_hash = super::groups::text(&proof, "outputHash")?;
        if proof["reopened"] != true
            || !valid_digest(proof_hash)
            || proof["baseMaps"] != json!(self.expected)
        {
            return Err("Blender did not verify the reconstructed OBJ materials.".into());
        }
        let generated = marked(&output)?;
        let size = generated.metadata().map_err(err)?.len();
        let mut scene = glb::load_sized_verified_stream(output, generated, size, proof_hash)?;
        if proof["triangles"] != scene.triangles {
            return Err("Derived GLB does not match verified OBJ triangle counts.".into());
        }
        scene.name = self.name.clone();
        Ok((scene, proof_hash.into()))
    }
    pub fn scene(&self) -> R<glb::Scene> {
        let (scene, _) = self.convert()?;
        self.bundle.check()?;
        Ok(scene)
    }
}
pub(crate) fn valid_obj_originals(originals: &[Artifact]) -> bool {
    originals.len() <= FILES_LIMIT
        && originals.iter().filter(|a| a.extension == "obj").count() == 1
        && originals
            .iter()
            .map(|a| a.bytes)
            .try_fold(0u64, u64::checked_add)
            .is_some_and(|n| n <= TOTAL)
        && originals
            .iter()
            .map(|a| &a.original)
            .collect::<BTreeSet<_>>()
            .len()
            == originals.len()
        && originals.iter().all(|a| {
            let ext = extension(&a.original);
            let (ty, cap) = match ext.as_str() {
                "obj" => ("obj", OBJ_LIMIT),
                "mtl" => ("mtl", MTL_LIMIT),
                "png" => ("png", MAX_IMAGE),
                "jpg" | "jpeg" => ("jpg", MAX_IMAGE),
                _ => return false,
            };
            artifact_shape(a, ty)
                && a.bytes <= cap
                && relative(&a.original).as_deref() == Ok(a.original.as_str())
                && (ty != "obj" || !a.original.contains('/'))
        })
}

impl Route {
    pub(super) fn obj_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.obj_inputs.iter().flat_map(|r| &r.originals)
    }
    pub(super) fn validate_obj_inputs(&self) -> R<()> {
        let mut keys = BTreeSet::new();
        if self.obj_inputs.len() > 32 {
            return Err("Invalid OBJ input history.".into());
        }
        for r in &self.obj_inputs {
            let version = self.items.get(&r.slot).and_then(|v| v.get(r.version));
            let original = r
                .originals
                .iter()
                .find(|f| f.extension == "obj")
                .ok_or("Missing source OBJ.")?;
            if !matches!(slot_for(&r.slot), Some(Slot::Mesh(..)))
                || !keys.insert((&r.slot, r.version))
                || version
                    .is_none_or(|a| a.sha256 != r.model_sha256 || a.original != original.original)
                || !valid_obj_originals(&r.originals)
            {
                return Err(
                    "OBJ originals are not bound to their exact mesh version and local paths."
                        .into(),
                );
            }
        }
        Ok(())
    }
    fn current_obj(&self, slot: Slot) -> Option<&ObjInput> {
        let key = slot.key();
        self.get(slot)?;
        let version = self.items.get(&key)?.len().checked_sub(1)?;
        self.obj_inputs
            .iter()
            .find(|r| r.slot == key && r.version == version)
    }
    pub(super) fn check_obj_source(&self, dir: &Path, slot: Slot) -> R<()> {
        if let Some(record) = self.current_obj(slot) {
            for file in &record.originals {
                check_artifact(dir, file)?;
            }
        }
        Ok(())
    }
    pub fn ingest_mesh_obj(&self, dir: &Path, slot: Slot, path: &Path) -> R<Self> {
        if !matches!(slot, Slot::Mesh(..)) || !path.is_absolute() {
            return Err("Select an OBJ for a head or body mesh slot.".into());
        }
        self.check_stage(slot)?;
        let snapshot = ObjSourceSnapshot::from_path(path, TOTAL)?;
        let originals = snapshot
            .originals()
            .map(|(a, _)| a.clone())
            .collect::<Vec<_>>();
        self.revision
            .checked_add(1)
            .ok_or("Production revision is exhausted.")?;
        if self
            .current_obj(slot)
            .is_some_and(|r| r.originals == originals)
        {
            let _guard = self.guard(dir)?;
            snapshot.bundle.check()?;
            self.check_obj_source(dir, slot)?;
            check_artifact(dir, self.get(slot).ok_or("Missing saved mesh version.")?)?;
            return Ok(self.clone());
        }
        if self.items.get(&slot.key()).is_some_and(|v| v.len() >= 8) {
            return Err("This slot has reached its immutable revision limit.".into());
        }
        let scene = snapshot.scene()?;
        let _guard = self.guard(dir)?;
        self.publish_prepared_obj(dir, slot, &snapshot, scene)
    }

    // Caller holds the route lock (and any enclosing MCP scope locks).
    pub(super) fn publish_prepared_obj(
        &self, dir: &Path, slot: Slot, snapshot: &ObjSourceSnapshot, scene: glb::Scene,
    ) -> R<Self> {
        self.check_stage(slot)?;
        if self.items.get(&slot.key()).is_some_and(|v| v.len() >= 8) {
            return Err("This slot has reached its immutable revision limit.".into());
        }
        self.revision.checked_add(1).ok_or("Production revision is exhausted.")?;
        snapshot.bundle.check()?;
        let originals = snapshot.originals().map(|(a, _)| a.clone()).collect();
        let model = Artifact {
            original: snapshot.name().into(),
            sha256: digest(&scene.bytes),
            extension: "glb".into(),
            bytes: scene.bytes.len() as u64,
            triangles: Some(scene.triangles),
        };
        let mut next = self.clone();
        let versions = next.items.entry(slot.key()).or_default();
        next.obj_inputs.push(ObjInput {
            slot: slot.key(),
            version: versions.len(),
            model_sha256: model.sha256.clone(),
            originals,
        });
        versions.push(model.clone());
        next.validate()?;
        for (entry, bytes) in snapshot.originals() {
            store_bytes(dir, entry, bytes)?;
        }
        store_bytes(dir, &model, &scene.bytes)?;
        next.save(dir)?;
        Ok(next)
    }
}

impl Route {
    pub(super) fn publish_obj_glb_mesh_pair(
        &self, dir: &Path, obj_slot: Slot, obj: &ObjSourceSnapshot, scene: glb::Scene,
        glb_slot: Slot, glb: &Artifact, glb_bytes: &[u8],
    ) -> R<Self> {
        let Slot::Mesh(part, segmented) = obj_slot else { return Err("Use a mesh slot.".into()); };
        let other = if part == Part::Head { Part::Body } else { Part::Head };
        if glb_slot != Slot::Mesh(other, segmented) { return Err("Use the other mesh slot in the same stage.".into()); }
        super::mesh_pair_return::check_empty_for(self, segmented)?;
        if (scene.bytes.len() as u64).checked_add(glb.bytes).is_none_or(|total| total > MAX_MODEL) {
            return Err("The prepared GLB pair exceeds the 384 MiB storage budget.".into());
        }
        obj.check_input_members()?;
        let mut next = self.clone();
        let model = Artifact {
            original: obj.name().into(), sha256: digest(&scene.bytes), extension: "glb".into(),
            bytes: scene.bytes.len() as u64, triangles: Some(scene.triangles),
        };
        let obj_versions = next.items.entry(obj_slot.key()).or_default();
        next.obj_inputs.push(ObjInput {
            slot: obj_slot.key(), version: obj_versions.len(), model_sha256: model.sha256.clone(),
            originals: obj.originals().map(|(a, _)| a.clone()).collect(),
        });
        obj_versions.push(model.clone());
        next.items.entry(glb_slot.key()).or_default().push(glb.clone());
        next.validate()?;
        for (entry, bytes) in obj.originals() { store_bytes(dir, entry, bytes)?; }
        store_bytes(dir, &model, &scene.bytes)?;
        store_bytes(dir, glb, glb_bytes)?;
        next.save(dir)?;
        Ok(next)
    }
}

impl Route {
    pub(super) fn publish_obj_mesh_pair(
        &self, dir:&Path, segmented:bool,
        head:(&ObjSourceSnapshot,glb::Scene), body:(&ObjSourceSnapshot,glb::Scene),
    ) -> R<Self> {
        super::mesh_pair_return::check_empty_for(self,segmented)?;
        if (head.1.bytes.len() as u64).checked_add(body.1.bytes.len() as u64)
            .is_none_or(|total|total>MAX_MODEL) {
            return Err("The prepared GLB pair exceeds the 384 MiB storage budget.".into());
        }
        let mut next=self.clone();
        let mut writes=Vec::new();
        for (part,(source,scene)) in [(Part::Head,head),(Part::Body,body)] {
            source.check_input_members()?;
            let slot=Slot::Mesh(part,segmented);
            let model=Artifact {
                original:source.name().into(),sha256:digest(&scene.bytes),extension:"glb".into(),
                bytes:scene.bytes.len() as u64,triangles:Some(scene.triangles),
            };
            let versions=next.items.entry(slot.key()).or_default();
            next.obj_inputs.push(ObjInput {
                slot:slot.key(),version:versions.len(),model_sha256:model.sha256.clone(),
                originals:source.originals().map(|(a,_)|a.clone()).collect(),
            });
            versions.push(model.clone());
            writes.push((source,model,scene));
        }
        next.validate()?;
        for (source,model,scene) in writes {
            for (entry,bytes) in source.originals(){store_bytes(dir,entry,bytes)?;}
            store_bytes(dir,&model,&scene.bytes)?;
        }
        next.save(dir)?;
        Ok(next)
    }
}

impl Route {
    pub(super) fn publish_obj_fbx_mesh_pair(
        &self,dir:&Path,obj_part:Part,segmented:bool,obj:&ObjSourceSnapshot,
        scene:glb::Scene,fbx:&super::mesh_fbx::PreparedMeshFbx,
    )->R<Self> {
        super::mesh_pair_return::check_empty_for(self,segmented)?;
        if (scene.bytes.len() as u64).checked_add(fbx.derived_len()).is_none_or(|n|n>MAX_MODEL) {
            return Err("The prepared GLB pair exceeds the 384 MiB storage budget.".into());
        }
        obj.check_input_members()?;
        let obj_slot=Slot::Mesh(obj_part,segmented);
        let fbx_slot=Slot::Mesh(if obj_part==Part::Head {Part::Body} else {Part::Head},segmented);
        let mut next=self.clone();
        let model=Artifact {original:obj.name().into(),sha256:digest(&scene.bytes),extension:"glb".into(),
            bytes:scene.bytes.len() as u64,triangles:Some(scene.triangles)};
        let versions=next.items.entry(obj_slot.key()).or_default();
        next.obj_inputs.push(ObjInput {slot:obj_slot.key(),version:versions.len(),model_sha256:model.sha256.clone(),
            originals:obj.originals().map(|(a,_)|a.clone()).collect()});
        versions.push(model.clone());
        fbx.index_for_empty_pair(&mut next,fbx_slot);
        next.validate()?;
        for (entry,bytes) in obj.originals(){store_bytes(dir,entry,bytes)?;}
        store_bytes(dir,&model,&scene.bytes)?;
        fbx.write_pair_members(dir)?;
        next.save(dir)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FACE: &str = "o triangle\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Plaster\nf 1/1/1 2/2/1 3/3/1\n";
    fn tiny(root: &Path) {
        fs::create_dir(root.join("Materials one")).unwrap();
        fs::create_dir(root.join("Materials one/maps")).unwrap();
        image::save_buffer(
            root.join("Materials one/maps/Map one.png"),
            &[2, 4, 8],
            1,
            1,
            image::ColorType::Rgb8,
        )
        .unwrap();
        fs::write(
            root.join("Sample one.obj"),
            format!("mtllib \"Materials one/Local.mat.mtl\"\n{FACE}"),
        )
        .unwrap();
        fs::write(
            root.join("Materials one/Local.mat.mtl"),
            "newmtl Plaster\nKd 1 1 1\nmap_Kd \"maps\\Map one.png\"\n",
        )
        .unwrap();
    }
    fn snapshot(root: &Path) -> Bundle {
        Bundle::new(root, "OBJ")
    }

    #[test]
    fn pinned_inbox_obj_checks_exact_sidecar_bytes_before_conversion() {
        let d = tempfile::tempdir().unwrap();
        let member = Path::new("production-model-inbox/Sample one.obj");
        let inbox = d.path().join(member.parent().unwrap());
        fs::create_dir(&inbox).unwrap();
        tiny(&inbox);
        let paths = ["Sample one.obj","Materials one/Local.mat.mtl","Materials one/maps/Map one.png"];
        let exact = paths.iter().map(|p| (p.to_string(), digest(&fs::read(inbox.join(p)).unwrap())))
            .collect::<BTreeMap<_,_>>();
        let snap = ObjSourceSnapshot::from_inbox(d.path(),member,TOTAL,exact.clone()).unwrap();
        assert_eq!(snap.originals().count(),3);
        let mut missing = exact.clone();
        missing.remove(paths[2]);
        assert!(ObjSourceSnapshot::from_inbox(d.path(),member,TOTAL,missing).err().unwrap().contains("not pinned"));
        let mut extra = exact.clone();
        extra.insert("neighbor.mtl".into(),"a".repeat(64));
        assert!(ObjSourceSnapshot::from_inbox(d.path(),member,TOTAL,extra).err().unwrap().contains("not used"));
        let mut wrong = exact.clone();
        wrong.insert(paths[2].into(),"a".repeat(64));
        assert!(ObjSourceSnapshot::from_inbox(d.path(),member,TOTAL,wrong).err().unwrap().contains("SHA-256"));
        fs::remove_file(inbox.join(paths[2])).unwrap();
        assert!(snap.into_source_check().check().is_err());
    }

    #[test]
    fn obj_stage_keeps_graph_but_never_passes_selected_filenames_to_blender() {
        let d = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        tiny(d.path());
        let mut b = snapshot(d.path());
        let (triangles, maps) = stage(private.path(), &mut b, "Sample one.obj").unwrap();
        assert_eq!(triangles, 1);
        assert_eq!(b.originals.len(), 3);
        assert!(b.originals.contains_key("Materials one/maps/Map one.png"));
        let digest = &maps["Plaster"];
        assert!(private.path().join(format!("map-{digest}.png")).is_file());
        assert_eq!(
            fs::read_to_string(private.path().join("source.obj")).unwrap(),
            format!("mtllib source.mtl\n{FACE}")
        );
        assert_eq!(
            fs::read_to_string(private.path().join("source.mtl")).unwrap(),
            format!("newmtl Plaster\nKd 1 1 1\nmap_Kd map-{digest}.png\n")
        );
        assert!(b.check().is_ok());
        fs::write(
            d.path().join("Materials one/Local.mat.mtl"),
            "newmtl changed",
        )
        .unwrap();
        assert!(b.check().is_err());
    }
    #[test]
    fn obj_stage_refuses_unsafe_missing_ambiguous_and_unsupported_references() {
        let d = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        tiny(d.path());
        for path in [
            "../secret.png",
            "/tmp/secret.png",
            "C:/secret.png",
            "//server/share.png",
            "https://sample.test/a.png",
            "missing.png",
            "maps//Map one.png",
            "-o 1 1 1 maps/Map one.png",
            "maps/Map one.png\nmap_Kd maps/Map one.png",
        ] {
            fs::write(
                d.path().join("Materials one/Local.mat.mtl"),
                format!("newmtl Plaster\nmap_Kd {path}\n"),
            )
            .unwrap();
            assert!(
                stage(private.path(), &mut snapshot(d.path()), "Sample one.obj").is_err(),
                "{path}"
            );
        }
        fs::write(
            d.path().join("Sample one.obj"),
            format!("call /tmp/other.obj\n{FACE}"),
        )
        .unwrap();
        assert!(stage(private.path(), &mut snapshot(d.path()), "Sample one.obj").is_err());
    }
    #[test]
    #[cfg(unix)]
    fn obj_stage_rejects_linked_dependencies_even_inside_the_chosen_folder() {
        let d = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        tiny(d.path());
        let img = d.path().join("Materials one/maps/Map one.png");
        let other = d.path().join("other.png");
        fs::rename(&img, &other).unwrap();
        std::os::unix::fs::symlink(&other, &img).unwrap();
        assert!(stage(private.path(), &mut snapshot(d.path()), "Sample one.obj").is_err());
        fs::remove_file(&img).unwrap();
        fs::hard_link(&other, &img).unwrap();
        assert!(stage(private.path(), &mut snapshot(d.path()), "Sample one.obj").is_err());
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
    #[test]
    #[ignore = "Requires a project with an imported Stage 16 OBJ package"]
    fn real_mesh_obj_project_backup_restore() {
        let project_path = PathBuf::from(std::env::var_os("AETHERFLOW_QA_OBJ_PROJECT").unwrap());
        let project = crate::projects::Project::open(&project_path).unwrap();
        let card = Path::new("characters/character-AABBCC");
        let before = Route::open(&project_path.join(card)).unwrap();
        let slot = Slot::Mesh(Part::Body, true);
        let source = before.current_obj(slot).unwrap();
        let sandbox = tempfile::tempdir().unwrap();
        let library = crate::projects::Library::at(sandbox.path().join("app"));
        let backup = project.backup(sandbox.path()).unwrap();
        let restored = library.restore(&backup).unwrap();
        let after = Route::open(&restored.root.join(card)).unwrap();
        assert_eq!(before, after);
        assert_ne!(project.info.id, restored.info.id);
        for file in &source.originals {
            check_artifact(&restored.root.join(card), file).unwrap();
        }
        check_artifact(&restored.root.join(card), after.get(slot).unwrap()).unwrap();
    }
    #[test]
    #[ignore = "Requires Blender 5.3 and an actual Stage 16 OBJ package"]
    fn real_mesh_obj_keeps_maps_paths_and_approval() {
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MESH_OBJ").unwrap());
        for (phase, part) in [(4, Part::Head), (6, Part::Body)] {
            let d = tempfile::tempdir().unwrap();
            let slot = Slot::Mesh(part, phase == 6);
            let opposite = Slot::Mesh(if phase == 4 { Part::Body } else { Part::Head }, phase == 6);
            let r = route(d.path(), phase);
            let copy = tempfile::tempdir().unwrap();
            tiny(copy.path());
            let path = if phase == 4 {
                fixture.clone()
            } else {
                copy.path().join("Sample one.obj")
            };
            let next = r.ingest_mesh_obj(d.path(), slot, &path).unwrap();
            assert_eq!(next.revision, r.revision + 1);
            assert_eq!(next.completed, r.completed);
            assert_eq!(next.get(opposite), r.get(opposite));
            let (triangles, original_count) = if phase == 4 { (75764, 9) } else { (1, 3) };
            assert_eq!(next.get(slot).unwrap().triangles, Some(triangles));
            assert_eq!(Route::open(d.path()).unwrap(), next);
            let pkg = next.current_obj(slot).unwrap();
            assert_eq!(pkg.originals.len(), original_count);
            let backup = Route::backup_paths(d.path()).unwrap();
            for a in &pkg.originals {
                assert!(backup.contains(&a.path(d.path())));
                assert_eq!(
                    fs::read(a.path(d.path())).unwrap(),
                    fs::read(path.parent().unwrap().join(&a.original)).unwrap()
                );
            }
            assert_eq!(next, next.ingest_mesh_obj(d.path(), slot, &path).unwrap());
            assert!(r.ingest_mesh_obj(d.path(), slot, &path).is_err());
            fs::remove_file(copy.path().join("Materials one/maps/Map one.png")).unwrap();
            assert!(
                next.ingest_mesh_obj(d.path(), slot, &copy.path().join("Sample one.obj"))
                    .is_err()
            );
            assert_eq!(Route::open(d.path()).unwrap(), next);
            let stored_map = pkg.originals.iter().find(|f| f.extension == "png").unwrap();
            fs::write(
                stored_map.path(d.path()),
                vec![0; stored_map.bytes as usize],
            )
            .unwrap();
            assert!(next.check_obj_source(d.path(), slot).is_err());
        }
    }
}
