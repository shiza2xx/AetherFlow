//! Read-only Workbench previews use a disposable, content-checked source copy.
use crate::{
    characters::valid_digest,
    glb::{self, Scene},
    projects::{ordinary, stream},
};
use serde::Deserialize;

mod map_preview;
pub use map_preview::{
    CropBounds, MapCrop, MapPreview, MapRequest, crop_map, preview_map, verify_map_source,
};
pub(crate) use map_preview::{ManagedMap, managed_maps, managed_maps_for_glb, with_original_packed_pixels};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_SOURCE: u64 = 512 * 1024 * 1024;
const MAX_REPORT: u64 = 1024 * 1024;
const MAX_ROWS: usize = 512;
type R<T> = Result<T, String>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    schema: u8,
    pub source_format: String,
    pub source_sha256: String,
    #[serde(skip)]
    pub geometry_sha256: String,
    pub preview_sha256: String,
    pub triangles: usize,
    pub object_count: usize,
    pub visible_meshes: usize,
    pub material_count: usize,
    pub bone_count: usize,
    pub action_count: usize,
    pub objects: Vec<ObjectRow>,
    pub materials: Vec<MaterialRow>,
    pub bones: Vec<BoneRow>,
    pub actions: Vec<ActionRow>,
    fbx_playback: Option<FbxPlayback>,
    #[serde(default)]
    pub(crate) fbx_choices: Vec<FbxChoice>,
    #[serde(skip)]
    fbx_source: Option<FbxSourceSeal>,
    #[serde(skip)]
    fbx_media: MediaBindings,
    pub preflight: Preflight,
    pub blender_version: String,
    pub obj: Option<ObjFacts>,
    scripts_disabled: bool,
    rest_pose: bool,
    pub sampled: Option<SampledFrame>,
    pub neutral_preview: bool,
    source_saved: bool,
}
#[derive(Debug, Deserialize)]
pub struct ObjFacts {
    pub library_records_ignored: usize,
    pub source_vertices: usize,
    pub source_uvs: usize,
    pub source_normals: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preflight {
    pub source_version: usize,
    blocks: usize,
    pub packed_file_images: usize,
    pub driver_lists_disabled: usize,
    expanded_bytes: u64,
}
#[derive(Debug, Deserialize)]
pub struct ObjectRow {
    pub name: String,
    pub kind: String,
    pub triangles: usize,
}
#[derive(Debug, Deserialize)]
pub struct MaterialRow {
    pub name: String,
    pub images: Vec<String>,
    #[serde(default)]
    pub bindings: Vec<MapBinding>,
    #[serde(default, rename = "bindingNote")]
    pub binding_note: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MapRole {
    BaseColor,
    Normal,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MapStatus {
    None,
    Unsupported,
    Ambiguous,
    Mismatch,
    Verified,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapUv {
    pub mesh: String,
    pub sampling: Option<String>,
    pub tangent: Option<String>,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MapBinding {
    pub channel: MapRole,
    pub status: MapStatus,
    pub note: String,
    pub node: Option<String>,
    pub image: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub color_space: Option<String>,
    pub payload_sha256: Option<String>,
    #[serde(default)]
    pub mesh_count: usize,
    #[serde(default)]
    pub uv: Vec<MapUv>,
}
impl MapBinding {
    fn valid(&self) -> bool {
        let n = self.channel == MapRole::Normal;
        let complete = matches!(
            self.status,
            MapStatus::Verified | MapStatus::Mismatch | MapStatus::Ambiguous
        );
        let packed = match (
            &self.payload_sha256,
            self.width,
            self.height,
            &self.color_space,
        ) {
            (Some(d), Some(w), Some(h), Some(c)) => {
                self.node.is_some()
                    && self.image.is_some()
                    && crate::characters::valid_digest(d)
                    && (1..=8192).contains(&w)
                    && (1..=8192).contains(&h)
                    && label(c)
            }
            (None, None, None, None) => !complete,
            _ => false,
        };
        packed
            && label(&self.note)
            && self.node.as_deref().is_none_or(label)
            && self.image.as_deref().is_none_or(label)
            && self.mesh_count <= MAX_ROWS
            && self.uv.len() == self.mesh_count.min(6)
            && complete == (self.mesh_count > 0)
            && self.uv.iter().all(|u| {
                label(&u.mesh)
                    && u.sampling.as_deref().is_none_or(label)
                    && u.tangent.as_deref().is_none_or(label)
                    && (n || u.tangent.is_none())
                    && (self.status != MapStatus::Verified
                        || u.sampling.is_some() && (!n || u.tangent == u.sampling))
            })
            && (!n
                || self.status != MapStatus::Verified
                || self.color_space.as_deref() == Some("Non-Color"))
    }
}

#[derive(Debug, Deserialize)]
pub struct BoneRow {
    pub rig: String,
    pub name: String,
    pub parent: Option<String>,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRow {
    pub name: String,
    pub first: f32,
    pub last: f32,
    pub sample_rig: Option<String>,
    pub playable: bool,
}

const FRAME_LIMIT: i32 = 1_048_574;

impl ActionRow {
    pub fn frame_range(&self) -> Option<(i32, i32)> {
        self.sample_rig.as_ref()?;
        self.inventory_range()
    }
    fn inventory_range(&self) -> Option<(i32, i32)> {
        let first = self.first.ceil();
        let last = self.last.floor();
        if !first.is_finite()
            || !last.is_finite()
            || first > last
            || first < -(FRAME_LIMIT as f32)
            || last > FRAME_LIMIT as f32
        {
            return None;
        }
        Some((first as i32, last as i32))
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FrameRequest {
    action_index: usize,
    frame: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SampledFrame {
    pub action_index: usize,
    pub frame: i32,
    pub rig: String,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn label(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 180 && !s.chars().any(char::is_control)
}
fn regular(path: &Path) -> R<(File, u64)> {
    let m = fs::symlink_metadata(path).map_err(err)?;
    if !ordinary(&m) || !m.is_file() {
        return Err("Choose a regular file, not a link.".into());
    }
    let file = File::open(path).map_err(err)?;
    let len = file.metadata().map_err(err)?.len();
    Ok((file, len))
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    Blend,
    Fbx,
}

impl Format {
    fn source(path: &Path) -> R<Self> {
        if path.is_absolute() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("blend") {
                    return Ok(Self::Blend);
                }
                if ext.eq_ignore_ascii_case("fbx") {
                    return Ok(Self::Fbx);
                }
            }
        }
        Err("Choose an absolute path to a self-contained .blend or binary .fbx file.".into())
    }

    fn file(self) -> &'static str {
        match self {
            Self::Blend => "source.blend",
            Self::Fbx => "source.fbx",
        }
    }
}

const FBX_CHANGED: &str = "The inspected FBX changed. Reopen the model before playback.";

#[derive(Debug, Clone)]
struct FbxSourceSeal {
    selected: PathBuf,
    metadata: Metadata,
}

impl FbxSourceSeal {
    fn checked_open(path: &Path) -> R<(File, Metadata)> {
        use crate::viewer_inspect::same_object;
        let before = fs::symlink_metadata(path).map_err(|_| FBX_CHANGED)?;
        if !ordinary(&before) || !before.is_file() {
            return Err("Choose a regular FBX file, not a link.".into());
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = options.open(path).map_err(|_| FBX_CHANGED)?;
        let opened = file.metadata().map_err(|_| FBX_CHANGED)?;
        let named = fs::symlink_metadata(path).map_err(|_| FBX_CHANGED)?;
        if !ordinary(&opened)
            || !opened.is_file()
            || !ordinary(&named)
            || !named.is_file()
            || !same_object(&before, &opened)
            || !same_object(&opened, &named)
        {
            return Err(FBX_CHANGED.into());
        }
        Ok((file, opened))
    }
    fn capture(path: &Path) -> R<Self> {
        Ok(Self {
            selected: path.to_owned(),
            metadata: Self::checked_open(path)?.1,
        })
    }
    fn reopen(&self, selected: &Path) -> R<(File, u64)> {
        if selected != self.selected {
            return Err(FBX_CHANGED.into());
        }
        let (file, now) = Self::checked_open(selected).map_err(|_| FBX_CHANGED)?;
        if !crate::viewer_inspect::same_object(&self.metadata, &now) {
            return Err(FBX_CHANGED.into());
        }
        Ok((file, now.len()))
    }
}

fn source_reader(path: &Path, fbx: Option<&FbxSourceSeal>) -> R<(File, u64)> {
    match fbx {
        Some(pinned) => pinned.reopen(path),
        None => regular(path),
    }
}

fn copy_source(path: &Path, work: &Path) -> R<(u64, String)> {
    copy_source_pinned(path, work, None)
}

fn copy_source_pinned(path: &Path, work: &Path, fbx: Option<&FbxSourceSeal>) -> R<(u64, String)> {
    let format = Format::source(path)?;
    let (src, len) = source_reader(path, fbx)?;
    if !(17..=MAX_SOURCE).contains(&len) {
        return Err("Choose a model file under 512 MiB.".into());
    }
    let mut dst = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(work.join(format.file()))
        .map_err(err)?;
    let actual = stream(src, &mut dst, len)?;
    dst.sync_all().map_err(err)?;
    if let Some(fbx) = fbx {
        fbx.reopen(path)?;
        if actual.0 != len {
            return Err(FBX_CHANGED.into());
        }
    }
    Ok(actual)
}

fn run(work: &Path, hash: &str) -> R<()> {
    run_script(work, hash, "preview.py")
}

fn run_script(work: &Path, hash: &str, script: &str) -> R<()> {
    let exe = match std::env::var_os("AETHERFLOW_BLENDER") {
        Some(exe) if Path::new(&exe).is_absolute() => exe,
        Some(_) => return Err("AETHERFLOW_BLENDER must be the full path to Blender 5.3.".into()),
        None => "blender".into(),
    };
    fs::create_dir(work.join("user")).map_err(err)?;
    fs::create_dir(work.join("cache")).map_err(err)?;
    let log = File::create(work.join("blender.log")).map_err(err)?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(work)
        .args([
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--threads",
            "2",
            "--python-exit-code",
            "2",
            "--python",
            script,
            "--",
            hash,
        ])
        .env("BLENDER_USER_RESOURCES", work.join("user"))
        .env("BLENDER_USER_CONFIG", work.join("user/config"))
        .env("BLENDER_USER_SCRIPTS", work.join("user/scripts"))
        .env("BLENDER_USER_EXTENSIONS", work.join("user/extensions"))
        .env("BLENDER_USER_DATAFILES", work.join("user/datafiles"))
        .env("XDG_CACHE_HOME", work.join("cache"))
        .env_remove("BLENDER_SYSTEM_SCRIPTS")
        .env_remove("BLENDER_SYSTEM_PYTHON")
        .env_remove("BLENDER_SYSTEM_DATAFILES")
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(err)?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|e| {
        format!("Could not start Blender 5.3: {e}. Set AETHERFLOW_BLENDER to its executable.")
    })?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(err)? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("Blender stopped with {status}."))
            };
        }
        if start.elapsed() >= Duration::from_secs(180) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                "Read-only preview timed out after 180 seconds. Try a smaller self-contained file."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn read_report(work: &Path) -> R<serde_json::Value> {
    let (file, len) = regular(&work.join("report.json"))?;
    if len > MAX_REPORT {
        return Err("Inspection report exceeds its size limit.".into());
    }
    let mut bytes = vec![];
    file.take(MAX_REPORT + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 > MAX_REPORT {
        return Err("Inspection report exceeds its size limit.".into());
    }
    serde_json::from_slice(&bytes).map_err(err)
}

pub(crate) fn describe_managed_glb(scene: &crate::glb::Scene, digest: &str) -> R<Inspection> {
    let raw = gltf::binary::Glb::from_slice(&scene.bytes).map_err(|e| e.to_string())?;
    let doc = gltf::Gltf::from_slice(&raw.json).map_err(|e| e.to_string())?;
    let label = |name: Option<&str>, fallback: String| {
        name.map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(96)
                .collect::<String>()
        })
        .filter(|n| !n.trim().is_empty())
        .unwrap_or(fallback)
    };
    let objects = scene
        .nodes
        .iter()
        .take(MAX_ROWS)
        .map(|name| ObjectRow {
            name: label(Some(name), "Unnamed node".into()),
            kind: "GLB scene node".into(),
            triangles: 0,
        })
        .collect();
    let materials = doc
        .materials()
        .take(MAX_ROWS)
        .map(|mat| {
            let pbr = mat.pbr_metallic_roughness();
            let texture = |image: gltf::Image<'_>, channel: &str| {
                format!(
                    "{channel}: {}",
                    label(image.name(), format!("Image {}", image.index() + 1))
                )
            };
            let images = [
                pbr.base_color_texture()
                    .map(|t| texture(t.texture().source(), "Base Color")),
                mat.normal_texture()
                    .map(|t| texture(t.texture().source(), "Normal")),
                pbr.metallic_roughness_texture()
                    .map(|t| texture(t.texture().source(), "Metallic / Roughness")),
                mat.occlusion_texture()
                    .map(|t| texture(t.texture().source(), "Occlusion")),
                mat.emissive_texture()
                    .map(|t| texture(t.texture().source(), "Emissive")),
            ]
            .into_iter()
            .flatten()
            .collect();
            MaterialRow {
                name: label(
                    mat.name(),
                    format!("Material {}", mat.index().unwrap_or_default() + 1),
                ),
                images,
                bindings: Vec::new(),
                binding_note: None,
            }
        })
        .collect();
    Ok(Inspection {
        schema: 1,
        source_format: "managed-glb".into(),
        source_sha256: digest.into(),
        geometry_sha256: digest.into(),
        preview_sha256: digest.into(),
        triangles: scene.triangles,
        object_count: scene.nodes.len(),
        visible_meshes: scene.nodes.len(),
        material_count: doc.materials().len(),
        bone_count: scene.bones,
        action_count: doc.animations().len(),
        objects,
        materials,
        bones: Vec::new(),
        actions: Vec::new(),
        fbx_playback: None,
        fbx_choices: Vec::new(),
        fbx_source: None,
        fbx_media: MediaBindings::new(),
        preflight: Preflight {
            source_version: 2,
            blocks: 0,
            packed_file_images: scene.images.len(),
            driver_lists_disabled: 0,
            expanded_bytes: scene.bytes.len() as u64,
        },
        blender_version: String::new(),
        obj: None,
        scripts_disabled: true,
        rest_pose: true,
        sampled: None,
        neutral_preview: false,
        source_saved: false,
    })
}

impl Inspection {
    fn hash_shape(&self, source: &str, format: Format, size: u64) -> bool {
        self.schema == 1
            && self.source_sha256 == source
            && valid_digest(&self.preview_sha256)
            && !self.source_saved
            && self.scripts_disabled
            && self
                .blender_version
                .split_whitespace()
                .next()
                .is_some_and(|v| v.starts_with("5.3."))
            && match format {
                Format::Blend => {
                    self.source_format == "blend"
                        && (500..=503).contains(&self.preflight.source_version)
                        && (1..=600_000).contains(&self.preflight.blocks)
                        && (17..=1536 * 1024 * 1024).contains(&self.preflight.expanded_bytes)
                }
                Format::Fbx => {
                    self.source_format == "fbx"
                        && (7100..=7700).contains(&self.preflight.source_version)
                        && (1..=200_000).contains(&self.preflight.blocks)
                        && self.preflight.expanded_bytes == size
                        && self.preflight.driver_lists_disabled == 0
                }
            }
            && self.preflight.packed_file_images <= self.preflight.blocks
            && self.preflight.driver_lists_disabled <= self.preflight.blocks
    }
    fn scene_shape(&self, scene: &Scene) -> bool {
        self.preview_sha256
            == format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(&*scene.bytes)
            )
            && (!self.neutral_preview || self.source_format == "blend" && scene.images.is_empty())
            && scene.bones == 0
            && self.triangles == scene.triangles
            && self.visible_meshes == scene.nodes.len()
            && (1..=2048).contains(&self.object_count)
            && (1..=MAX_ROWS).contains(&self.visible_meshes)
            && self.objects.len() == self.object_count.min(MAX_ROWS)
            && self.objects.iter().filter(|o| o.triangles > 0).count() == self.visible_meshes
            && self
                .objects
                .iter()
                .try_fold(0usize, |sum, o| sum.checked_add(o.triangles))
                == Some(self.triangles)
            && self.materials.len() == self.material_count.min(MAX_ROWS)
            && self.bones.len() == self.bone_count.min(MAX_ROWS)
            && self.actions.len() == self.action_count.min(MAX_ROWS)
            && self
                .objects
                .iter()
                .all(|o| label(&o.name) && label(&o.kind))
            && self.materials.iter().all(|m| {
                label(&m.name)
                    && m.images.len() <= 32
                    && m.images.iter().all(|s| label(s))
                    && if self.source_format == "blend" {
                        match m.bindings.as_slice() {
                            [] => m.binding_note.as_deref().is_some_and(label),
                            [a, b] => {
                                m.binding_note.is_none()
                                    && a.channel == MapRole::BaseColor
                                    && b.channel == MapRole::Normal
                                    && a.valid()
                                    && b.valid()
                            }
                            _ => false,
                        }
                    } else {
                        m.bindings.is_empty() && m.binding_note.is_none()
                    }
            })
            && self
                .bones
                .iter()
                .all(|b| label(&b.rig) && label(&b.name) && b.parent.as_deref().is_none_or(label))
            && self.actions.iter().all(|a| {
                label(&a.name)
                    && a.first.is_finite()
                    && a.last.is_finite()
                    && a.last >= a.first
                    && a.sample_rig.as_deref().is_none_or(label)
                    && (a.sample_rig.is_none() || a.frame_range().is_some())
                    && (!a.playable
                        || self.source_format == "fbx"
                        || a.frame_range().is_some_and(|(lo, hi)| lo >= 0 && hi > lo))
            })
            && self.valid_playback_profile()
    }

    fn valid_playback_profile(&self) -> bool {
        if self.source_format != "fbx" {
            return self.fbx_playback.is_none() && self.fbx_choices.is_empty();
        }
        if self.actions.iter().any(|a| a.sample_rig.is_some()) {
            return false;
        }
        if !self.fbx_choices.is_empty() {
            return self.valid_projected_playback_profile();
        }
        let Some(binding) = &self.fbx_playback else {
            return self.actions.iter().all(|a| !a.playable);
        };
        self.action_count == 1
            && self.rest_pose
            && self.sampled.is_none()
            && (1..=240_000).contains(&self.triangles)
            && (1..=256).contains(&self.bone_count)
            && self.bones.iter().all(|b| b.rig == binding.rig)
            && self.actions.first().is_some_and(|a| {
                a.playable
                    && a.name.chars().count() <= 96
                    && a.inventory_range() == Some(binding.frame_range)
            })
            && binding.valid()
    }

    fn valid_projected_playback_profile(&self) -> bool {
        let Some(first) = self.fbx_choices.first().map(|c| &c.binding) else {
            return false;
        };
        if self.fbx_playback.is_some()
            || !self.rest_pose
            || self.sampled.is_some()
            || !(2..=8).contains(&self.fbx_choices.len())
            || self.action_count != self.fbx_choices.len()
            || !(1..=240_000).contains(&self.triangles)
            || !(1..=256).contains(&self.bone_count)
            || !self.bones.iter().all(|b| b.rig == first.rig)
            || self.actions.iter().any(|a| a.playable)
        {
            return false;
        }
        let mut ids = BTreeSet::new();
        let mut source_ranges = Vec::new();
        for c in &self.fbx_choices {
            if !c.valid()
                || !ids.insert(c.binding.stack_id)
                || !ids.insert(c.binding.layer_id)
                || c.binding.rig != first.rig
                || c.binding.slot != first.slot
                || c.binding.fps != first.fps
                || c.binding.geometry_sha256 != first.geometry_sha256
            {
                return false;
            }
            source_ranges.push(c.frame_range());
        }
        let Some(mut inventory_ranges) = self
            .actions
            .iter()
            .map(ActionRow::inventory_range)
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        source_ranges.sort_unstable();
        inventory_ranges.sort_unstable();
        source_ranges == inventory_ranges
    }
}

pub fn inspect(path: &Path) -> R<(Inspection, Scene)> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("obj"))
    {
        inspect_obj(path)
    } else {
        inspect_inner(path, None)
    }
}

