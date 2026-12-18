//! Audit a saved texture-only edit against a re-derived approved Asset baseline.
use super::{
    polish::{polish_request, setup_polish},
    static_copy_kernel::{Runner, Step},
    *,
};
use crate::{
    projects,
    viewer_inspect::same_object,
    workbench::{ManagedMap, MapRole},
    workbench_asset::Opened,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SCRIPT: &str = "asset_copy_texture_audit.py";
const JSON_LIMIT: u64 = 2 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FilePin {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    #[serde(rename = "type")]
    kind: String,
    project_id: String,
    asset_id: String,
    // These are descriptive. Neither is used as an instruction or as a path.
    #[serde(rename = "assetName")]
    _asset_name: String,
    #[serde(rename = "instructions")]
    _instructions: String,
    glb_sha256: String,
    slot_at_creation: String,
    source_model: String,
    baseline_model: String,
    editable_model: String,
    baseline_sha256: String,
    source_scene_sha256: String,
    verification: String,
    files: Vec<FilePin>,
}

pub(crate) struct Audit {
    package: PathBuf,
    pins: Vec<FilePin>,
    project: String,
    asset: String,
    source_sha: String,
    material: usize,
    channel: MapRole,
    image_sha: String,
    image_index: usize,
    tex_coord: u32,
    edited: Vec<u8>,
    edited_sha: String,
    working_sha: String,
    report: Value,
    pub changed_pixels: usize,
    pub affected_objects: usize,
}

fn capture(root: &Path, name: &str, max: u64, sink: impl Write) -> R<FilePin> {
    let path = Path::new(name);
    let file = projects::open_regular_member(root, path)?;
    let before = file.metadata().map_err(err)?;
    if before.len() == 0 || before.len() > max {
        return Err(format!("Asset copy member {name} has an invalid size."));
    }
    let (bytes, sha256) = projects::stream(file, sink, before.len())?;
    if !same_object(
        &before,
        &projects::open_regular_member(root, path)?
            .metadata()
            .map_err(err)?,
    ) {
        return Err(format!("Asset copy member {name} changed during read."));
    }
    Ok(FilePin {
        path: name.into(),
        bytes,
        sha256,
    })
}

fn local_path(source: &Opened, folder: &Path) -> R<PathBuf> {
    let folder = projects::directory(folder)?;
    if folder.starts_with(&source.request.root) || projects::reserved_storage(&folder) {
        return Err("Choose a working copy folder outside projects or backups.".into());
    }
    Ok(folder)
}

fn pinned_inputs(source: &Opened, folder: &Path, work: &Path) -> R<(Manifest, Vec<FilePin>)> {
    let mut manifest = Vec::new();
    let manifest_pin = capture(folder, "manifest.json", JSON_LIMIT, &mut manifest)?;
    let manifest: Manifest = serde_json::from_slice(&manifest).map_err(err)?;
    if manifest.schema_version != 1
        || manifest.kind != "aetherflow-static-asset-working-copy"
        || manifest.project_id != source.project_id()
        || manifest.asset_id != source.request.asset
        || manifest.glb_sha256 != source.request.digest
        || manifest.slot_at_creation != "current"
        || manifest.source_model != "source.glb"
        || manifest.baseline_model != "baseline.blend"
        || manifest.editable_model != "working.blend"
        || manifest.verification != "verification.json"
        || !valid_digest(&manifest.baseline_sha256)
        || !valid_digest(&manifest.source_scene_sha256)
    {
        return Err("This package does not match the exact approved asset revision.".into());
    }
    let expected: BTreeMap<_, _> = manifest
        .files
        .iter()
        .map(|p| (p.path.as_str(), p))
        .collect();
    if manifest.files.len() != 4
        || expected.keys().copied().ne([
            "baseline.blend",
            "source.glb",
            "verification.json",
            "working.blend",
        ])
    {
        return Err("Malformed fixed working-copy attachment list.".into());
    }
    let source_pin = capture(folder, "source.glb", MAX_MODEL, io::sink())?;
    if &source_pin != expected["source.glb"]
        || source_pin.sha256 != source.request.digest
        || source_pin.bytes != source.encoded().len() as u64
    {
        return Err("Package source.glb differs from the exact approved source.".into());
    }
    let mut verification = Vec::new();
    let proof_pin = capture(folder, "verification.json", JSON_LIMIT, &mut verification)?;
    let proof: Value = serde_json::from_slice(&verification).map_err(err)?;
    if &proof_pin != expected["verification.json"]
        || proof["sourceHash"] != manifest.glb_sha256
        || proof["outputHash"] != manifest.baseline_sha256
        || proof["sourceSceneSha256"] != manifest.source_scene_sha256
        || proof["mode"] != "verify-asset-blend"
        || proof["blenderReopened"] != true
    {
        return Err("Package baseline verification evidence changed.".into());
    }
    let capture_blend = |name| -> R<FilePin> {
        let local = work.join(name);
        let pin = capture(
            folder,
            name,
            MAX_MODEL,
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&local)
                .map_err(err)?,
        )?;
        let mut header = [0; 7];
        fs::File::open(&local)
            .map_err(err)?
            .read_exact(&mut header)
            .map_err(err)?;
        if &header != b"BLENDER" && !header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            return Err(format!("{name} is not a supported Blender 5.x file."));
        }
        Ok(pin)
    };
    let baseline = capture_blend("baseline.blend")?;
    let init_work = expected["working.blend"];
    if &baseline != expected["baseline.blend"]
        || baseline.sha256 != manifest.baseline_sha256
        || init_work.sha256 != baseline.sha256
        || init_work.bytes != baseline.bytes
    {
        return Err("The pinned baseline.blend has been changed.".into());
    }
    let working = capture_blend("working.blend")?;
    if working.sha256 == baseline.sha256 {
        return Err("Working copy is unchanged. Save the Blender edit first.".into());
    }
    Ok((
        manifest,
        vec![manifest_pin, source_pin, proof_pin, baseline, working],
    ))
}

