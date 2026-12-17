//! Exact Stage 14 UV mask staging. No write to the model or route.
use super::{groups::*, rig::RigMcpScope, *};
use crate::projects;
use serde_json::json;
use std::{collections::BTreeSet, time::Duration};

mod registry;
pub(crate) use registry::{allowed_mask_payload, backup_uv_masks, save_uv_mask};
pub(super) use registry::{publish_surface_candidate, publish_surface_sidecar};

const SCRIPT: &str = "stage14_uv_mask.py";
const MAX_PNG: u64 = 20 * 1024 * 1024;
const MAX_FACES: usize = 200_000;
const MAX_EXPLICIT_FACES: usize = 32_768;
pub(super) const AT_STAGE: usize = 13;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct UvMaskRequest {
    pub project_id: String,
    pub character_id: String,
    pub expected_revision: u64,
    pub expected_blend_sha256: String,
    pub object: String,
    pub uv_layer: String,
    pub material_name: Option<String>,
    #[serde(default)]
    pub face_indices: Vec<u32>,
    pub width: u32,
    pub height: u32,
}

fn label(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= max
        && !value.chars().any(char::is_control)
}
impl UvMaskRequest {
    fn validate(&self) -> R<()> {
        if !valid_digest(&self.expected_blend_sha256)
            || !label(&self.object, 160)
            || !label(&self.uv_layer, 120)
            || self.material_name.as_ref().is_some_and(|s| !label(s, 160))
            || self.material_name.is_none() && self.face_indices.is_empty()
            || self.face_indices.len() > MAX_EXPLICIT_FACES
            || self
                .face_indices
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
                .len()
                != self.face_indices.len()
            || !(4..=4096).contains(&self.width)
            || !(4..=4096).contains(&self.height)
        {
            return Err("Supply an exact saved BLEND, named mesh and UV layer, bounded size, and explicit region.".into());
        }
        Ok(())
    }

    fn scope<'a>(&'a self, root: &'a Path) -> R<RigMcpScope<'a>> {
        RigMcpScope::new(
            root,
            &self.project_id,
            &self.character_id,
            self.expected_revision,
        )
    }

