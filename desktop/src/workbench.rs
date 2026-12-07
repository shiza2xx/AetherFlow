//! BLEND inspection uses a disposable, content-checked source copy and a derived GLB.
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
pub(crate) use map_preview::{ManagedMap, managed_maps};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::Path,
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

#[derive(Debug, Deserialize)]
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
        let first = self.first.ceil();
        let last = self.last.floor();
        if self.sample_rig.is_none()
            || !first.is_finite()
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

fn copy_source(path: &Path, work: &Path) -> R<(u64, String)> {
    let format = Format::source(path)?;
    let (src, len) = regular(path)?;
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
                    && (!a.playable || a.frame_range().is_some_and(|(lo, hi)| lo >= 0 && hi > lo))
            })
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
    let (original_len, original_hash) = copy_source(path, &work)?;
    if format == Format::Blend {
        fs::write(work.join("motion.py"), include_str!("workbench/motion.py")).map_err(err)?;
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
        fs::write(work.join("pose.py"), include_str!("workbench/pose.py")).map_err(err)?;
    } else if format == Format::Blend {
        fs::write(work.join("pose.py"), include_str!("workbench/pose.py")).map_err(err)?;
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
    let (file, len) = regular(path)?;
    if len != original_len || stream(file, io::sink(), len)?.1 != original_hash {
        return Err("Selected source changed while it was inspected. Open it again.".into());
    }
    inspection.geometry_sha256 = geometry_digest(&scene);
    Ok((inspection, scene))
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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionProof {
    schema: u8,
    kind: String,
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
impl Inspection {
    pub fn motion_request(&self, index: usize) -> Option<MotionRequest> {
        if self.source_format != "blend" {
            return None;
        }
        let a = self.actions.get(index)?;
        if !a.playable {
            return None;
        }
        let mut meshes: Vec<_> = self
            .objects
            .iter()
            .filter(|o| o.triangles > 0)
            .map(|o| o.name.clone())
            .collect();
        meshes.sort();
        Some(MotionRequest {
            hash: self.source_sha256.clone(),
            index,
            name: a.name.chars().take(96).collect(),
            rig: a.sample_rig.clone()?,
            range: a.frame_range()?,
            bones: self.bone_count,
            triangles: self.triangles,
            meshes,
            drivers: self.preflight.driver_lists_disabled,
        })
    }
}

pub fn prepare_motion(
    path: &Path,
    request: &MotionRequest,
) -> R<(MotionProof, crate::glb_animation::Clip)> {
    if Format::source(path)? != Format::Blend
        || !valid_digest(&request.hash)
        || request.index >= MAX_ROWS
        || request.range.0 < 0
        || request.range.1 <= request.range.0
        || request.range.1 > FRAME_LIMIT
        || request.meshes.is_empty()
    {
        return Err("Invalid read-only BLEND playback request.".into());
    }
    let temp = tempfile::Builder::new()
        .prefix("aetherflow-blend-clip-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let (len, hash) = copy_source(path, &work)?;
    if hash != request.hash {
        return Err("The inspected BLEND changed. Reopen it before playback.".into());
    }
    for (name, data) in [
        ("preflight.py", include_str!("workbench/preflight.py")),
        ("preview.py", include_str!("workbench/preview.py")),
        ("pose.py", include_str!("workbench/pose.py")),
        ("motion.py", include_str!("workbench/motion.py")),
    ] {
        fs::write(work.join(name), data).map_err(err)?;
    }
    fs::write(
        work.join("motion.json"),
        serde_json::to_vec(&serde_json::json!({
            "actionIndex":request.index,"frameRange":request.range,
        }))
        .map_err(err)?,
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
        return Err(format!("BLEND clip not opened for playback: {detail}"));
    }
    result?;
    let proof: MotionProof = serde_json::from_value(response).map_err(err)?;
    if proof.schema != 1
        || proof.kind != "blend-motion"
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
    let (file, current_len) = regular(path)?;
    if current_len != len || stream(file, io::sink(), current_len)?.1 != hash {
        return Err("Selected source changed while its clip was preparing. Reopen it.".into());
    }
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