fn recheck_package(source: &Opened, folder: &Path, pins: &[FilePin]) -> R<()> {
    if local_path(source, folder)? != folder {
        return Err("The working copy folder changed during audit.".into());
    }
    for pin in pins {
        let current = capture(folder, &pin.path, pin.bytes, io::sink()).map_err(|why| {
            format!("The working copy package changed after audit. Audit it again. ({why})")
        })?;
        if current != *pin {
            return Err("The working copy package changed after audit. Audit it again.".into());
        }
    }
    Ok(())
}

fn recheck(source: &Opened, folder: &Path, pins: &[FilePin]) -> R<()> {
    source.with_note_target(|| {
        source.check_approved_current()?;
        recheck_package(source, folder, pins)?;
        source.check_approved_current()
    })
}

fn image_pixels(
    bytes: &[u8],
    expected: (u32, u32),
    format: image::ImageFormat,
) -> R<image::RgbaImage> {
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg)
        || bytes.len() as u64 > IMAGE_LIMIT
    {
        return Err("Only bounded PNG/JPEG packed edits are supported.".into());
    }
    let mut r = image::ImageReader::with_format(io::Cursor::new(bytes), format);
    let mut lim = image::Limits::default();
    lim.max_image_width = Some(expected.0);
    lim.max_image_height = Some(expected.1);
    lim.max_alloc = Some(128 * 1024 * 1024);
    r.limits(lim);
    let decoded = r.decode().map_err(err)?;
    if (decoded.width(), decoded.height()) != expected
        || !matches!(
            decoded.color(),
            image::ColorType::L8
                | image::ColorType::La8
                | image::ColorType::Rgb8
                | image::ColorType::Rgba8
        )
    {
        return Err("The decoded packed texture changed format, bit depth or dimensions.".into());
    }
    Ok(decoded.into_rgba8())
}

fn pixel_difference(before: &[u8], after: &[u8], size: (u32, u32)) -> R<usize> {
    if u64::from(size.0) * u64::from(size.1) > 16_777_216 {
        return Err("Selected texture exceeds the audit pixel budget.".into());
    }
    let format = image::guess_format(before).map_err(err)?;
    if image::guess_format(after).map_err(err)? != format {
        return Err(
            "The selected image encoding changed; keep its original PNG/JPEG format.".into(),
        );
    }
    let a = image_pixels(before, size, format)?;
    let b = image_pixels(after, size, format)?;
    let mut pixels = 0;
    for (a, b) in a.pixels().zip(b.pixels()) {
        if a.0[3] != b.0[3] {
            return Err("Texture audit rejected a change to the original alpha channel.".into());
        }
        if a.0[..3] != b.0[..3] {
            pixels += 1;
        }
    }
    if pixels == 0 {
        return Err("No changed decoded RGB pixels in the selected texture.".into());
    }
    Ok(pixels)
}