    fn route(&self, root: &Path) -> R<(Route, Artifact)> {
        let (_, route) = self.scope(root)?.load()?;
        let source = route
            .accepted_character_correction()
            .map(|candidate| &candidate.model)
            .or_else(|| route.returned_rig().map(|rig| &rig.model))
            .filter(|a| a.extension == "blend")
            .filter(|a| a.sha256 == self.expected_blend_sha256)
            .ok_or("The exact approved Texture repair BLEND changed.")?
            .clone();
        if route.completed != AT_STAGE || route.pending_character_correction().is_some() {
            return Err("Open the active Texture repair stage and resolve any pending Workbench correction.".into());
        }
        Ok((route, source))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct UvMaskProof {
    format: u8,
    profile: String,
    input_hash: String,
    output_hash: String,
    object: String,
    uv_layer: String,
    material_name: Option<String>,
    slot_index: Option<u32>,
    face_indices: Vec<u32>,
    masked_pixels: u32,
    width: u32,
    height: u32,
    topology_fingerprint: String,
    autoexec: String,
}

impl UvMaskProof {
    fn validate(&self, req: &UvMaskRequest, png: &[u8]) -> R<()> {
        let explicit = req.face_indices.iter().copied().collect::<BTreeSet<_>>();
        let selection = self.face_indices.iter().copied().collect::<BTreeSet<_>>();
        if self.format != 1
            || self.profile != "native-character-uv-region-mask"
            || self.input_hash != req.expected_blend_sha256
            || self.object != req.object
            || self.uv_layer != req.uv_layer
            || self.material_name != req.material_name
            || self.slot_index.is_some() != self.material_name.is_some()
            || self.width != req.width
            || self.height != req.height
            || selection.is_empty()
            || selection.len() > MAX_FACES
            || self.face_indices.len() != selection.len()
            || !explicit.is_empty() && explicit != selection
            || !valid_digest(&self.topology_fingerprint)
            || self.autoexec != "disabled-by-runner"
            || self.output_hash != digest(png)
            || self.masked_pixels == 0
            || self.masked_pixels > self.width * self.height
        {
            return Err("The UV mask receipt did not match the exact request.".into());
        }
        let decoder =
            image::codecs::png::PngDecoder::new(std::io::Cursor::new(png)).map_err(err)?;
        use image::ImageDecoder;
        if decoder.dimensions() != (req.width, req.height)
            || decoder.color_type() != image::ColorType::L8
        {
            return Err("Expected a grayscale 8-bit UV mask at the exactly requested size.".into());
        }
        let mut pixels = vec![0u8; (req.width * req.height) as usize];
        decoder.read_image(&mut pixels).map_err(err)?;
        if pixels.iter().any(|&p| p != 0 && p != 255)
            || pixels.iter().filter(|&&p| p == 255).count() != self.masked_pixels as usize
        {
            return Err("The UV mask pixels did not match its verified receipt.".into());
        }
        Ok(())
    }
}

pub(crate) struct VerifiedUvMask {
    pub png: Vec<u8>,
    pub proof: UvMaskProof,
}

struct PinnedUvMask {
    result: VerifiedUvMask,
    route: Route,
    source: Artifact,
    pin: fs::Metadata,
}

fn run_mask(work: &Path, req: &UvMaskRequest, input: &Path) -> R<VerifiedUvMask> {
    let output = work.join("mask.png");
    let report = work.join("mask-report.json");
    write_json(
        &work.join("mask-request.json"),
        &json!({
            "source":input,"inputHash":req.expected_blend_sha256,
            "output":output,"report":report,"object":req.object,"uvLayer":req.uv_layer,
            "materialName":req.material_name,"faceIndices":req.face_indices,"width":req.width,"height":req.height,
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
        "mask-request.json",
    ]
    .map(std::ffi::OsStr::new);
    run_blender(work, &args, "uv-mask.log", Duration::from_secs(90))?;
    let proof: UvMaskProof =
        serde_json::from_value(json_read(&report, 4 * 1024 * 1024)?).map_err(err)?;
    let mut png = Vec::new();
    let data = marked(&output)?;
    let n = data.metadata().map_err(err)?.len();
    if !(1..=MAX_PNG).contains(&n) {
        return Err("The returned UV mask file is outside the expected size.".into());
    }
    projects::stream(data, &mut png, n)?;
    proof.validate(req, &png)?;
    Ok(VerifiedUvMask { png, proof })
}

fn build_uv_mask(root: &Path, req: &UvMaskRequest) -> R<PinnedUvMask> {
    req.validate()?;
    let (route, source) = req.route(root)?;
    let workdir = tempfile::Builder::new()
        .prefix("af-uv-mask-")
        .tempdir()
        .map_err(err)?;
    let work = workdir.path().canonicalize().map_err(err)?;
    let input = work.join("input.blend");
    let input_output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&input)
        .map_err(err)?;
    let pin = req
        .scope(root)?
        .verify(&source, input_output, "Texture repair BLEND")?;
    fs::write(work.join(SCRIPT), include_str!("stage14_uv_mask.py")).map_err(err)?;
    let result = run_mask(&work, req, &input)?;
    let folder = root.join("characters").join(&req.character_id);
    let _locked = route.guard(&folder)?;
    let (current, active) = req.route(root)?;
    if current != route
        || active != source
        || !crate::viewer_inspect::same_object(
            &pin,
            &req.scope(root)?
                .verify(&source, io::sink(), "Texture repair BLEND")?,
        )
    {
        return Err("The exact mask source changed during processing. Generate it again.".into());
    }
    drop(_locked);
    Ok(PinnedUvMask {
        result,
        route,
        source,
        pin,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> UvMaskRequest {
        UvMaskRequest {
            project_id: "project-Synthetic123".into(),
            character_id: "character-Fixt01".into(),
            expected_revision: 10,
            expected_blend_sha256: "a".repeat(64),
            object: "ClothPanel".into(),
            uv_layer: "Panel UV".into(),
            material_name: Some("Coat red".into()),
            face_indices: vec![0],
            width: 64,
            height: 64,
        }
    }

    #[test]
    fn exact_uv_mask_request_refuses_duplicate_faces_and_unknown_regions() {
        let valid = request();
        valid.validate().unwrap();
        let mut bad = valid.clone();
        bad.face_indices = vec![0, 0];
        assert!(bad.validate().is_err());
        let mut bad = valid.clone();
        bad.width = 4097;
        assert!(bad.validate().is_err());
        let mut bad = valid.clone();
        bad.object = "ClothPanel\nignored".into();
        assert!(bad.validate().is_err());
        let mut bad = valid;
        bad.face_indices.clear();
        bad.material_name = None;
        assert!(bad.validate().is_err());
    }

    #[test]
    #[ignore = "requires a genuine Blender 5.3 fixture with the exact ClothPanel mesh and UV layer"]
    fn real_uv_mask_runner_matches_legacy_pixels_without_modifying_input() {
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_UV_FIXTURE").unwrap());
        let source = fixture.join("source.blend");
        let before = fs::read(&source).unwrap();
        let mut valid = request();
        valid.expected_blend_sha256 = digest(&before);
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().canonicalize().unwrap();
        fs::write(work.join(SCRIPT), include_str!("stage14_uv_mask.py")).unwrap();
        let result = run_mask(&work, &valid, &source).unwrap();
        let expected = image::open(fixture.join("legacy.aqAOZC/legacy-mask.png"))
            .unwrap()
            .to_luma8();
        let actual = image::load_from_memory_with_format(&result.png, image::ImageFormat::Png)
            .unwrap()
            .to_luma8();
        assert_eq!(expected, actual);
        assert_eq!(result.proof.masked_pixels, 1152);
        assert_eq!(fs::read(&source).unwrap(), before);
    }
    #[test]
    #[ignore = "requires a genuine Blender 5.3 synthetic Stage 16 portable fixture"]
    fn real_managed_uv_mask_roundtrips_and_rejects_stale_or_tampered_scope() {
        let seed = PathBuf::from(std::env::var_os("AETHERFLOW_QA_UV_PORTABLE").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let library = projects::Library::at(scratch.path().join("library"));
        let project = library.restore(&seed).unwrap();
        let root = &project.root;
        let catalog = crate::characters::Catalog::open(root).unwrap();
        let card = catalog.selected().unwrap();
        let dir = card.path(root);
        let earlier = Route::open(&dir).unwrap();
        let route = earlier.reopen(&dir, AT_STAGE).unwrap();
        let source = &route.returned_rig().unwrap().model;
        let physical = source.path(&dir);
        let bytes = fs::read(&physical).unwrap();
        let before = fs::read(dir.join(INDEX)).unwrap();
        // Optional independent stdio harness input: a genuine Stage 14
        // portable fixture, before the first mask is created.
        if let Some(target) = std::env::var_os("AETHERFLOW_QA_UV_STAGE14_BACKUP") {
            let target = PathBuf::from(target);
            assert!(target.is_absolute() && target.is_dir());
            let backup = library.backup(&project, Some(&target)).unwrap();
            fs::write(
                target.join("fixture-pointer.txt"),
                backup.as_os_str().as_encoded_bytes(),
            )
            .unwrap();
        }
        let mut req = UvMaskRequest {
            project_id: project.info.id.clone(),
            character_id: card.id.clone(),
            expected_revision: route.revision,
            expected_blend_sha256: source.sha256.clone(),
            object: "Atelier_head".into(),
            uv_layer: "UVMap".into(),
            material_name: Some("OfflineTexture_head".into()),
            face_indices: vec![0],
            width: 64,
            height: 64,
        };
        let mut refused = req.clone();
        refused.expected_revision = earlier.revision;
        assert!(save_uv_mask(root, &refused).is_err());
        let mut refused = req.clone();
        refused.project_id = "project-OtherOwner12".into();
        assert!(save_uv_mask(root, &refused).is_err());
        let mut damaged = bytes.clone();
        damaged[0] ^= 1;
        fs::write(&physical, damaged).unwrap();
        assert!(save_uv_mask(root, &req).is_err());
        fs::write(&physical, &bytes).unwrap();
        assert!(backup_uv_masks(root, &card.id, &route).unwrap().is_empty());

        let worker_busy = projects::lease(&dir, ".uv-mask-worker.lock").unwrap();
        assert!(save_uv_mask(root, &req).unwrap_err().contains("already"));
        drop(worker_busy);
        let saved = save_uv_mask(root, &req).unwrap();
        assert_eq!(saved["alreadySaved"], false);
        assert_eq!(saved["proof"]["maskedPixels"], 2080);
        assert_eq!(saved["proof"]["faceIndices"], json!([0]));
        assert_eq!(saved["modelChanged"], false);
        let same = save_uv_mask(root, &req).unwrap();
        assert_eq!(same["id"], saved["id"]);
        assert_eq!(same["alreadySaved"], true);
        let rows = backup_uv_masks(root, &card.id, &route).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(fs::read(&physical).unwrap(), bytes);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        let package_png = rows
            .iter()
            .find(|(p, _)| p.ends_with("mask.png"))
            .unwrap()
            .0
            .clone();
        let good_png = fs::read(root.join(&package_png)).unwrap();
        let mut bad_png = good_png.clone();
        bad_png[20] ^= 1;
        fs::write(root.join(&package_png), bad_png).unwrap();
        assert!(library.backup(&project, None).is_err());
        fs::write(root.join(&package_png), &good_png).unwrap();

        let archive =
            crate::characters::Catalog::lifecycle_preview(root, &project.info.id, &card.id, false)
                .unwrap();
        crate::characters::Catalog::apply_lifecycle(root, &project.info.id, &archive).unwrap();
        assert!(save_uv_mask(root, &req).is_err());
        let snapshot = library.backup(&project, None).unwrap();
        let portable = library.restore(&snapshot).unwrap();
        assert_eq!(
            fs::read(portable.root.join(&package_png)).unwrap(),
            good_png
        );
        assert_eq!(
            backup_uv_masks(&portable.root, &card.id, &route).unwrap(),
            rows
        );
        req.project_id = portable.info.id.clone();
        assert!(save_uv_mask(&portable.root, &req).is_err());
    }
}
