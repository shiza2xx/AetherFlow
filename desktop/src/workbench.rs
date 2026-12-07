//! BLEND inspection uses a disposable, content-checked source copy and a derived GLB.
use crate::{
    characters::valid_digest,
    glb::{self, Scene},
    projects::{ordinary, stream},
};
use serde::Deserialize;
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
    preview_sha256: String,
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
    scripts_disabled: bool,
    rest_pose: bool,
    source_saved: bool,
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
}
#[derive(Debug, Deserialize)]
pub struct BoneRow {
    pub rig: String,
    pub name: String,
    pub parent: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct ActionRow {
    pub name: String,
    pub first: f32,
    pub last: f32,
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
            "preview.py",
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

impl Inspection {
    fn hash_shape(&self, source: &str, format: Format, size: u64) -> bool {
        self.schema == 1
            && self.source_sha256 == source
            && valid_digest(&self.preview_sha256)
            && !self.source_saved
            && self.scripts_disabled
            && self.rest_pose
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
                label(&m.name) && m.images.len() <= 32 && m.images.iter().all(|s| label(s))
            })
            && self
                .bones
                .iter()
                .all(|b| label(&b.rig) && label(&b.name) && b.parent.as_deref().is_none_or(label))
            && self.actions.iter().all(|a| {
                label(&a.name) && a.first.is_finite() && a.last.is_finite() && a.last >= a.first
            })
    }
}

pub fn inspect(path: &Path) -> R<(Inspection, Scene)> {
    let format = Format::source(path)?;
    let temp = tempfile::Builder::new()
        .prefix("aetherflow-inspect-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let (original_len, original_hash) = copy_source(path, &work)?;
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
    let inspection: Inspection = serde_json::from_value(response).map_err(err)?;
    if !inspection.hash_shape(&original_hash, format, original_len) {
        return Err("Inspection report does not match the read-only request.".into());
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
        return Err("Reopened rest preview did not match its topology or checksum report.".into());
    }
    let (file, len) = regular(path)?;
    if len != original_len || stream(file, io::sink(), len)?.1 != original_hash {
        return Err("Selected source changed while it was inspected. Open it again.".into());
    }
    Ok((inspection, scene))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