pub(crate) fn audit_asset_copy_texture(
    source: &Opened,
    map: &ManagedMap,
    folder: &Path,
) -> R<Audit> {
    audit_with_hook(source, map, folder, || Ok(()))
}

fn audit_with_hook(
    source: &Opened,
    map: &ManagedMap,
    folder: &Path,
    after_verify: impl FnOnce() -> R<()>,
) -> R<Audit> {
    source.check_approved_current()?;
    let package = local_path(source, folder)?;
    let tmp = tempfile::Builder::new()
        .prefix("aetherflow-copy-texture-audit-")
        .tempdir()
        .map_err(err)?;
    let work = tmp.path().canonicalize().map_err(err)?;
    if !map.bounded(&source.request.digest) {
        return Err("Audit requires the exact selected Base Color or Normal map.".into());
    }
    map.verify_encoded(source.encoded())?;
    let (manifest, pins) = pinned_inputs(source, &package, &work)?;
    let working_pin = pins.last().ok_or("Captured working copy disappeared.")?;
    let PackedTextureChange {edited,edited_sha,changed_pixels,affected_objects,report} =
        audit_packed_texture_files(&work,source.encoded(),map,PackedTextureScope{
            source_sha:&source.request.digest,baseline_sha:&manifest.baseline_sha256,
            working_sha:&working_pin.sha256,scene_sha:&manifest.source_scene_sha256,
        })?;
    after_verify()?;
    recheck(source, &package, &pins)?;
    let working_sha = working_pin.sha256.clone();
    Ok(Audit {
        package,
        pins,
        project: source.project_id().into(),
        asset: source.request.asset.clone(),
        source_sha: source.request.digest.clone(),
        material: map.material_index,
        channel: map.request.channel,
        image_sha: map.request.payload_sha256.clone(),
        image_index: map.image_index,
        tex_coord: map.tex_coord,
        edited,
        edited_sha,
        working_sha,
        changed_pixels,
        affected_objects,
        report: json!({"schemaVersion":1,"type":"aetherflow-working-copy-texture-audit",
            "projectId":source.project_id(),"assetId":source.request.asset,"glbSha256":source.request.digest,
            "materialIndex":map.material_index,"imageIndex":map.image_index,"texCoord":map.tex_coord,
            "changedDecodedRgbPixels":changed_pixels,"alphaUnchanged":true,
            "modelSubmitted":false,"blenderEvidence":report}),
    })
}