fn inspect_obj(path: &Path) -> R<(Inspection, Scene)> {
    use crate::obj_preview;
    use sha2::{Digest, Sha256};
    if !path.is_absolute() {
        return Err("Choose an absolute path to the OBJ source.".into());
    }
    let (source, size) = regular(path)?;
    if size == 0 || size > obj_preview::MAX_BYTES {
        return Err("Choose a nonempty OBJ under 64 MiB.".into());
    }
    let mut bytes = Vec::new();
    let (captured, hash) = stream(source, &mut bytes, size)?;
    if captured != size {
        return Err("The OBJ changed during capture.".into());
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>();
    let parsed = obj_preview::parse(name, bytes)?;
    let scene = parsed.scene;
    let (again, len) = regular(path)?;
    if len != size || stream(again, io::sink(), len)?.1 != hash {
        return Err("The OBJ changed while it was inspected. Open it again.".into());
    }
    let inspection = Inspection {
        schema: 1,
        source_format: "obj".into(),
        source_sha256: hash,
        geometry_sha256: geometry_digest(&scene),
        preview_sha256: format!("{:x}", Sha256::digest(&*scene.bytes)),
        triangles: scene.triangles,
        object_count: scene.nodes.len(),
        visible_meshes: scene.nodes.len(),
        material_count: parsed.declared_materials.len(),
        bone_count: 0,
        action_count: 0,
        objects: scene
            .nodes
            .iter()
            .cloned()
            .zip(parsed.group_triangles)
            .map(|(name, triangles)| ObjectRow {
                name,
                kind: "OBJ group".into(),
                triangles,
            })
            .collect(),
        materials: parsed
            .declared_materials
            .into_iter()
            .map(|name| MaterialRow {
                name,
                images: vec![],
                bindings: vec![],
                binding_note: None,
            })
            .collect(),
        bones: vec![],
        actions: vec![],
        fbx_playback: None,
        fbx_choices: Vec::new(),
        fbx_source: None,
        fbx_media: MediaBindings::new(),
        preflight: Preflight {
            source_version: 0,
            blocks: 0,
            packed_file_images: 0,
            driver_lists_disabled: 0,
            expanded_bytes: size,
        },
        blender_version: String::new(),
        scripts_disabled: true,
        rest_pose: true,
        sampled: None,
        neutral_preview: false,
        source_saved: false,
        obj: Some(ObjFacts {
            library_records_ignored: parsed.ignored_library_records,
            source_vertices: parsed.source_vertices,
            source_uvs: parsed.source_uvs,
            source_normals: parsed.source_normals,
        }),
    };
    if !inspection.scene_shape(&scene) {
        return Err("Native OBJ geometry did not match its supported shape.".into());
    }
    Ok((inspection, scene))
}

pub fn sample_frame(
    path: &Path,
    hash: &str,
    action_index: usize,
    frame: i32,
) -> R<(Inspection, Scene)> {
    if !valid_digest(hash)
        || action_index >= MAX_ROWS
        || !(-FRAME_LIMIT..=FRAME_LIMIT).contains(&frame)
    {
        return Err("Invalid frame preview request.".into());
    }
    inspect_inner(
        path,
        Some((
            hash,
            FrameRequest {
                action_index,
                frame,
            },
        )),
    )
}

fn inspect_inner(path: &Path, request: Option<(&str, FrameRequest)>) -> R<(Inspection, Scene)> {
    let format = Format::source(path)?;
    if request.is_some() && format != Format::Blend {
        return Err("Frame preview currently requires a packed BLEND.".into());
    }
    let temp = tempfile::Builder::new()
        .prefix("aetherflow-inspect-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let fbx_source = (format == Format::Fbx)
        .then(|| FbxSourceSeal::capture(path))
        .transpose()?;
    let (original_len, original_hash) = copy_source_pinned(path, &work, fbx_source.as_ref())?;
    fs::write(work.join("motion.py"), include_str!("workbench/motion.py")).map_err(err)?;
    fs::write(work.join("pose.py"), include_str!("workbench/pose.py")).map_err(err)?;
    if format == Format::Blend {
        fs::write(
            work.join("material_maps.py"),
            include_str!("workbench/material_maps.py"),
        )
        .map_err(err)?;
        fs::write(
            work.join("texture_graph.py"),
            include_str!("texture_graph.py"),
        )
        .map_err(err)?;
    }
    if let Some((expected, frame)) = request {
        if expected != original_hash {
            return Err("The inspected BLEND changed. Reopen it before sampling.".into());
        }
        fs::write(
            work.join("frame.json"),
            serde_json::to_vec(&frame).map_err(err)?,
        )
        .map_err(err)?;
    }

    fs::write(
        work.join("preflight.py"),
        include_str!("workbench/preflight.py"),
    )
    .map_err(err)?;
    fs::write(
        work.join("preview.py"),
        include_str!("workbench/preview.py"),
    )
    .map_err(err)?;
    if format == Format::Fbx {
        fs::write(work.join("fbx.py"), include_str!("workbench/fbx.py")).map_err(err)?;
    }
    let run_result = run(&work, &original_hash);
    let response = match read_report(&work) {
        Ok(v) => v,
        Err(e) => {
            run_result?;
            return Err(format!("Blender did not provide an inspection report: {e}"));
        }
    };
    if let Some(error) = response["error"].as_str() {
        let text: String = error
            .chars()
            .filter(|c| !c.is_control())
            .take(240)
            .collect();
        let name = if format == Format::Fbx {
            "FBX"
        } else {
            "BLEND"
        };
        return Err(format!("{name} not opened for preview: {text}"));
    }
    run_result?;
    let mut inspection: Inspection = serde_json::from_value(response).map_err(err)?;
    if !inspection.hash_shape(&original_hash, format, original_len) {
        return Err("Inspection report does not match the read-only request.".into());
    }
    let request_matches = match (request, &inspection.sampled) {
        (None, None) => inspection.rest_pose,
        (Some((_, wanted)), Some(actual)) => {
            !inspection.rest_pose
                && actual.action_index == wanted.action_index
                && actual.frame == wanted.frame
                && inspection
                    .actions
                    .get(actual.action_index)
                    .is_some_and(|clip| {
                        clip.sample_rig.as_deref() == Some(actual.rig.as_str())
                            && clip
                                .frame_range()
                                .is_some_and(|(lo, hi)| (lo..=hi).contains(&actual.frame))
                    })
        }
        _ => false,
    };
    if !request_matches {
        return Err("Blender did not confirm the exact requested preview pose.".into());
    }
    let preview = work.join("preview.glb");
    let (f, _) = regular(&preview)?;
    let scene = glb::load_stream(preview, f, None)?;
    let container = gltf::binary::Glb::from_slice(&scene.bytes).map_err(err)?;
    let document = gltf::Gltf::from_slice(&container.json)
        .map_err(err)?
        .document;
    if document.scenes().len() != 1
        || document.skins().len() != 0
        || document.animations().len() != 0
        || document.cameras().len() != 0
    {
        return Err("The derived preview is not a single isolated static scene.".into());
    }
    if !inspection.scene_shape(&scene) {
        return Err("Reopened preview did not match its topology or checksum report.".into());
    }
    let (file, len) = source_reader(path, fbx_source.as_ref())?;
    if len != original_len || stream(file, io::sink(), len)?.1 != original_hash {
        return Err("Selected source changed while it was inspected. Open it again.".into());
    }
    if let Some(seal) = fbx_source {
        seal.reopen(path)?;
        if inspection.fbx_playback.is_some() || !inspection.fbx_choices.is_empty() {
            inspection.fbx_media = media_bindings(&scene)?;
            inspection.fbx_source = Some(seal);
        }
    }
    inspection.geometry_sha256 = geometry_digest(&scene);
    Ok((inspection, scene))
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FbxPlayback {
    stack_id: i64,
    layer_id: i64,
    rig: String,
    slot: String,
    fps: u16,
    frame_range: (i32, i32),
    geometry_sha256: String,
}

impl FbxPlayback {
    fn valid(&self) -> bool {
        let (lo, hi) = self.frame_range;
        let duration = (f64::from(hi) - f64::from(lo)) / f64::from(self.fps);
        self.stack_id > 0
            && self.layer_id > 0
            && self.stack_id != self.layer_id
            && label(&self.rig)
            && self.rig.chars().count() <= 96
            && label(&self.slot)
            && self.slot.starts_with("OB")
            && self.slot.chars().count() <= 96
            && (1..=120).contains(&self.fps)
            && lo >= 0
            && hi <= FRAME_LIMIT
            && hi > lo
            && hi.saturating_sub(lo) <= 3600
            && (0.05..=120.).contains(&duration)
            && valid_digest(&self.geometry_sha256)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FbxChoice {
    pub(crate) caption: String,
    tick_range: (i64, i64),
    binding: FbxPlayback,
}

impl FbxChoice {
    pub(crate) fn ids(&self) -> (i64, i64) {
        (self.binding.stack_id, self.binding.layer_id)
    }

    pub(crate) fn frame_range(&self) -> (i32, i32) {
        self.binding.frame_range
    }

    fn valid(&self) -> bool {
        const TICKS: i128 = 46_186_158_000;
        let frame = |t: i64| -> Option<i32> {
            let n = i128::from(t) * i128::from(self.binding.fps);
            if n < 0 || n % TICKS != 0 {
                return None;
            }
            i32::try_from(n / TICKS + 1).ok()
        };
        self.binding.valid()
            && label(&self.caption)
            && self.caption.chars().count() <= 96
            && frame(self.tick_range.0) == Some(self.binding.frame_range.0)
            && frame(self.tick_range.1) == Some(self.binding.frame_range.1)
    }

    fn proof_name(&self) -> String {
        format!("FBX clip #{:x}", self.binding.stack_id)
    }
}

type MediaBindings = BTreeMap<[Option<[u8; 32]>; 5], usize>;

fn media_bindings(scene: &Scene) -> R<MediaBindings> {
    let mut bindings = MediaBindings::new();
    for primitive in &scene.parts {
        let m = scene
            .materials
            .get(primitive.mat)
            .ok_or("Missing FBX preview material.")?;
        let mut channels = [None; 5];
        for (index, texture) in [
            m.albedo,
            m.normal.map(|(t, _)| t),
            m.mr,
            m.occlusion.map(|(t, _)| t),
            m.emissive,
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(t) = texture {
                channels[index] = Some(
                    *scene
                        .image_keys
                        .get(t.image)
                        .ok_or("Missing FBX preview image.")?,
                );
            }
        }
        *bindings.entry(channels).or_default() += primitive.tris.len();
    }
    Ok(bindings)
}

#[derive(Clone)]
struct FbxMotion {
    binding: FbxPlayback,
    choice: Option<FbxChoice>,
    preflight: Preflight,
    source: FbxSourceSeal,
    media: MediaBindings,
}

#[derive(Clone)]
pub struct MotionRequest {
    hash: String,
    index: usize,
    name: String,
    rig: String,
    range: (i32, i32),
    bones: usize,
    triangles: usize,
    meshes: Vec<String>,
    drivers: usize,
    fbx: Option<FbxMotion>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionProof {
    schema: u8,
    kind: String,
    fbx_binding: Option<FbxPlayback>,
    fbx_choice: Option<FbxChoice>,
    fbx_preflight: Option<Preflight>,
    pub source_sha256: String,
    preview_sha256: String,
    action_index: usize,
    action_name: String,
    rig: String,
    pub frame_range: (i32, i32),
    pub fps: u16,
    source_bones: usize,
    visible_meshes: Vec<String>,
    pub driver_lists_disabled: usize,
    pub preserve_volume_approx: bool,
    source_saved: bool,
    blender_version: String,
}
impl MotionProof {
    pub(crate) fn is_fbx(&self) -> bool {
        self.kind == "fbx-motion"
    }

    pub(crate) fn fbx_choice(&self) -> Option<&FbxChoice> {
        self.fbx_choice.as_ref()
    }
}

impl MotionRequest {
    // The worker hashed the bytes on both passes. Check the exact local
    // file identity again at foreground adoption without hashing there.
    pub(crate) fn check_dispatch(&self, selected: &Path) -> R<()> {
        if let Some(fbx) = &self.fbx {
            fbx.source.reopen(selected)?;
        }
        Ok(())
    }

    pub(crate) fn source_hash(&self) -> &str {
        &self.hash
    }

    pub(crate) fn title(&self) -> &str {
        self.fbx
            .as_ref()
            .and_then(|f| f.choice.as_ref())
            .map_or(self.name.as_str(), |c| c.caption.as_str())
    }
}

impl Inspection {
    pub(crate) fn playback_range(&self, index: usize) -> Option<(&str, (i32, i32))> {
        if let Some(fbx) = self.fbx_playback.as_ref().filter(|_| index == 0) {
            return Some((fbx.rig.as_str(), fbx.frame_range));
        }
        let a = self.actions.get(index)?;
        Some((a.sample_rig.as_deref()?, a.frame_range()?))
    }

    pub fn motion_request(&self, index: usize) -> Option<MotionRequest> {
        let a = self.actions.get(index)?;
        if !a.playable {
            return None;
        }
        let (rig, range) = self.playback_range(index)?;
        let fbx = match self.source_format.as_str() {
            "blend" => None,
            "fbx" if index == 0 => Some(self.fbx_motion(self.fbx_playback.clone()?, None)?),
            _ => return None,
        };
        Some(self.checked_motion(
            index,
            a.name.chars().take(96).collect(),
            rig.to_owned(),
            range,
            fbx,
        ))
    }

    pub(crate) fn fbx_stack_request(&self, wanted: (i64, i64)) -> Option<MotionRequest> {
        if self.source_format != "fbx" || self.fbx_playback.is_some() {
            return None;
        }
        let c = self.fbx_choices.iter().find(|c| c.ids() == wanted)?;
        let fbx = self.fbx_motion(c.binding.clone(), Some(c.clone()))?;
        // Index zero is the sole action AFTER projection only. The exact
        // numeric pair, never a position in the inventory, selects the take.
        Some(self.checked_motion(
            0,
            c.proof_name(),
            c.binding.rig.clone(),
            c.frame_range(),
            Some(fbx),
        ))
    }

    fn fbx_motion(&self, binding: FbxPlayback, choice: Option<FbxChoice>) -> Option<FbxMotion> {
        Some(FbxMotion {
            binding,
            choice,
            preflight: self.preflight.clone(),
            source: self.fbx_source.clone()?,
            media: self.fbx_media.clone(),
        })
    }

    fn checked_motion(
        &self,
        index: usize,
        name: String,
        rig: String,
        range: (i32, i32),
        fbx: Option<FbxMotion>,
    ) -> MotionRequest {
        let mut meshes: Vec<_> = self
            .objects
            .iter()
            .filter(|o| o.triangles > 0)
            .map(|o| o.name.clone())
            .collect();
        meshes.sort();
        MotionRequest {
            hash: self.source_sha256.clone(),
            index,
            name,
            rig,
            range,
            bones: self.bone_count,
            triangles: self.triangles,
            meshes,
            drivers: self.preflight.driver_lists_disabled,
            fbx,
        }
    }
}

pub fn prepare_motion(
    path: &Path,
    request: &MotionRequest,
) -> R<(MotionProof, crate::glb_animation::Clip)> {
    let (format, kind, label) = match &request.fbx {
        Some(_) => (Format::Fbx, "fbx-motion", "FBX"),
        None => (Format::Blend, "blend-motion", "BLEND"),
    };
    let fbx = request.fbx.as_ref();
    let sealed = fbx.map(|p| &p.source);
    if Format::source(path)? != format
        || !valid_digest(&request.hash)
        || request.index >= MAX_ROWS
        || request.range.0 < 0
        || request.range.1 <= request.range.0
        || request.range.1 > FRAME_LIMIT
        || request.meshes.is_empty()
        || fbx.is_some_and(|f| {
            request.index != 0
                || request.range != f.binding.frame_range
                || request.rig != f.binding.rig
                || !f.binding.valid()
                || f.choice.as_ref().is_some_and(|c| {
                    !c.valid() || c.binding != f.binding || c.proof_name() != request.name
                })
                || request.drivers != 0
        })
    {
        return Err(format!("Invalid read-only {label} playback request."));
    }
    let temp = tempfile::Builder::new()
        .prefix(if fbx.is_some() {
            "aetherflow-fbx-clip-"
        } else {
            "aetherflow-blend-clip-"
        })
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let (len, hash) = copy_source_pinned(path, &work, sealed)?;
    if hash != request.hash {
        return Err(format!(
            "The inspected {label} changed. Reopen it before playback."
        ));
    }
    for (name, data) in [
        ("preflight.py", include_str!("workbench/preflight.py")),
        ("preview.py", include_str!("workbench/preview.py")),
        ("pose.py", include_str!("workbench/pose.py")),
        ("motion.py", include_str!("workbench/motion.py")),
    ] {
        fs::write(work.join(name), data).map_err(err)?;
    }
    let mut wire = serde_json::json!({"actionIndex":request.index,"frameRange":request.range});
    if let Some(fbx) = fbx {
        fs::write(work.join("fbx.py"), include_str!("workbench/fbx.py")).map_err(err)?;
        if let Some(choice) = &fbx.choice {
            wire["fbxChoice"] = serde_json::json!(choice);
        } else {
            wire["actionName"] = serde_json::json!(request.name);
        }
        wire["fbxBinding"] = serde_json::json!(fbx.binding);
        wire["fbxPreflight"] = serde_json::json!(fbx.preflight);
    }
    fs::write(
        work.join("motion.json"),
        serde_json::to_vec(&wire).map_err(err)?,
    )
    .map_err(err)?;
    let result = run(&work, &hash);
    let response = match read_report(&work) {
        Ok(v) => v,
        Err(e) => {
            result?;
            return Err(format!("Blender did not provide a clip report: {e}"));
        }
    };
    if let Some(error) = response["error"].as_str() {
        let detail: String = error
            .chars()
            .filter(|c| !c.is_control())
            .take(240)
            .collect();
        return Err(format!("{label} clip not opened for playback: {detail}"));
    }
    result?;
    let proof: MotionProof = serde_json::from_value(response).map_err(err)?;
    if proof.schema != 1
        || proof.kind != kind
        || proof.fbx_binding.as_ref() != fbx.map(|p| &p.binding)
        || proof.fbx_choice.as_ref() != fbx.and_then(|p| p.choice.as_ref())
        || proof.fbx_preflight.as_ref() != fbx.map(|p| &p.preflight)
        || fbx.is_some_and(|p| proof.fps != p.binding.fps || len != p.preflight.expanded_bytes)
        || proof.source_saved
        || proof.source_sha256 != hash
        || !valid_digest(&proof.preview_sha256)
        || proof.action_index != request.index
        || proof.action_name != request.name
        || proof.rig != request.rig
        || proof.frame_range != request.range
        || !(1..=120).contains(&proof.fps)
        || proof.source_bones != request.bones
        || proof.visible_meshes != request.meshes
        || proof.driver_lists_disabled != request.drivers
        || !proof
            .blender_version
            .split_whitespace()
            .next()
            .is_some_and(|s| s.starts_with("5.3."))
    {
        return Err(
            "Blender clip report does not match the inspected source, rig or action.".into(),
        );
    }
    let clip = crate::glb_animation::load(&work.join("motion-preview.glb"))?;
    let mut names = clip.base.nodes.clone();
    names.sort();
    let expected =
        (proof.frame_range.1 - proof.frame_range.0) as f64 * 1000. / f64::from(proof.fps);
    if clip.source_sha256 != proof.preview_sha256
        || clip.base.bones != proof.source_bones
        || clip.base.triangles != request.triangles
        || names != proof.visible_meshes
        || clip.name != proof.action_name
        || clip.first_seconds.abs() > 0.00001
        || (f64::from(clip.length_ms) - expected).abs() > 1.1
    {
        return Err(
            "The reopened clip did not match the exact action timing or inspected mesh and rig."
                .into(),
        );
    }
    if let Some(fbx) = fbx
        && media_bindings(&clip.base)? != fbx.media
    {
        return Err(
            "The clip's used embedded textures differ from the checked FBX preview.".into(),
        );
    }
    let (file, current_len) = source_reader(path, sealed)?;
    if current_len != len || stream(file, io::sink(), current_len)?.1 != hash {
        return Err("Selected source changed while its clip was preparing. Reopen it.".into());
    }
    request.check_dispatch(path)?;
    Ok((proof, clip))
}

pub(crate) fn geometry_digest(scene: &Scene) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"AetherFlow Workbench world triangles v1\0");
    hash.update((scene.parts.len() as u64).to_le_bytes());
    for name in &scene.nodes {
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
    }
    for p in &scene.parts {
        hash.update((p.verts.len() as u64).to_le_bytes());
        for v in &p.verts {
            for x in v.pos.to_array() {
                hash.update(x.to_le_bytes());
            }
        }
        hash.update((p.tris.len() as u64).to_le_bytes());
        for tri in &p.tris {
            for i in tri {
                hash.update(i.to_le_bytes());
            }
        }
    }
    format!("{:x}", hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn fbx_playback_requires_exact_ordinary_source_and_typed_timing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("same title.fbx");
        fs::write(&path, b"disposable ordinary fixture").unwrap();
        let selected = FbxSourceSeal::capture(&path).unwrap();
        assert!(selected.reopen(&path).is_ok());
        let replacement = dir.path().join("replacement.fbx");
        fs::copy(&path, &replacement).unwrap();
        assert!(selected.reopen(&replacement).is_err());
        fs::rename(&path, dir.path().join("earlier.fbx")).unwrap();
        fs::rename(&replacement, &path).unwrap();
        assert!(selected.reopen(&path).unwrap_err().contains("changed"));
        assert!(FbxSourceSeal::capture(&path).is_ok());

        let mut proof = FbxPlayback {
            stack_id: 14,
            layer_id: 19,
            rig: "Rig".into(),
            slot: "OBSlot".into(),
            fps: 24,
            frame_range: (2, 50),
            geometry_sha256: "a".repeat(64),
        };
        assert!(proof.valid());
        proof.fps = 0;
        assert!(!proof.valid());
        proof.fps = 24;
        proof.layer_id = proof.stack_id;
        assert!(!proof.valid());
        proof.layer_id = 19;
        proof.frame_range = (0, 3601);
        assert!(!proof.valid());
    }

    #[test]
    fn projected_fbx_ticks_are_exact_and_captions_do_not_define_identity() {
        let binding = FbxPlayback {
            stack_id: 11,
            layer_id: 12,
            rig: "Rig".into(),
            slot: "OBSlot".into(),
            fps: 24,
            frame_range: (1, 25),
            geometry_sha256: "a".repeat(64),
        };
        let a = FbxChoice {
            caption: "Same visible name".into(),
            tick_range: (0, 46_186_158_000),
            binding,
        };
        let mut b = a.clone();
        b.binding.stack_id = 13;
        b.binding.layer_id = 14;
        assert!(a.valid() && b.valid());
        assert_eq!(a.caption, b.caption);
        assert_eq!(a.frame_range(), b.frame_range());
        assert_ne!(a.ids(), b.ids());
        assert_ne!(a.proof_name(), b.proof_name());
        b.tick_range.1 += 1;
        assert!(!b.valid());
        b.tick_range.1 -= 1;
        b.binding.frame_range.1 += 1;
        assert!(!b.valid());
    }

    #[test]
    #[ignore = "requires real Stage16-generated FBX and fixture_workbench_fbx_motion.py outputs"]
    fn real_binary_fbx_selects_two_exact_projected_skinned_clips() {
        let fixtures = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_FBX_MOTION")
                .expect("absolute motion FBX fixture folder"),
        );
        let stage16 = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_STAGE16_FBX")
                .expect("absolute FBX produced and independently verified by Stage16 worker"),
        );
        let temp = tempfile::tempdir().unwrap();
        for (original, stage) in [(stage16, true), (fixtures.join("two-stacks.fbx"), false)] {
            let dir = tempfile::tempdir_in(temp.path()).unwrap();
            let selected = dir.path().join("same title.fbx");
            let bytes = fs::read(&original).unwrap();
            fs::write(&selected, &bytes).unwrap();
            let (inspection, rest) = inspect(&selected).unwrap();
            assert_eq!(
                (
                    inspection.source_format.as_str(),
                    inspection.bone_count,
                    rest.triangles
                ),
                ("fbx", 2, 4)
            );
            assert_eq!(
                (inspection.action_count, inspection.fbx_choices.len()),
                (2, 2)
            );
            assert_eq!(inspection.preflight.packed_file_images, 1);
            assert!(inspection.fbx_playback.is_none());
            assert!(
                inspection.motion_request(0).is_none() && inspection.motion_request(1).is_none()
            );
            assert!(
                inspection
                    .actions
                    .iter()
                    .all(|a| a.sample_rig.is_none() && !a.playable)
            );
            let (a, b) = (&inspection.fbx_choices[0], &inspection.fbx_choices[1]);
            let mut ranges = vec![a.frame_range(), b.frame_range()];
            ranges.sort_unstable();
            assert_eq!(
                ranges,
                if stage {
                    [(1, 17), (1, 19)]
                } else {
                    [(1, 49), (1, 49)]
                }
            );
            assert_ne!(a.ids(), b.ids());
            assert!(
                inspection
                    .fbx_stack_request((a.ids().0, b.ids().1))
                    .is_none()
            );
            assert!(
                inspection
                    .fbx_stack_request((i64::MAX, b.ids().1))
                    .is_none()
            );
            let pick_a = inspection.fbx_stack_request(a.ids()).unwrap();
            let pick_b = inspection.fbx_stack_request(b.ids()).unwrap();
            let (proof_a, clip_a) = prepare_motion(&selected, &pick_a).unwrap();
            let (proof_b, clip_b) = prepare_motion(&selected, &pick_b).unwrap();
            assert_eq!(proof_a.fbx_choice(), Some(a));
            assert_eq!(proof_b.fbx_choice(), Some(b));
            assert_ne!(clip_a.source_sha256, clip_b.source_sha256);
            assert_ne!(clip_a.name, clip_b.name);
            assert_eq!((proof_a.fps, proof_b.fps), (24, 24));
            assert_eq!(proof_a.source_sha256, proof_b.source_sha256);
            assert_eq!(proof_a.source_sha256, inspection.source_sha256);
            for (_, clip) in [(&proof_a, &clip_a), (&proof_b, &clip_b)] {
                assert_eq!((clip.base.bones, clip.base.triangles), (2, 4));
                let zero = clip.pose(0).unwrap();
                let next = clip.pose(250).unwrap();
                assert!(zero.parts.iter().zip(&next.parts).any(|(x, y)| {
                    x.verts
                        .iter()
                        .zip(&y.verts)
                        .any(|(i, j)| i.pos.distance(j.pos) > 0.05)
                }));
                assert_eq!(
                    media_bindings(&next).unwrap(),
                    media_bindings(&rest).unwrap()
                );
            }
            let a_mid = clip_a.pose(500).unwrap();
            let b_mid = clip_b.pose(500).unwrap();
            assert!(a_mid.parts.iter().zip(&b_mid.parts).any(|(x, y)| {
                x.verts
                    .iter()
                    .zip(&y.verts)
                    .any(|(i, j)| i.pos.distance(j.pos) > 0.1)
            }));

            let mut wrong = pick_a.clone();
            let f = wrong.fbx.as_mut().unwrap();
            f.binding.layer_id = b.ids().1;
            f.choice.as_mut().unwrap().binding.layer_id = b.ids().1;
            assert!(
                prepare_motion(&selected, &wrong)
                    .err()
                    .unwrap()
                    .contains("stack or layer")
            );

            assert_eq!(fs::read(&selected).unwrap(), bytes);
            assert_eq!(fs::read(&original).unwrap(), bytes);
            let replacement = dir.path().join("equal bytes.fbx");
            fs::write(&replacement, &bytes).unwrap();
            fs::rename(&selected, dir.path().join("old.fbx")).unwrap();
            fs::rename(&replacement, &selected).unwrap();
            assert!(pick_b.check_dispatch(&selected).is_err());
            assert!(
                prepare_motion(&selected, &pick_b)
                    .err()
                    .unwrap()
                    .contains("inspected FBX changed")
            );
        }
    }

    #[test]
    #[ignore = "requires Blender 5.3 and fixture_workbench_fbx_motion.py outputs"]
    fn real_binary_fbx_motion_reopens_exactly_one_skinned_clip() {
        let fixtures = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_FBX_MOTION")
                .expect("absolute motion FBX fixture folder"),
        );
        let temp = tempfile::tempdir().unwrap();
        let original = fixtures.join("one-clip.fbx");
        let selected = temp.path().join("same title.fbx");
        let source = fs::read(&original).unwrap();
        fs::write(&selected, &source).unwrap();
        let (inspection, rest) = inspect(&selected).unwrap();
        assert_eq!(
            (
                inspection.source_format.as_str(),
                inspection.bone_count,
                rest.triangles
            ),
            ("fbx", 2, 4)
        );
        assert_eq!(
            (
                inspection.action_count,
                inspection.preflight.packed_file_images
            ),
            (1, 1)
        );
        assert_eq!(inspection.preflight.source_version, 7400);
        assert_eq!(inspection.actions[0].sample_rig, None);
        assert!(inspection.motion_request(1).is_none());
        assert!(sample_frame(&selected, &inspection.source_sha256, 0, 2).is_err());

        let picked = inspection.motion_request(0).unwrap();
        let (proof, clip) = prepare_motion(&selected, &picked).unwrap();
        assert!(proof.is_fbx());
        assert_eq!((proof.frame_range, proof.fps), ((2, 50), 24));
        assert_eq!(
            (clip.length_ms, clip.base.bones, clip.base.triangles),
            (2000, 2, 4)
        );
        assert_eq!(proof.fbx_binding, inspection.fbx_playback);
        assert_eq!(proof.fbx_preflight.as_ref(), Some(&inspection.preflight));
        assert_eq!(proof.source_sha256, inspection.source_sha256);
        assert!(
            clip.base
                .images
                .iter()
                .any(|im| im.get_pixel(0, 0).0 == [219, 35, 44, 255])
        );

        let position = |ms, expected_uv: glam::Vec2| {
            let pose = clip.pose(ms).unwrap();
            pose.parts
                .iter()
                .flat_map(|p| &p.verts)
                .find(|v| v.uv.abs_diff_eq(expected_uv, 0.00001))
                .unwrap()
                .pos
        };
        let lower_uv = glam::vec2(-0.38 / 1.6 + 0.44, 1. - (0.1 / 2.4 + 0.08));
        let upper_uv = glam::vec2(-0.21 / 1.6 + 0.44, 1. - (1.77 / 2.4 + 0.08));
        assert!(position(0, lower_uv).abs_diff_eq(position(1000, lower_uv), 0.00001));
        assert!(position(0, lower_uv).abs_diff_eq(position(2000, lower_uv), 0.00001));
        assert!(position(0, upper_uv).distance(position(1000, upper_uv)) > 0.4);
        assert!(position(0, upper_uv).distance(position(2000, upper_uv)) > 0.25);
        assert!(position(1000, upper_uv).distance(position(2000, upper_uv)) > 0.8);
        assert_eq!(fs::read(&selected).unwrap(), source);

        // A forged worker binding does not select the single real action by
        // fallback name or order even though the source digest is correct.
        let mut forged = picked.clone();
        forged.fbx.as_mut().unwrap().binding.stack_id += 1;
        assert!(
            prepare_motion(&selected, &forged)
                .err()
                .unwrap()
                .contains("closed source changed")
        );

        for (name, actions) in [("two-stacks-fractional.fbx", 2), ("fractional-fps.fbx", 1)] {
            let p = fixtures.join(name);
            let raw = fs::read(&p).unwrap();
            let (i, s) = inspect(&p).unwrap();
            assert_eq!(i.action_count, actions, "{name}");
            assert_eq!(i.bone_count, 2, "{name}");
            assert_eq!(s.triangles, 4, "{name}");
            assert!(
                i.actions
                    .iter()
                    .all(|a| !a.playable && a.sample_rig.is_none()),
                "{name}"
            );
            assert!(i.motion_request(0).is_none(), "{name}");
            assert_eq!(fs::read(p).unwrap(), raw);
        }
        assert!(
            inspect(&fixtures.join("external.fbx"))
                .err()
                .unwrap()
                .contains("external")
        );
        fs::write(&selected, &source[..source.len() / 2]).unwrap();
        assert!(picked.check_dispatch(&selected).is_err());
        assert!(
            prepare_motion(&selected, &picked)
                .err()
                .unwrap()
                .contains("changed")
        );
        assert!(inspect(&selected).is_err());
        assert_eq!(fs::read(&original).unwrap(), source);
    }

    #[test]
    #[ignore = "requires OBJ exported from the Ruined Arch Blender fixture"]
    fn real_obj_inspection_keeps_all_source_records_without_mtl() {
        let path =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_OBJ").expect("absolute OBJ fixture"));
        let before = fs::read(&path).unwrap();
        let (proof, model) = inspect(&path).unwrap();
        assert_eq!(proof.source_format, "obj");
        let facts = proof.obj.unwrap();
        assert_eq!(model.triangles, 2700);
        assert_eq!(facts.library_records_ignored, 1);
        assert!(facts.source_vertices > 0 && facts.source_uvs > 0 && facts.source_normals > 0);
        assert!(model.nodes.len() > 2 && model.images.is_empty());
        assert_eq!(fs::read(&path).unwrap(), before);
        println!(
            "OBJ: {} triangles; {} groups; {} positions, {} UVs, {} normals",
            model.triangles,
            model.nodes.len(),
            facts.source_vertices,
            facts.source_uvs,
            facts.source_normals
        );
    }

    #[test]
    fn exact_source_copy_is_separate_and_rejects_unrelated_formats() {
        let t = tempfile::tempdir().unwrap();
        let original = t.path().join("input.blend");
        let work = t.path().join("isolated");
        fs::create_dir(&work).unwrap();
        let bytes = b"Original fixture bytes are never edited.";
        fs::write(&original, bytes).unwrap();
        let (size, digest) = copy_source(&original, &work).unwrap();
        assert_eq!(size, bytes.len() as u64);
        assert!(valid_digest(&digest));
        assert_eq!(fs::read(work.join("source.blend")).unwrap(), bytes);
        assert!(copy_source(&original, &work).is_err());
        assert!(copy_source(&original.with_extension("obj"), &work).is_err());
        let binary = original.with_extension("FBX");
        fs::write(&binary, bytes).unwrap();
        assert_eq!(copy_source(&binary, &work).unwrap().1, digest);
        assert_eq!(fs::read(work.join("source.fbx")).unwrap(), bytes);
        assert_eq!(fs::read(original).unwrap(), bytes);
    }

    #[test]
    fn refuses_changed_source_before_attempting_to_run_blender() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("changed.blend");
        fs::write(&p, b"Different file after the initial inspection.").unwrap();
        let msg = sample_frame(&p, &"0".repeat(64), 0, 1)
            .err()
            .expect("stale frame request was accepted");
        assert!(msg.contains("inspected BLEND changed"), "{msg}");
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and fixtures generated by fixture_workbench_pose.py"]
    fn real_frame_sample_matches_skinned_geometry_and_refuses_unsafe_binding() {
        let dir =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_POSE").expect("absolute fixture folder"));
        let file = dir.join("frames.blend");
        let before = fs::read(&file).unwrap();
        let (proof, rest) = inspect(&file).unwrap();
        assert_eq!(
            proof
                .actions
                .iter()
                .map(ActionRow::frame_range)
                .collect::<Vec<_>>(),
            [Some((1, 11)), None, Some((1, 11))]
        );
        assert!((rest.min.x + 1.0).abs() < 1e-5);
        for (index, frame, expected_min) in [(0, 11, 1.0), (2, 6, 2.0), (2, 11, 5.0)] {
            let (sample, posed) = sample_frame(&file, &proof.source_sha256, index, frame).unwrap();
            let stamp = sample.sampled.unwrap();
            assert_eq!((stamp.action_index, stamp.frame), (index, frame));
            assert_eq!(stamp.rig, "FrameProof");
            assert_eq!(posed.triangles, 12);
            assert!((posed.min.x - expected_min).abs() < 1e-5, "{:?}", posed.min);
            assert!(
                (posed.max.x - 2.0 - expected_min).abs() < 1e-5,
                "{:?}",
                posed.max
            );
        }
        let issue = |path: &Path, hash: &str, action, frame| {
            sample_frame(path, hash, action, frame)
                .err()
                .expect("Unsupported frame accepted")
        };
        assert!(issue(&file, &proof.source_sha256, 1, 11).contains("unambiguous armature slot"));
        assert!(issue(&file, &proof.source_sha256, 2, 12).contains("outside this clip"));
        assert_eq!(fs::read(&file).unwrap(), before);
        let mixed = dir.join("mixed-nla.blend");
        let (stack, _) = inspect(&mixed).unwrap();
        assert!(stack.actions.iter().all(|a| a.frame_range().is_none()));
        assert!(issue(&mixed, &stack.source_sha256, 2, 8).contains("unambiguous armature slot"));
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and fixture_workbench_pose.py"]
    fn real_blend_motion_bakes_only_selected_slot_and_exact_offset() {
        let dir =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_POSE").expect("absolute fixture folder"));
        let source = dir.join("frames.blend");
        let before = fs::read(&source).unwrap();
        let (inspection, rest) = inspect(&source).unwrap();
        let mut pick = inspection
            .motion_request(0)
            .expect("dormant explicit slot is playable");
        assert!(inspection.motion_request(1).is_none());
        let (proof, clip) = prepare_motion(&source, &pick).unwrap();
        assert_eq!(clip.name, "A exact saved slot");
        assert_eq!(proof.frame_range, (1, 11));
        assert_eq!(proof.fps, 24);
        assert!(clip.first_seconds.abs() < 1e-5);
        assert!((f64::from(clip.length_ms) - 10000. / 24.).abs() <= 1.);
        assert!(!proof.preserve_volume_approx);
        let pos = clip.pose(clip.length_ms).unwrap();
        assert!((pos.min.x - rest.min.x - 2.).abs() < 1e-5);
        // The clip starts at source frame 1, not frame 0. At 24 fps,
        // +250 ms is exactly frame 7 on the selected dormant action.
        let (_, authored) = sample_frame(&source, &inspection.source_sha256, 0, 7).unwrap();
        let held = clip.pose(250).unwrap();
        let delta = (authored.min - held.min)
            .abs()
            .max_element()
            .max((authored.max - held.max).abs().max_element());
        assert!(
            delta < 1e-5,
            "paused pose differs from source frame 7: {delta}"
        );
        assert_eq!(fs::read(&source).unwrap(), before);
        pick.index = 1; // Proof belongs to the exact dormant action, not the incompatible slot.
        assert!(
            prepare_motion(&source, &pick)
                .err()
                .unwrap()
                .contains("unambiguous")
        );
        let other = dir.join("mixed-nla.blend");
        assert!(
            prepare_motion(&other, &pick)
                .err()
                .unwrap()
                .contains("inspected BLEND changed")
        );
        let (mixed, _) = inspect(&other).unwrap();
        assert!(
            mixed
                .actions
                .iter()
                .enumerate()
                .all(|(i, _)| mixed.motion_request(i).is_none())
        );
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and the packed R16 source"]
    fn real_blend_r16_stress_clip_keeps_source_and_expected_pose_range() {
        let path =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_BLEND").expect("absolute R16 fixture"));
        let (inspected, _) = inspect(&path).unwrap();
        let index = inspected
            .actions
            .iter()
            .position(|a| a.name == "Atelier | Stress poses")
            .unwrap();
        let (p, clip) = prepare_motion(&path, &inspected.motion_request(index).unwrap()).unwrap();
        assert_eq!(p.source_sha256, inspected.source_sha256);
        assert_eq!(
            (
                p.frame_range,
                p.fps,
                p.source_bones,
                p.driver_lists_disabled
            ),
            ((1, 160), 24, 80, 4)
        );
        assert!(p.preserve_volume_approx);
        assert_eq!((clip.length_ms, clip.base.triangles), (6625, 75764));
        let a = clip.pose(0).unwrap();
        let b = clip.pose(clip.length_ms / 2).unwrap();
        assert!(a.parts.iter().zip(b.parts).any(|(x, y)| {
            x.verts
                .iter()
                .zip(y.verts)
                .any(|(u, v)| u.pos.distance(v.pos) > 0.05)
        }));
    }

    #[test]
    fn rejects_inconsistent_map_proof_for_a_verified_normal() {
        let v = serde_json::json!({
            "channel":"normal","status":"verified","note":"direct normal",
            "node":"Texture","image":"Packed","width":24,"height":16,
            "colorSpace":"Non-Color","payloadSha256":"a".repeat(64),
            "meshCount":1,"uv":[{"mesh":"Visible","sampling":"UV_Edit","tangent":"UV_Render"}]
        });
        let result: MapBinding = serde_json::from_value(v.clone()).unwrap();
        assert!(!result.valid());
        let mut mismatch = v;
        mismatch["status"] = "mismatch".into();
        let result: MapBinding = serde_json::from_value(mismatch).unwrap();
        assert!(result.valid());
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and fixture_workbench_material_maps.py"]
    fn real_workbench_map_links_verify_bytes_and_distinguish_uv_roles() {
        use sha2::{Digest, Sha256};
        let folder =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_MAPS").expect("absolute fixture folder"));
        let path = folder.join("UV-Evidence.blend");
        let before = fs::read(&path).unwrap();
        let (report, _) = inspect(&path).unwrap();
        let map = |name| report.materials.iter().find(|m| m.name == name).unwrap();
        let hash = |file| format!("{:x}", Sha256::digest(fs::read(folder.join(file)).unwrap()));
        let body = map("A Shared UV Evidence");
        let base = &body.bindings[0];
        let normal = &body.bindings[1];
        assert!(
            report.neutral_preview,
            "fixture should expose the native multi-UV preview limit"
        );
        assert_eq!(base.status, MapStatus::Verified);
        assert_eq!(base.node.as_deref(), Some("QA Implicit Vector"));
        assert_eq!(
            base.payload_sha256.as_deref(),
            Some(hash("QA Base Packed.png").as_str())
        );
        assert_eq!((base.width, base.height), (Some(24), Some(16)));
        assert_eq!(base.color_space.as_deref(), Some("sRGB"));
        let rows = |binding: &MapBinding| {
            binding
                .uv
                .iter()
                .map(|u| (u.mesh.clone(), u.sampling.clone(), u.tangent.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(base),
            vec![
                ("QA Visible North".into(), Some("UV_Render".into()), None),
                ("QA Visible South".into(), Some("UV_Other".into()), None)
            ]
        );
        assert_eq!(normal.status, MapStatus::Mismatch);
        assert_eq!(normal.color_space.as_deref(), Some("Non-Color"));
        assert_eq!(
            normal.payload_sha256.as_deref(),
            Some(hash("QA Normal Packed.png").as_str())
        );
        assert!(
            normal
                .uv
                .iter()
                .all(|u| u.sampling.as_deref() == Some("UV_Edit")
                    && u.tangent.as_deref() == Some("UV_Render"))
        );
        assert_eq!(
            map("B Coordinate UV").bindings[0].uv[0].sampling.as_deref(),
            Some("UV_Other")
        );
        assert_eq!(
            map("C Unsupported Mapping").bindings[0].status,
            MapStatus::Unsupported
        );
        assert!(map("D Unused Slot").bindings.is_empty());
        assert_eq!(fs::read(path).unwrap(), before);
        let unsafe_path = folder.join("UV-External.blend");
        let before = fs::read(&unsafe_path).unwrap();
        assert!(inspect(&unsafe_path).err().unwrap().contains("Unpacked"));
        assert_eq!(fs::read(unsafe_path).unwrap(), before);
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and fixtures generated by fixture_workbench_blend.py"]
    fn real_blender_accepts_closed_blend_and_refuses_external_dependencies() {
        let dir = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_WORKBENCH").expect("absolute fixture folder"),
        );
        let source = dir.join("packed.blend");
        let before = fs::read(&source).unwrap();
        let (report, preview) = inspect(&source).unwrap();
        assert_eq!(report.visible_meshes, 1);
        assert_eq!(report.triangles, 12);
        assert_eq!(report.preflight.driver_lists_disabled, 1);
        assert_eq!(preview.bones, 0);
        // Blender saved the last evaluated +0.5 Z as the object transform.
        // The preview retains that stored transform, not the driver's graph.
        assert!((preview.max.y - 1.5).abs() < 1e-5, "{:?}", preview.max);
        assert_eq!(fs::read(&source).unwrap(), before);
        for (file, want) in [("external.blend", "Unpacked"), ("linked.blend", "(LI)")] {
            let path = dir.join(file);
            let default = fs::read(&path).unwrap();
            let e = match inspect(&path) {
                Err(e) => e,
                Ok(_) => panic!("Accepted a non-local dependency"),
            };
            assert!(e.contains(want), "{e}");
            assert_eq!(fs::read(&path).unwrap(), default);
        }
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and fixtures generated by fixture_workbench_fbx.py"]
    fn real_binary_fbx_uses_only_embedded_images_and_inventory() {
        let dir =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_FBX").expect("absolute fixture folder"));
        let source = dir.join("embedded.fbx");
        let before = fs::read(&source).unwrap();
        let (report, preview) = inspect(&source).unwrap();
        assert_eq!(report.source_format, "fbx");
        assert_eq!(
            (report.triangles, report.object_count, report.material_count),
            (12, 1, 1)
        );
        assert_eq!(report.action_count, 1);
        assert_eq!(report.preflight.packed_file_images, 1);
        assert_eq!(preview.images.len(), 1);
        // The source references a green external image after fixture generation.
        // The reopened GLB must use the red image embedded before that change.
        assert_eq!(preview.images[0].get_pixel(7, 7).0, [219, 35, 44, 255]);
        assert_eq!(fs::read(&source).unwrap(), before);
        for (file, want) in [
            ("external.fbx", "Embed PNG/JPEG"),
            ("ascii.fbx", "ASCII FBX"),
        ] {
            let path = dir.join(file);
            let default = fs::read(&path).unwrap();
            let e = inspect(&path).err().expect("Unsupported FBX accepted");
            assert!(e.contains(want), "{e}");
            assert_eq!(fs::read(&path).unwrap(), default);
        }
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and validated offline rig-return FBX"]
    fn real_binary_fbx_reopens_rig_return_without_modifying_it() {
        let source =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_RIG_FBX").expect("absolute rig fixture"));
        let before = fs::read(&source).unwrap();
        let (report, preview) = inspect(&source).unwrap();
        assert_eq!(report.source_format, "fbx");
        assert_eq!(
            (report.visible_meshes, report.triangles, report.bone_count),
            (7, 75_764, 6)
        );
        assert_eq!(preview.bones, 0); // Static viewer; source inventory still lists the rig.
        assert_eq!(fs::read(&source).unwrap(), before);
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and an explicitly selected packed BLEND"]
    fn real_packed_blend_reopens_as_native_preview() {
        let path = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_BLEND").expect("absolute Blender fixture"),
        );
        let (report, glb) = inspect(&path).unwrap();
        println!(
            "Inspected {} source objects, {} visible meshes, {} tris, {} materials, {} bones, {} actions, {} previews textures, {} disabled driver lists, SHA {}",
            report.object_count,
            report.visible_meshes,
            report.triangles,
            report.material_count,
            report.bone_count,
            report.action_count,
            glb.images.len(),
            report.preflight.driver_lists_disabled,
            report.source_sha256
        );
        assert!(report.triangles > 0);
        assert!(report.visible_meshes > 0);
    }
}