/// The same audited, project-agnostic kernel for private, captured BLEND inputs.
pub(crate) struct PackedTextureScope<'a> {
    pub source_sha: &'a str,
    pub baseline_sha: &'a str,
    pub working_sha: &'a str,
    pub scene_sha: &'a str,
}
pub(crate) struct PackedTextureChange {
    pub edited: Vec<u8>,
    pub edited_sha: String,
    pub changed_pixels: usize,
    pub affected_objects: usize,
    pub report: Value,
}
pub(crate) fn audit_packed_texture_files(
    work:&Path, encoded:&[u8], map:&ManagedMap, scope:PackedTextureScope<'_>,
) -> R<PackedTextureChange> {
    if !map.bounded(scope.source_sha) || digest(encoded)!=scope.source_sha
        || [scope.baseline_sha,scope.working_sha,scope.scene_sha].iter().any(|value| !valid_digest(value))
    {
        return Err("Audit requires exact original, baseline, working BLEND and selected packed map.".into());
    }
    map.verify_encoded(encoded)?;
    setup_polish(work)?;
    fs::write(work.join("approved.glb"), encoded).map_err(err)?;
    for (name, script) in [
        (SCRIPT, include_str!("asset_copy_texture_audit.py")),
        (
            "asset_working_copy.py",
            include_str!("asset_working_copy.py"),
        ),
        ("preflight.py", include_str!("../workbench/preflight.py")),
    ] {
        fs::write(work.join(name), script).map_err(err)?;
    }
    let channel = match map.request.channel {
        MapRole::BaseColor => "baseColor",
        MapRole::Normal => "normal",
    };
    let report = polish_request(
        work,
        SCRIPT,
        "audit-texture-edit",
        &json!({
            "inputHash":scope.source_sha,"baselineHash":scope.baseline_sha,
            "workingHash":scope.working_sha,"sourceSceneSha256":scope.scene_sha,
            "material":map.request.material,"channel":channel,"imageHash":map.request.payload_sha256,
            "texCoord":map.tex_coord,
        }),
    )?;
    let size = (map.request.width, map.request.height);
    let objects = report["affectedObjects"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 2048)
        .ok_or("Missing affected object scope.")?;
    if report["baselineHash"] != scope.baseline_sha
        || report["workingHash"] != scope.working_sha
        || report["sourceSceneSha256"] != scope.scene_sha
        || report["material"] != map.request.material
        || report["channel"] != channel
        || report["originalImageHash"] != map.request.payload_sha256
        || report["size"] != json!([size.0, size.1])
        || report["geometryUvNamesAndBindingsUnchanged"] != true
    {
        return Err("Blender audit did not verify the exact selected map scope.".into());
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    let before_pin = capture(work, "audit-before.image", IMAGE_LIMIT, &mut before)?;
    let after_pin = capture(work, "audit-after.image", IMAGE_LIMIT, &mut after)?;
    if before_pin.sha256 != map.request.payload_sha256
        || report["changedImageHash"] != after_pin.sha256
        || before_pin.sha256 == after_pin.sha256
    {
        return Err("Audit texture samples did not match their pinned hashes.".into());
    }
    let changed_pixels = pixel_difference(&before, &after, size)?;
    Ok(PackedTextureChange {
        edited:after,edited_sha:after_pin.sha256,changed_pixels,affected_objects:objects.len(),report,
    })
}

pub(crate) struct GeometryAudit {
    pub changed_vertices: u64,
    pub total_vertices: u64,
    package: PathBuf,
    pins: Vec<FilePin>,
    pub object: String,
    project: String,
    asset: String,
    source_sha: String,
    node: Option<usize>,
    patch: Vec<u8>,
    report: Value,
}

pub(crate) fn audit_asset_copy_geometry(
    source: &Opened,
    object: &str,
    folder: &Path,
) -> R<GeometryAudit> {
    geometry_audit(source, object, folder, None)
}

fn geometry_audit(
    source: &Opened,
    object: &str,
    folder: &Path,
    expected: Option<&[FilePin]>,
) -> R<GeometryAudit> {
    if object.is_empty() || object.len() > 255 || object.chars().any(char::is_control) {
        return Err("Supply the exact mesh object name.".into());
    }
    source.check_approved_current()?;
    let package = local_path(source, folder)?;
    let tmp = tempfile::Builder::new()
        .prefix("aetherflow-copy-geometry-audit-")
        .tempdir()
        .map_err(err)?;
    let work = tmp.path().canonicalize().map_err(err)?;
    let (manifest, pins) = pinned_inputs(source, &package, &work)?;
    if expected.is_some_and(|p| p != pins) {
        return Err("The saved working copy changed after audit. Audit it again.".into());
    }
    let working = pins.last().ok_or("Captured working copy disappeared.")?;
    let steps = audit_geometry_files(
        &work,
        source.encoded(),
        GeometryScope {
            source_sha: &source.request.digest,
            baseline_sha: &manifest.baseline_sha256,
            working_sha: &working.sha256,
            scene_sha: &manifest.source_scene_sha256,
            object,
        },
        expected.is_some(),
        false,
    )?;
    recheck(source, &package, &pins)?;
    Ok(GeometryAudit {
        changed_vertices: steps.changed_vertices,
        total_vertices: steps.total_vertices,
        package,
        pins,
        object: object.into(),
        project: source.project_id().into(),
        asset: source.request.asset.clone(),
        source_sha: source.request.digest.clone(),
        node: steps.node,
        patch: steps.patch,
        report: steps.report,
    })
}
pub(super) struct GeometryScope<'a> {
    pub source_sha: &'a str,
    pub baseline_sha: &'a str,
    pub working_sha: &'a str,
    pub scene_sha: &'a str,
    pub object: &'a str,
}

pub(super) struct GeometrySteps {
    pub changed_vertices: u64,
    pub total_vertices: u64,
    pub node: Option<usize>,
    pub patch: Vec<u8>,
    pub report: Value,
}

/// The caller must stage the two checked BLENDs at the fixed names. No
/// project directory, external edit path, or application index enters Blender.
pub(super) fn audit_geometry_files(
    work: &Path,
    data: &[u8],
    scope: GeometryScope<'_>,
    positions: bool,
    isolated: bool,
) -> R<GeometrySteps> {
    let runner = Runner::prepare(work, isolated)?;
    fs::write(work.join("approved.glb"), data).map_err(err)?;
    let script = "asset_copy_geometry_audit.py";
    for (name, body) in [
        (script, include_str!("asset_copy_geometry_audit.py")),
        (SCRIPT, include_str!("asset_copy_texture_audit.py")),
        (
            "asset_geometry_position_map.py",
            include_str!("asset_geometry_position_map.py"),
        ),
        (
            "asset_working_copy.py",
            include_str!("asset_working_copy.py"),
        ),
        ("preflight.py", include_str!("../workbench/preflight.py")),
    ] {
        fs::write(work.join(name), body).map_err(err)?;
    }
    let report = runner.step(
        work,
        Step::AuditPositions,
        &json!({
            "inputHash":scope.source_sha,"baselineHash":scope.baseline_sha,
            "workingHash":scope.working_sha,"sourceSceneSha256":scope.scene_sha,
            "objectName":scope.object,"prepareReturn":positions,
        }),
    )?;
    let changed_vertices = report["changedVertices"].as_u64().unwrap_or(0);
    let total_vertices = report["vertexCount"].as_u64().unwrap_or(0);
    if report["baselineHash"] != scope.baseline_sha
        || report["workingHash"] != scope.working_sha
        || report["sourceSceneSha256"] != scope.scene_sha
        || report["objectName"] != scope.object
        || report["protectedGeometryAndBindingsUnchanged"] != true
        || changed_vertices == 0
        || changed_vertices > total_vertices
        || report["maxLocalDisplacement"]
            .as_f64()
            .is_none_or(|v| !v.is_finite() || v <= 0.0)
    {
        return Err("Blender audit did not verify the exact selected mesh scope.".into());
    }
    let mut patch = Vec::new();
    let node = if positions {
        let node = report["sourceNode"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("Missing source GLB node in position audit.")?;
        let limit = changed_vertices
            .checked_mul(32)
            .filter(|v| *v <= 24_000_000)
            .ok_or("Position edit exceeds the audit payload budget.")?;
        let proof = capture(work, "position-return.bin", limit, &mut patch)?;
        if proof.bytes != limit {
            return Err("Incorrect audited vertex record count.".into());
        }
        Some(node)
    } else {
        None
    };
    Ok(GeometrySteps {
        changed_vertices,
        total_vertices,
        node,
        patch,
        report,
    })
}

impl GeometryAudit {
    pub(crate) fn prepare_return(
        &self,
        source: &Opened,
    ) -> R<(GeometryAudit, crate::workspace::GeometryEdit)> {
        if self.project != source.project_id()
            || self.asset != source.request.asset
            || self.source_sha != source.request.digest
            || self.node.is_some()
        {
            return Err("Geometry audit no longer matches this exact Asset Current.".into());
        }
        let proof = geometry_audit(source, &self.object, &self.package, Some(&self.pins))?;
        let working = self.pins.last().ok_or("Missing audited working copy.")?;
        let evidence = json!({"proof":proof.report,"positionPatchSha256":digest(&proof.patch)});
        let origin = crate::workspace::GeometryEdit {
            asset_id: self.asset.clone(),
            baseline_sha256: self.source_sha.clone(),
            working_blend_sha256: working.sha256.clone(),
            audit_sha256: digest(&serde_json::to_vec(&evidence).map_err(err)?),
            object: self.object.clone(),
            changed_vertices: proof.changed_vertices,
        };
        Ok((proof, origin))
    }

    pub(crate) fn position_return(&self) -> R<(usize, &[u8])> {
        Ok((
            self.node.ok_or("Missing audited position mapping.")?,
            &self.patch,
        ))
    }

    pub(crate) fn verify_geometry_candidate(&self, source: &Opened, candidate: &[u8]) -> R<()> {
        self.node.ok_or("Missing audited position mapping.")?;
        let positions = self.report["workingPositionSha256"]
            .as_str()
            .filter(|v| valid_digest(v))
            .ok_or("Missing independently audited vertex proof.")?;
        verify_geometry_return(
            source.encoded(),
            &source.request.digest,
            &self.object,
            positions,
            candidate,
            false,
        )?;
        Ok(())
    }

    pub(crate) fn check_geometry_package(&self, source: &Opened) -> R<()> {
        recheck_package(source, &self.package, &self.pins)
    }
}

pub(super) fn verify_geometry_return(
    source: &[u8],
    source_sha: &str,
    object: &str,
    positions: &str,
    candidate: &[u8],
    isolated: bool,
) -> R<Value> {
    let tmp = tempfile::Builder::new()
        .prefix("aetherflow-geometry-return-check-")
        .tempdir()
        .map_err(err)?;
    let work = tmp.path().canonicalize().map_err(err)?;
    let runner = Runner::prepare(&work, isolated)?;
    fs::write(work.join("approved.glb"), source).map_err(err)?;
    fs::write(work.join("candidate.glb"), candidate).map_err(err)?;
    let script = "asset_copy_geometry_audit.py";
    for (name, body) in [
        (script, include_str!("asset_copy_geometry_audit.py")),
        (SCRIPT, include_str!("asset_copy_texture_audit.py")),
        (
            "asset_working_copy.py",
            include_str!("asset_working_copy.py"),
        ),
        ("preflight.py", include_str!("../workbench/preflight.py")),
    ] {
        fs::write(work.join(name), body).map_err(err)?;
    }
    let sha = digest(candidate);
    let report = runner.step(
        &work,
        Step::VerifyReturn,
        &json!({
            "inputHash":source_sha, "candidateHash":sha,
            "workingPositionSha256":positions, "objectName":object,
        }),
    )?;
    if report["reopened"] != true
        || report["candidateHash"] != sha
        || report["workingPositionSha256"] != positions
        || report["objectName"] != object
    {
        return Err("Independent Blender reopen could not verify the geometry Candidate.".into());
    }
    Ok(report)
}

impl Audit {
    fn check_scope(&self, source: &Opened, map: &ManagedMap) -> R<()> {
        if self.project != source.project_id()
            || self.asset != source.request.asset
            || self.source_sha != source.request.digest
            || self.material != map.material_index
            || self.channel != map.request.channel
            || self.image_sha != map.request.payload_sha256
            || self.image_index != map.image_index
            || self.tex_coord != map.tex_coord
        {
            return Err(
                "The displayed audit no longer matches the selected asset or texture.".into(),
            );
        }
        Ok(())
    }

    pub(crate) fn check_texture_package(&self, source: &Opened) -> R<()> {
        recheck_package(source, &self.package, &self.pins)
    }

    pub(crate) fn texture_return(
        &self,
        source: &Opened,
        map: &ManagedMap,
    ) -> R<(&[u8], crate::workspace::TextureEdit)> {
        self.check_scope(source, map)?;
        if digest(&self.edited) != self.edited_sha {
            return Err("The audited packed image bytes changed.".into());
        }
        let audit_bytes = serde_json::to_vec(&self.report).map_err(err)?;
        Ok((
            &self.edited,
            crate::workspace::TextureEdit {
                asset_id: self.asset.clone(),
                baseline_sha256: self.source_sha.clone(),
                working_blend_sha256: self.working_sha.clone(),
                audit_sha256: digest(&audit_bytes),
                material: map.request.material.clone(),
                material_index: self.material,
                channel: self.channel,
                image_index: self.image_index,
                tex_coord: self.tex_coord,
                original_image_sha256: self.image_sha.clone(),
                edited_image_sha256: self.edited_sha.clone(),
                changed_pixels: self.changed_pixels,
            },
        ))
    }

    pub(crate) fn checked_report(&self, source: &Opened, map: &ManagedMap) -> R<String> {
        self.check_scope(source, map)?;
        recheck(source, &self.package, &self.pins)?;
        serde_json::to_string_pretty(&self.report).map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind},
        workbench::managed_maps,
        workbench_asset::Request,
        workspace::Slot,
    };
    use std::path::PathBuf;

    #[test]
    fn texture_audit_rejects_altered_alpha_and_zero_rgb_delta() {
        let png = |pixel| {
            let rgba = image::RgbaImage::from_pixel(1, 1, image::Rgba(pixel));
            let mut out = io::Cursor::new(Vec::new());
            rgba.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let original = png([10, 20, 30, 255]);
        assert_eq!(
            pixel_difference(&original, &png([11, 20, 30, 255]), (1, 1)).unwrap(),
            1
        );
        assert!(pixel_difference(&original, &png([11, 20, 30, 254]), (1, 1)).is_err());
        assert!(pixel_difference(&original, &original, (1, 1)).is_err());
    }

    #[test]
    #[ignore = "requires actual Blender 5.3 working-copy edit fixtures"]
    fn real_asset_geometry_audit_keeps_other_meshes_uv_attributes_and_review() {
        let fixtures = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_GEOMETRY").unwrap());
        let raw = fs::read(fixtures.join("source.glb")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Geometry audit test").unwrap();
        let (catalog, review) = Catalog::default()
            .add(&project.root, "Lantern.glb", Kind::Prop, &raw)
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let rev = review.current.as_ref().unwrap();
        catalog.approve(&project.root, &card.id, rev.id()).unwrap();
        let req = Request {
            root: project.root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: rev.id().into(),
        };
        let opened = req.open().unwrap().0;
        let review_json = fs::read(folder.join("review.json")).unwrap();
        let catalog_json = fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap();
        let package = temp.path().join("external-package");
        fs::create_dir(&package).unwrap();
        for f in ["source.glb", "baseline.blend", "verification.json"] {
            fs::copy(fixtures.join(f), package.join(f)).unwrap();
        }
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(fixtures.join("manifest.json")).unwrap()).unwrap();
        manifest["projectId"] = project.info.id.clone().into();
        manifest["assetId"] = card.id.clone().into();
        fs::write(
            package.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        for (case, expected) in [
            ("vertex", None),
            ("other", Some("other meshes")),
            ("uv", Some("attributes")),
            ("topology", Some("attributes")),
            ("attributes", Some("attributes")),
        ] {
            fs::copy(
                fixtures.join(format!("{case}.blend")),
                package.join("working.blend"),
            )
            .unwrap();
            let saved = fs::read(package.join("working.blend")).unwrap();
            let result = audit_asset_copy_geometry(&opened, "Cone", &package);
            if let Some(expected) = expected {
                let error = result.err().expect(case);
                assert!(error.contains(expected), "{case}: {error}");
            } else {
                let result = result.unwrap();
                assert_eq!(result.changed_vertices, 1);
                assert!(result.total_vertices > 1);
                assert!(audit_asset_copy_geometry(&opened, "cone", &package).is_err());
            }
            assert_eq!(fs::read(package.join("working.blend")).unwrap(), saved);
        }
        assert_eq!(fs::read(folder.join("review.json")).unwrap(), review_json);
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            catalog_json
        );
    }

    #[test]
    #[ignore = "requires independent Blender 5.3 working-copy edit fixtures"]
    fn real_asset_copy_texture_audit_accepts_only_the_selected_packed_rgb_edit() {
        let fixtures = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_COPY_AUDIT").unwrap());
        let raw = fs::read(fixtures.join("good/source.glb")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Audit test").unwrap();
        let (catalog, review) = Catalog::default()
            .add(&project.root, "Lantern.glb", Kind::Prop, &raw)
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let rev = review.current.as_ref().unwrap();
        let _approval = catalog.approve(&project.root, &card.id, rev.id()).unwrap();
        let req = Request {
            root: project.root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: rev.id().into(),
        };
        let opened = req.open().unwrap().0;
        let maps = managed_maps(&opened).unwrap();
        let normal = maps
            .iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        let base = maps
            .iter()
            .find(|m| {
                m.request.channel == MapRole::BaseColor && m.material_index == normal.material_index
            })
            .unwrap();
        let review_json = fs::read(folder.join("review.json")).unwrap();
        let catalog_json = fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap();
        let copy = |mode: &str, label: &str| {
            let dest = temp.path().join(label);
            fs::create_dir(&dest).unwrap();
            for f in [
                "source.glb",
                "baseline.blend",
                "working.blend",
                "verification.json",
            ] {
                fs::copy(fixtures.join(mode).join(f), dest.join(f)).unwrap();
            }
            let mut manifest: Value = serde_json::from_slice(
                &fs::read(fixtures.join(mode).join("manifest.json")).unwrap(),
            )
            .unwrap();
            manifest["projectId"] = project.info.id.clone().into();
            manifest["assetId"] = card.id.clone().into();
            fs::write(
                dest.join("manifest.json"),
                serde_json::to_vec_pretty(&manifest).unwrap(),
            )
            .unwrap();
            dest
        };
        let good = copy("good", "good");
        let audit = audit_asset_copy_texture(&opened, normal, &good).unwrap();
        assert_eq!((audit.changed_pixels, audit.affected_objects), (1, 8));
        let out: Value =
            serde_json::from_str(&audit.checked_report(&opened, normal).unwrap()).unwrap();
        assert_eq!(out["modelSubmitted"], false);
        assert_eq!(out["alphaUnchanged"], true);
        assert_eq!(
            out["blenderEvidence"]["geometryUvNamesAndBindingsUnchanged"],
            true
        );
        assert!(audit.checked_report(&opened, base).is_err());
        assert!(audit_asset_copy_texture(&opened, base, &good).is_err());
        let base_good = copy("good-base", "verified-base");
        let base_audit = audit_asset_copy_texture(&opened, base, &base_good).unwrap();
        assert_eq!(
            (base_audit.changed_pixels, base_audit.affected_objects),
            (1, 8)
        );
        for (mode, error) in [
            ("unchanged", "unchanged"),
            ("geometry", "changes to objects"),
            ("external", "Unpacked"),
            ("bad-alpha", "alpha channel"),
            ("bad-baseline", "baseline.blend"),
        ] {
            let path = copy(mode, mode);
            let result = audit_asset_copy_texture(&opened, normal, &path)
                .err()
                .unwrap();
            assert!(result.contains(error), "{mode}: {result}");
        }
        let forged = copy("good", "forged");
        fs::copy(
            fixtures.join("geometry/working.blend"),
            forged.join("baseline.blend"),
        )
        .unwrap();
        let baseline = capture(&forged, "baseline.blend", MAX_MODEL, io::sink()).unwrap();
        let mut verification: Value =
            serde_json::from_slice(&fs::read(forged.join("verification.json")).unwrap()).unwrap();
        verification["outputHash"] = baseline.sha256.clone().into();
        fs::write(
            forged.join("verification.json"),
            serde_json::to_vec(&verification).unwrap(),
        )
        .unwrap();
        let proof = capture(&forged, "verification.json", JSON_LIMIT, io::sink()).unwrap();
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(forged.join("manifest.json")).unwrap()).unwrap();
        manifest["baselineSha256"] = baseline.sha256.clone().into();
        for row in manifest["files"].as_array_mut().unwrap() {
            if matches!(
                row["path"].as_str(),
                Some("baseline.blend" | "working.blend")
            ) {
                row["sha256"] = baseline.sha256.clone().into();
                row["bytes"] = baseline.bytes.into();
            } else if row["path"] == "verification.json" {
                row["sha256"] = proof.sha256.clone().into();
                row["bytes"] = proof.bytes.into();
            }
        }
        fs::write(
            forged.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(
            audit_asset_copy_texture(&opened, normal, &forged)
                .err()
                .unwrap()
                .contains("independently match")
        );
        let swapped = copy("good", "swapped");
        let stale_package = audit_with_hook(&opened, normal, &swapped, || {
            fs::copy(
                fixtures.join("bad-alpha/working.blend"),
                swapped.join("working.blend"),
            )
            .map_err(err)?;
            Ok(())
        });
        assert!(stale_package.is_err());
        assert_eq!(fs::read(folder.join("review.json")).unwrap(), review_json);
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            catalog_json
        );
        assert_eq!(fs::read(rev.path(&folder)).unwrap(), raw);
        assert!(review.candidate.is_none());
        let stale_review = audit_with_hook(&opened, normal, &good, || {
            review.stage(
                &folder,
                "Other candidate.glb",
                &crate::assets_catalog::tests::triangle(2.),
            )?;
            Ok(())
        });
        assert!(stale_review.is_err());
        assert!(audit.checked_report(&opened, normal).is_err());
        assert_eq!(fs::read(rev.path(&folder)).unwrap(), raw);
    }
}
