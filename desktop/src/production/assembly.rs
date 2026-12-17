//! Native stage 10: material correspondence first, then a visual head-fit
//! candidate. A preview is a separate verified derivative, never the BLEND.
use super::{groups::*, *};
use crate::projects;
use serde_json::{Value, json};
use std::time::Duration;

const MAX_REVISIONS: usize = 12;
const CONTRACT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/group_contract.py"
);
const FIT: &str =
    include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/fit_head.py");
const VALIDATE: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/validate_workflow.py"
);
const FINGERPRINT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py"
);
const PREVIEW: &str = include_str!("stage10_preview.py");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReturnBinding {
    version: usize,
    sha256: String,
    partition: String,
    group: String,
    group_model: String,
}

/// Pin the inspected model to this exact route revision. The project and
/// character are separately pinned by Scope when loading or saving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReturnReview {
    pub slot: Slot,
    revision: u64,
    binding: ReturnBinding,
}

fn checked_return(
    scope: &staged_return::Scope,
    route: &Route,
    review: &ReturnReview,
) -> R<glb::Scene> {
    if route.return_review(review.slot).as_ref() != Some(review) {
        return Err("The returned model changed. Preview the current version again.".into());
    }
    let a = route
        .get(review.slot)
        .ok_or("Import a textured GLB first.")?;
    checked_return_bytes(scope, route, review.slot, a)
}

fn checked_return_bytes(
    scope: &staged_return::Scope,
    route: &Route,
    slot: Slot,
    a: &Artifact,
) -> R<glb::Scene> {
    let Slot::Return(index) = slot else {
        unreachable!();
    };
    let run = route.group_run().ok_or("Missing saved component groups.")?;
    let group = &run.groups[index as usize];
    for a in [&run.manifest, &group.model] {
        let path = a.path(&scope.folder);
        let relative = path.strip_prefix(scope.root).map_err(err)?;
        let file = projects::open_regular_member(scope.root, relative)?;
        let mut hash = Sha256::new();
        if io::copy(&mut file.take(a.bytes + 1), &mut hash).map_err(err)? != a.bytes
            || format!("{:x}", hash.finalize()) != a.sha256
        {
            return Err("The saved group binding changed. Reopen the current partition.".into());
        }
    }
    let path = a.path(&scope.folder);
    let relative = path.strip_prefix(scope.root).map_err(err)?;
    let file = projects::open_regular_member(scope.root, relative)?;
    let scene = glb::load_sized_verified_stream(path, file, a.bytes, &a.sha256)?;
    if Some(scene.triangles) != a.triangles
        || !scene.parts.iter().any(|part| {
            scene
                .materials
                .get(part.mat)
                .is_some_and(|m| m.albedo.is_some())
        })
    {
        return Err(
            "The returned GLB must match its saved triangle count and use embedded Base Color."
                .into(),
        );
    }
    Ok(scene)
}

pub(crate) fn preview_texture_return(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &ReturnReview,
) -> R<glb::Scene> {
    let scope = staged_return::Scope::new(root, project, project, card, review.revision, source)?;
    let route = scope.load()?;
    let scene = checked_return(&scope, &route, review)?;
    if scope.load()? != route {
        return Err("The production revision changed. Preview the current return again.".into());
    }
    Ok(scene)
}

pub(crate) fn accept_texture_return(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &ReturnReview,
) -> R<Route> {
    let scope = staged_return::Scope::new(root, project, project, card, review.revision, source)?;
    let route = scope.load()?;
    let _guards = scope.lock_for_commit(&route)?;
    checked_return(&scope, &route, review)?;
    if scope.load()? != route {
        return Err("The production revision changed. Preview the current return again.".into());
    }
    if route.return_accepted(review.slot) {
        return Ok(route);
    }
    let mut next = route;
    next.return_approvals
        .insert(review.slot.key(), review.binding.clone());
    next.save(&scope.folder)?;
    Ok(next)
}

pub(crate) fn reject_texture_return(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &ReturnReview,
) -> R<Route> {
    let scope = staged_return::Scope::new(root, project, project, card, review.revision, source)?;
    let route = scope.load()?;
    let _guards = scope.lock_for_commit(&route)?;
    if route.rejectable_return(review.slot).as_ref() != Some(review) {
        return Err(
            "Only a current pending GLB with room for a replacement can be returned.".into(),
        );
    }
    checked_return(&scope, &route, review)?;
    if scope.load()? != route {
        return Err("The production revision changed. Preview the current return again.".into());
    }
    let mut next = route;
    next.return_rejections
        .entry(review.slot.key())
        .or_default()
        .insert(review.binding.version, review.binding.sha256.clone());
    // A pre-review Rust save may already have an assembly built from this
    // pending return. Keep its immutable evidence, not an active stale fit.
    next.invalidate_assembly();
    next.save(&scope.folder)?;
    Ok(next)
}

/// An archive inspection is never a live review, even for identical bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReturnHistory {
    pub slot: Slot,
    pub version: usize,
    revision: u64,
    binding: ReturnBinding,
    root: PathBuf,
    project: String,
    card: String,
}

impl ReturnHistory {
    fn load<'a>(
        &self,
        root: &'a Path,
        project: &'a str,
        card: &'a str,
        source: &'a [String],
    ) -> R<(staged_return::Scope<'a>, Route)> {
        if root != self.root || card != self.card {
            return Err("The selected character changed. Reopen GLB history.".into());
        }
        let scope =
            staged_return::Scope::new(root, project, &self.project, card, self.revision, source)?;
        let route = scope.load()?;
        if route
            .return_history_pin(self.slot, self.version, root, project, card)
            .as_ref()
            != Some(self)
        {
            return Err("This GLB is not in the current group's available history.".into());
        }
        Ok((scope, route))
    }
}

pub(crate) fn preview_return_history(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    pin: &ReturnHistory,
) -> R<glb::Scene> {
    let (scope, route) = pin.load(root, project, card, source)?;
    let a = &route.items[&pin.slot.key()][pin.version];
    let scene = checked_return_bytes(&scope, &route, pin.slot, a)?;
    if scope.load()? != route {
        return Err("Production changed during inspection. Reopen GLB history.".into());
    }
    Ok(scene)
}

pub(crate) fn restore_return_history(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    pin: &ReturnHistory,
) -> R<Route> {
    let (scope, route) = pin.load(root, project, card, source)?;
    let _guards = scope.lock_for_commit(&route)?;
    if !route.can_restore_return(pin.slot) {
        return Err(
            "This slot already has eight immutable revisions or reached its revision limit.".into(),
        );
    }
    let key = pin.slot.key();
    let a = &route.items[&key][pin.version];
    checked_return_bytes(&scope, &route, pin.slot, a)?;
    if scope.load()? != route {
        return Err("Production changed during verification. Reopen GLB history.".into());
    }
    let mut next = route.clone();
    let history = next.items.get_mut(&key).ok_or("Missing return history.")?;
    let version = history.len();
    history.push(a.clone());
    next.return_restores
        .entry(key.clone())
        .or_default()
        .insert(version, pin.version);
    next.return_approvals.remove(&key);
    next.invalidate_assembly();
    next.save(&scope.folder)?;
    Ok(next)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssemblyApproval {
    version: usize,
    model: String,
    preview: String,
    proof: String,
    partition: String,
    inputs: Vec<String>,
}
impl AssemblyApproval {
    fn of(version: usize, a: &Assembly) -> Self {
        Self {
            version,
            model: a.model.sha256.clone(),
            preview: a.preview.sha256.clone(),
            proof: a.proof.sha256.clone(),
            partition: a.partition.clone(),
            inputs: a.inputs.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AssemblyReview {
    root: PathBuf,
    project: String,
    card: String,
    revision: u64,
    exact: AssemblyApproval,
}
impl AssemblyReview {
    fn load<'a>(
        &self,
        root: &'a Path,
        project: &'a str,
        card: &'a str,
        source: &'a [String],
    ) -> R<(staged_return::Scope<'a>, Route)> {
        if root != self.root || card != self.card {
            return Err("The selected character changed. Preview the assembly again.".into());
        }
        let scope =
            staged_return::Scope::new(root, project, &self.project, card, self.revision, source)?;
        let route = scope.load()?;
        if route.assembly_review(root, project, card).as_ref() != Some(self) {
            return Err("The textured assembly changed. Preview it again.".into());
        }
        Ok((scope, route))
    }
}

pub(crate) fn preview_textured_assembly(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &AssemblyReview,
) -> R<glb::Scene> {
    let (scope, route) = review.load(root, project, card, source)?;
    let (a, _) = route.verify_assembly_proof(&scope.folder)?;
    let path = a.preview.path(&scope.folder);
    let file = projects::open_regular_member(
        &scope.folder,
        path.strip_prefix(&scope.folder).map_err(err)?,
    )?;
    let scene = glb::load_sized_verified_stream(path, file, a.preview.bytes, &a.preview.sha256)?;
    if scene.triangles as u64 != a.mapped_faces
        || !scene.parts.iter().any(|p| {
            scene
                .materials
                .get(p.mat)
                .is_some_and(|m| m.albedo.is_some())
        })
    {
        return Err("The assembly preview no longer matches the mapped textured surface.".into());
    }
    if scope.load()? != route {
        return Err("Production changed while inspecting the assembly.".into());
    }
    Ok(scene)
}

fn parse_pivot(value: &Value) -> R<[f64; 3]> {
    let values = value
        .as_array()
        .filter(|v| v.len() == 3)
        .ok_or("Invalid head-fit pivot.")?;
    let mut out = [0.; 3];
    for (x, v) in out.iter_mut().zip(values) {
        *x = v
            .as_f64()
            .filter(|x| x.is_finite() && x.abs() <= 1e9)
            .ok_or("Invalid head-fit pivot.")?;
    }
    Ok(out)
}
fn head_pivot(proof: &Value) -> R<Option<[f64; 3]>> {
    proof
        .get("headFitPivotBlender")
        .map(parse_pivot)
        .transpose()
}

#[derive(Clone, Debug)]
pub(crate) struct HeadFitPreview {
    pivot: glam::DVec3,
    moving: Vec<bool>,
}
impl HeadFitPreview {
    fn new(scene: &glb::Scene, run: &GroupRun, pivot: [f64; 3]) -> R<Self> {
        if scene.bones != 0 {
            return Err("Live head fit needs a static assembly.".into());
        }
        let mut exact: BTreeMap<_, _> = run
            .groups
            .iter()
            .map(|g| (format!("Atelier_{}", g.id), (g.source, None)))
            .collect();
        if exact.get("Atelier_head").is_none_or(|v| v.0 != Part::Head)
            || !exact.values().any(|v| v.0 == Part::Body)
        {
            return Err("Missing exact head and body groups.".into());
        }
        let moving = scene
            .parts
            .iter()
            .map(|p| {
                let (id, name) = p
                    .owner
                    .as_ref()
                    .ok_or("Assembly mesh has no exact node owner.")?;
                let (source, seen) = exact
                    .get_mut(name.as_ref())
                    .ok_or("Assembly mesh node does not match a registered group.")?;
                if seen.replace(*id).is_some_and(|previous| previous != *id) {
                    return Err("Duplicate node for an assembly group.".to_string());
                }
                Ok(*source == Part::Head)
            })
            .collect::<R<Vec<_>>>()?;
        if exact.values().any(|v| v.1.is_none()) {
            return Err("Missing mesh node for an assembly group.".into());
        }
        Ok(Self {
            pivot: pivot.into(),
            moving,
        })
    }

    pub(crate) fn pose(&self, source: &glb::Scene, fit: FitTransform) -> R<glb::Scene> {
        fit.check()?;
        if self.moving.len() != source.parts.len() {
            return Err("Live head fit no longer matches its source.".into());
        }
        let mut scene = source.clone();
        let to_glb = |p: glam::DVec3| glam::DVec3::new(p.x, p.z, -p.y);
        let to_blender = |p: glam::DVec3| glam::DVec3::new(p.x, -p.z, p.y);
        let [x, y, z] = fit.rotation.map(f64::to_radians);
        let rotation = glam::DQuat::from_rotation_z(z)
            * glam::DQuat::from_rotation_y(y)
            * glam::DQuat::from_rotation_x(x);
        let t = glam::DVec3::from_array(fit.translation);
        for (p, moving) in scene.parts.iter_mut().zip(&self.moving) {
            if !moving {
                continue;
            }
            for v in &mut p.verts {
                let point = to_blender(v.pos.as_dvec3());
                v.pos = to_glb(t + self.pivot + rotation * ((point - self.pivot) * fit.scale))
                    .as_vec3();
                v.normal = to_glb(rotation * to_blender(v.normal.as_dvec3())).as_vec3();
                v.tangent = to_glb(rotation * to_blender(v.tangent.truncate().as_dvec3()))
                    .as_vec3()
                    .extend(v.tangent.w);
                if !v.pos.is_finite() {
                    return Err("Live head fit exceeds viewer limits.".into());
                }
            }
        }
        // Keep source framing exactly; source geometry, materials and bytes are never modified.
        Ok(scene)
    }
}

pub(crate) fn open_head_fit_draft(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &AssemblyReview,
) -> R<(glb::Scene, Option<HeadFitPreview>)> {
    let (scope, route) = review.load(root, project, card, source)?;
    let (_, pivot) = route.require_reviewed_assembly(&scope.folder)?;
    let scene = preview_textured_assembly(root, project, card, source, review)?;
    let draft = pivot
        .map(|pivot| {
            HeadFitPreview::new(
                &scene,
                route.group_run().expect("verified group run"),
                pivot,
            )
        })
        .transpose()?;
    Ok((scene, draft))
}

pub(crate) fn save_head_fit(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &AssemblyReview,
    transform: FitTransform,
) -> R<Route> {
    let (scope, route) = review.load(root, project, card, source)?;
    route.fit_head_checked(&scope.folder, transform, || scope.lock_for_commit(&route))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HeadFitMcpRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_assembly_sha256: String,
    translation: [f64; 3],
    rotation_degrees: [f64; 3],
    scale: f64,
}

pub(crate) fn prepare_head_fit(
    root: &Path,
    project: &str,
    req: HeadFitMcpRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let initial = super::rig::RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (source, before) = initial.load()?;
    if before.completed != 9 || !before.assembly_accepted() {
        return Err("Use the active Assembly stage after manually accepting the textured assembly.".into());
    }
    let assembly = before.assembly().ok_or("Missing accepted textured assembly.")?;
    if assembly.model.sha256 != req.expected_assembly_sha256 {
        return Err("Select the exact approved textured assembly SHA-256.".into());
    }
    let scope = staged_return::Scope::new(
        root, project, &req.project_id, &req.id, req.expected_revision, &source,
    )?;
    if scope.load()? != before {
        return Err("The textured assembly or source changed. Read the workflow again.".into());
    }
    let transform = FitTransform {
        translation: req.translation,
        rotation: req.rotation_degrees,
        scale: req.scale,
    };
    let next = before.fit_head_checked(&scope.folder, transform, || scope.lock_for_commit(&before))?;
    let fit = next.fitted().ok_or("The head-fit candidate was not saved.")?;
    Ok(json!({
        "projectId":project,"id":req.id,"status":"pending-review","workflowRevision":next.revision,
        "completed":next.completed,"assemblySha256":assembly.model.sha256,
        "modelSha256":fit.model.sha256,"previewSha256":fit.preview.sha256,"auditSha256":fit.proof.sha256,
        "reviewApproved":false,"stageAdvanced":false
    }))
}

#[cfg(test)]
#[test]
fn scoped_head_fit_does_not_run_on_an_unreviewed_character() {
    let temp = tempfile::tempdir().unwrap();
    let lib = crate::projects::Library::at(temp.path().join("projects"));
    let project = lib.create("Head fit scope").unwrap();
    let catalog = crate::characters::Catalog::default()
        .create(&project.root, "Aster")
        .unwrap();
    let id = catalog.active.unwrap();
    let req = |project_id| HeadFitMcpRequest {
        project_id,
        id: id.clone(),
        expected_revision: 0,
        expected_assembly_sha256: "a".repeat(64),
        translation: [0.03125, 0., 0.],
        rotation_degrees: [0.; 3],
        scale: 1.,
    };
    assert!(prepare_head_fit(
        &project.root, &project.info.id, req("project-anotherScope".into())
    ).unwrap_err().contains("does not match"));
    assert!(prepare_head_fit(
        &project.root, &project.info.id, req(project.info.id.clone())
    ).unwrap_err().contains("manually accepting"));
    assert!(!project.root.join("characters").join(&id).join(INDEX).exists());
}

pub(crate) fn accept_textured_assembly(
    root: &Path,
    project: &str,
    card: &str,
    source: &[String],
    review: &AssemblyReview,
) -> R<Route> {
    let (scope, route) = review.load(root, project, card, source)?;
    let _guards = scope.lock_for_commit(&route)?;
    route.verify_assembly_proof(&scope.folder)?;
    if scope.load()? != route {
        return Err("Production changed while verifying the assembly.".into());
    }
    if route.assembly_accepted() {
        return Ok(route);
    }
    let mut next = route;
    next.assembly.approval = Some(review.exact.clone());
    next.save(&scope.folder)?;
    Ok(next)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AssemblyState {
    assemblies: Vec<Assembly>,
    fits: Vec<Fitted>,
    assembly: Option<usize>,
    fit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval: Option<AssemblyApproval>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assembly {
    pub model: Artifact,
    pub proof: Artifact,
    pub preview: Artifact,
    pub mapped_faces: u64,
    partition: String,
    inputs: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fitted {
    pub model: Artifact,
    pub proof: Artifact,
    pub preview: Artifact,
    assembly: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FitTransform {
    pub translation: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: f64,
}
impl Default for FitTransform {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: [0.; 3],
            scale: 1.,
        }
    }
}
impl FitTransform {
    pub fn parse(raw: &str) -> R<Self> {
        let values = raw
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|x| !x.is_empty())
            .take(8)
            .map(|s| {
                s.parse::<f64>()
                    .map_err(|_| "Use decimal numbers with a period.".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let [x, y, z, rx, ry, rz, scale] = values[..] else {
            return Err("Enter X Y Z, rotation X Y Z, and uniform scale.".into());
        };
        let fit = Self {
            translation: [x, y, z],
            rotation: [rx, ry, rz],
            scale,
        };
        fit.check()?;
        Ok(fit)
    }
    fn check(&self) -> R<()> {
        if self
            .translation
            .iter()
            .all(|n| n.is_finite() && n.abs() <= 10000.)
            && self
                .rotation
                .iter()
                .all(|n| n.is_finite() && n.abs() <= 360.)
            && (0.01..=100.).contains(&self.scale)
        {
            Ok(())
        } else {
            Err("Fit is outside the allowed finite translation, rotation or scale range.".into())
        }
    }
}

fn valid_preview(a: &Artifact) -> bool {
    a.valid(Slot::Return(0))
}
fn part_groups(run: &GroupRun) -> Value {
    json!(
        run.groups
            .iter()
            .map(|g| json!({"key":g.id,"source":g.source}))
            .collect::<Vec<_>>()
    )
}
fn launch(work: &Path, python: &str, request: &str, log: &str) -> R<()> {
    let args = [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "--threads",
        "1",
        "--python-exit-code",
        "2",
        "--python",
        python,
        "--",
        request,
    ]
    .map(std::ffi::OsStr::new);
    run_blender(work, &args, log, Duration::from_secs(300))
}
fn preview(dir: &Path, work: &Path, model: &Artifact, groups: &Value) -> R<(Artifact, [f64; 3])> {
    let input = work.join("preview-input.blend");
    copy_checked(&model.path(dir), &input, model)?;
    let output = work.join("outputs").join("review.glb");
    let report_path = work.join("review.json");
    fs::write(work.join("stage10_preview.py"), PREVIEW).map_err(err)?;
    write_json(
        &work.join("preview-request.json"),
        &json!({"input":input,"hash":model.sha256,"output":output,
        "report":report_path,"groups":groups}),
    )?;
    launch(
        work,
        "stage10_preview.py",
        "preview-request.json",
        "preview.log",
    )?;
    let report = json_read(&report_path, 1 << 20)?;
    if report["inputHash"] != model.sha256
        || report["groupCount"] != groups.as_array().unwrap().len()
        || report["autoexec"] != "disabled"
        || !text(&report, "blenderVersion")?
            .split_whitespace()
            .next()
            .is_some_and(ok_version)
    {
        return Err("Saved BLEND could not be tied to the preview derivative.".into());
    }
    let scene = glb::load_stream(output.clone(), marked(&output)?, None)?;
    if !scene.parts.iter().any(|p| {
        scene
            .materials
            .get(p.mat)
            .is_some_and(|m| m.albedo.is_some())
    }) {
        return Err("Saved assembly preview has no embedded Base Color map.".into());
    }

    if scene.triangles == 0
        || scene.triangles as u64 != report["triangles"].as_u64().unwrap_or(0)
        || report["outputHash"] != digest(&scene.bytes)
    {
        return Err("Preview did not preserve the saved assembly triangle count.".into());
    }
    let sha256 = text(&report, "outputHash")?.to_owned();
    let a = Artifact {
        sha256,
        original: "review.glb".into(),
        extension: "glb".into(),
        bytes: scene.bytes.len() as u64,
        triangles: Some(scene.triangles),
    };
    if !valid_preview(&a) {
        return Err("Invalid assembly preview.".into());
    }
    store_bytes(dir, &a, &scene.bytes)?;
    Ok((
        a,
        head_pivot(&report)?.ok_or("Blender did not provide the head pivot.")?,
    ))
}
fn verify_correspondence(report: &Value, base: &str, run: &GroupRun) -> R<u64> {
    let proven = report["geometryCorrespondenceProven"] == true
        && report["baselineHash"] == base
        && report["rigWeightsActionsPreserved"] == true
        && report["rigCoreBeforeHash"] == report["rigCoreAfterHash"]
        && report["rigCoreBeforeHash"]
            .as_str()
            .is_some_and(valid_digest)
        && report["globalAlignment"]["applied"] == false
        && report["globalAlignment"]["rotationGuessed"] == false;
    let Some(map) = report["groupCorrespondence"].as_object() else {
        return Err("No group correspondence report.".into());
    };
    let tolerance = report["tolerance"]
        .as_f64()
        .filter(|v| *v > 0. && *v <= 0.000025)
        .ok_or("Unexpected correspondence tolerance.")?;
    if !proven
        || map.len() != run.groups.len()
        || !report["maxPositionError"]
            .as_f64()
            .is_some_and(|v| (0.0..=tolerance).contains(&v))
    {
        return Err("The return is not proven to match the saved baseline surfaces.".into());
    }
    let mut total = 0u64;
    for g in &run.groups {
        let info = map.get(&g.id).ok_or("Missing group correspondence.")?;
        let count = info["matchedFaceCount"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("Missing mapped faces.")?;
        if info["baselineFaceCount"] != count
            || info["referenceFaceCount"] != count
            || !info["maxPositionError"]
                .as_f64()
                .is_some_and(|v| (0.0..=tolerance).contains(&v))
            || info["restoredActiveUVName"]
                .as_str()
                .is_none_or(str::is_empty)
        {
            return Err(format!("Incomplete face/UV correspondence for {}.", g.name));
        }
        total = total.checked_add(count).ok_or("Face count overflow.")?;
    }
    if report["mappedFaceCount"] != total {
        return Err("Mismatch in total face coverage.".into());
    }
    Ok(total)
}
fn fit_report_ok(report: &Value, source: &str, transform: FitTransform, run: &GroupRun) -> bool {
    let list = |part: Part| {
        json!(
            run.groups
                .iter()
                .filter(|g| g.source == part)
                .map(|g| format!("Atelier_{}", g.id))
                .collect::<Vec<_>>()
        )
    };
    let matrix = report["headMatrix"].as_array();
    report["schemaVersion"] == 1
        && report["operation"] == "head-fit"
        && report["autoexec"] == "disabled"
        && report["inputHash"] == source
        && report["outputHash"].as_str().is_some_and(valid_digest)
        && [
            "meshGeometryPreserved",
            "materialGraphsPreserved",
            "animationFingerprintPreserved",
            "bodyTransformsPreserved",
            "headGroupTransformVerified",
            "reopenedVerified",
        ]
        .iter()
        .all(|k| report[*k] == true)
        && report["anatomicalFitVerified"] == false
        && report["headObjects"] == list(Part::Head)
        && report["bodyObjects"] == list(Part::Body)
        && report["translation"] == json!(transform.translation)
        && report["rotationDegrees"] == json!(transform.rotation)
        && report["scale"] == json!(transform.scale)
        && matrix.is_some_and(|r| {
            r.len() == 4
                && r.iter().all(|row| {
                    row.as_array().is_some_and(|c| {
                        c.len() == 4 && c.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
                    })
                })
        })
        && report["blenderVersion"]
            .as_str()
            .and_then(|v| v.split_whitespace().next())
            .is_some_and(ok_version)
}

impl Route {
    pub fn assembly(&self) -> Option<&Assembly> {
        self.assembly
            .assembly
            .and_then(|i| self.assembly.assemblies.get(i))
    }
    pub fn fitted(&self) -> Option<&Fitted> {
        self.assembly.fit.and_then(|i| self.assembly.fits.get(i))
    }
    fn input_hashes(&self) -> Option<Vec<String>> {
        let run = self.group_run()?;
        (0..run.groups.len() as u8)
            .map(|i| self.get(Slot::Return(i)).map(|a| a.sha256.clone()))
            .collect()
    }
    fn current_assembly_approval(&self) -> Option<AssemblyApproval> {
        Some(AssemblyApproval::of(
            self.assembly.assembly?,
            self.assembly()?,
        ))
    }
    pub(crate) fn assembly_accepted(&self) -> bool {
        self.assembly
            .approval
            .as_ref()
            .is_some_and(|a| self.current_assembly_approval().as_ref() == Some(a))
    }
    pub(crate) fn assembly_review(
        &self,
        root: &Path,
        project: &str,
        card: &str,
    ) -> Option<AssemblyReview> {
        if self.completed != 9 {
            return None;
        }
        Some(AssemblyReview {
            root: root.to_path_buf(),
            project: project.into(),
            card: card.into(),
            revision: self.revision,
            exact: self.current_assembly_approval()?,
        })
    }
    fn verify_assembly_member(dir: &Path, a: &Artifact) -> R<()> {
        let path = a.path(dir);
        let file = projects::open_regular_member(dir, path.strip_prefix(dir).map_err(err)?)?;
        if file.metadata().map_err(err)?.len() != a.bytes {
            return Err("A saved assembly input changed size.".into());
        }
        let (_, sha) = projects::stream(file, io::sink(), a.bytes)?;
        if sha != a.sha256 {
            return Err("A saved assembly input checksum changed.".into());
        }
        Ok(())
    }
    fn verify_assembly_proof(&self, dir: &Path) -> R<(&Assembly, Option<[f64; 3]>)> {
        let a = self
            .assembly()
            .ok_or("Assemble and inspect the texture returns first.")?;
        self.require_accepted_returns()?;
        let run = self.group_run().ok_or("Missing saved component groups.")?;
        if a.partition != run.manifest.sha256 || self.input_hashes().as_ref() != Some(&a.inputs) {
            return Err(
                "The surface-mapping proof belongs to another assembly or partition.".into(),
            );
        }
        for art in [&a.model, &a.preview, &run.manifest, &run.baseline] {
            Self::verify_assembly_member(dir, art)?;
        }
        for slot in self.stage_slots(9) {
            Self::verify_assembly_member(dir, self.get(slot).ok_or("Missing group return.")?)?;
        }
        let path = a.proof.path(dir);
        let file = projects::open_regular_member(dir, path.strip_prefix(dir).map_err(err)?)?;
        if a.proof.bytes > MAX_REPORT || file.metadata().map_err(err)?.len() != a.proof.bytes {
            return Err("The surface-mapping proof size changed or exceeds its limit.".into());
        }
        let mut bytes = Vec::new();
        file.take(a.proof.bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if !a.proof.matches(&bytes) {
            return Err("Surface-mapping proof checksum mismatch.".into());
        }
        let proof: Value = serde_json::from_slice(&bytes).map_err(err)?;
        let by_group: BTreeMap<_, _> = run.groups.iter().map(|g| &g.id).zip(&a.inputs).collect();
        if proof["schemaVersion"] != 1
            || proof["mode"] != "assemble-returns"
            || proof["ok"] != true
            || proof["autoexec"] != "disabled"
            || !proof["blenderVersion"]
                .as_str()
                .and_then(|v| v.split_whitespace().next())
                .is_some_and(ok_version)
            || proof["outputHash"] != a.model.sha256
            || proof["previewHash"] != a.preview.sha256
            || proof["partitionHash"] != a.partition
            || proof["inputHashes"] != json!(a.inputs)
            || proof["sourceHashes"] != json!(by_group)
            || verify_correspondence(&proof, &run.baseline.sha256, run)? != a.mapped_faces
        {
            return Err(
                "The surface-mapping proof does not match the exact textured assembly.".into(),
            );
        }
        Ok((a, head_pivot(&proof)?))
    }
    fn require_reviewed_assembly(&self, dir: &Path) -> R<(&Assembly, Option<[f64; 3]>)> {
        if !self.assembly_accepted() {
            return Err("Inspect and accept the textured assembly before fitting or confirming head placement.".into());
        }
        self.verify_assembly_proof(dir)
    }
    pub(super) fn invalidate_assembly(&mut self) {
        self.assembly.approval = None;
        self.assembly.assembly = None;
        self.invalidate_fitted();
    }
    pub(super) fn invalidate_fitted(&mut self) {
        self.assembly.fit = None;
    }
    pub(super) fn assembly_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.assembly
            .assemblies
            .iter()
            .flat_map(|a| [&a.model, &a.preview, &a.proof])
            .chain(
                self.assembly
                    .fits
                    .iter()
                    .flat_map(|a| [&a.model, &a.preview, &a.proof]),
            )
    }
    fn return_binding(&self, slot: Slot) -> Option<ReturnBinding> {
        let Slot::Return(index) = slot else {
            return None;
        };
        if self.completed < 9 {
            return None;
        }
        let run = self.group_run()?;
        let group = run.groups.get(index as usize)?;
        let a = self.get(slot)?;
        Some(ReturnBinding {
            version: self.items.get(&slot.key())?.len().checked_sub(1)?,
            sha256: a.sha256.clone(),
            partition: run.manifest.sha256.clone(),
            group: group.id.clone(),
            group_model: group.model.sha256.clone(),
        })
    }

    pub(crate) fn return_history(&self, slot: Slot) -> impl Iterator<Item = (usize, &Artifact)> {
        let key = slot.key();
        let floor = self.floors.get(&key).copied().unwrap_or(0);
        let active = usize::from(self.get(slot).is_some());
        self.items
            .get(&key)
            .filter(|_| matches!(slot, Slot::Return(_)) && self.check_stage(slot).is_ok())
            .into_iter()
            .flat_map(move |versions| {
                versions
                    .iter()
                    .enumerate()
                    .take(versions.len().saturating_sub(active))
                    .skip(floor)
                    .rev()
            })
    }

    pub(crate) fn return_history_pin(
        &self,
        slot: Slot,
        version: usize,
        root: &Path,
        project: &str,
        card: &str,
    ) -> Option<ReturnHistory> {
        let Slot::Return(index) = slot else {
            return None;
        };
        let (_, artifact) = self.return_history(slot).find(|(i, _)| *i == version)?;
        let run = self.group_run()?;
        let group = run.groups.get(index as usize)?;
        Some(ReturnHistory {
            slot,
            version,
            revision: self.revision,
            root: root.to_path_buf(),
            project: project.into(),
            card: card.into(),
            binding: ReturnBinding {
                version,
                sha256: artifact.sha256.clone(),
                partition: run.manifest.sha256.clone(),
                group: group.id.clone(),
                group_model: group.model.sha256.clone(),
            },
        })
    }

    pub(crate) fn can_restore_return(&self, slot: Slot) -> bool {
        self.revision < u64::MAX && self.items.get(&slot.key()).is_some_and(|v| v.len() < 8)
    }

    pub(crate) fn return_review(&self, slot: Slot) -> Option<ReturnReview> {
        self.check_stage(slot).ok()?;
        Some(ReturnReview {
            slot,
            revision: self.revision,
            binding: self.return_binding(slot)?,
        })
    }

    pub(crate) fn return_accepted(&self, slot: Slot) -> bool {
        self.return_approvals
            .get(&slot.key())
            .is_some_and(|saved| self.return_binding(slot).as_ref() == Some(saved))
    }

    pub(crate) fn return_version_rejected(&self, slot: Slot, version: usize) -> bool {
        matches!(slot, Slot::Return(_))
            && !self.return_rejections.is_empty()
            && self
                .return_rejections
                .get(&slot.key())
                .is_some_and(|v| v.contains_key(&version))
    }

    pub(crate) fn rejected_return(&self, slot: Slot) -> Option<&Artifact> {
        let key = slot.key();
        let items = self.items.get(&key)?;
        let version = items.len().checked_sub(1)?;
        (version >= self.floors.get(&key).copied().unwrap_or(0)
            && self.return_version_rejected(slot, version))
        .then(|| &items[version])
    }

    pub(crate) fn rejectable_return(&self, slot: Slot) -> Option<ReturnReview> {
        let review = self.return_review(slot)?;
        (!self.return_accepted(slot) && review.binding.version < 7).then_some(review)
    }

    pub(crate) fn surface_assembly_prepare_pins(&self) -> R<(&str, BTreeMap<String, String>)> {
        if self.completed != 9 || self.assembly().is_some() {
            return Err("Use active Assembly after accepting all returns and before building a candidate.".into());
        }
        self.require_accepted_returns()?;
        let run = self.group_run().ok_or("Missing saved component groups.")?;
        let hashes = self.input_hashes().ok_or("Missing accepted textured GLBs.")?;
        Ok((run.manifest.sha256.as_str(), run.groups.iter().map(|g| g.id.clone())
            .zip(hashes).collect()))
    }

    fn require_accepted_returns(&self) -> R<()> {
        let run = self.group_run().ok_or("Missing saved component groups.")?;
        for (index, group) in run.groups.iter().enumerate() {
            let slot = Slot::Return(index as u8);
            if !self.return_accepted(slot) {
                return Err(format!(
                    "Review and accept {} before building the assembly.",
                    group.name
                ));
            }
        }
        Ok(())
    }

    pub(super) fn validate_assembly(&self) -> R<()> {
        let g = &self.assembly;
        for (key, restored) in &self.return_restores {
            let versions = self.items.get(key).ok_or("Missing restored GLB slot.")?;
            if !matches!(slot_for(key), Some(Slot::Return(_)))
                || restored.is_empty()
                || restored.iter().any(|(&version, &from)| {
                    from >= version
                        || version >= 8
                        || version >= versions.len()
                        || versions[version] != versions[from]
                })
            {
                return Err("Saved GLB restore does not match its exact earlier version.".into());
            }
        }
        for (key, rejected) in &self.return_rejections {
            if !matches!(slot_for(key), Some(Slot::Return(_)))
                || rejected.is_empty()
                || rejected.iter().any(|(&version, sha)| {
                    // Reserve one legal replacement below the immutable history cap.
                    version >= 7
                        || self
                            .items
                            .get(key)
                            .and_then(|items| items.get(version))
                            .is_none_or(|item| &item.sha256 != sha)
                })
            {
                return Err(
                    "A saved texture return rejection does not match a replaceable version.".into(),
                );
            }
        }
        if self
            .return_approvals
            .keys()
            .any(|key| !slot_for(key).is_some_and(|slot| self.return_accepted(slot)))
        {
            return Err(
                "A saved texture return approval does not match its current group version.".into(),
            );
        }
        if g.approval.is_some() && !self.assembly_accepted()
            || g.assemblies.len() > MAX_REVISIONS
            || g.fits.len() > MAX_REVISIONS
            || g.assembly.is_some() && self.assembly().is_none()
            || g.fit.is_some() && self.fitted().is_none()
            || self.completed < 9 && (g.assembly.is_some() || g.fit.is_some())
            || self.completed > 9 && self.fitted().is_none()
        {
            return Err("Invalid assembly revision history.".into());
        }
        let count = self.group_run().map_or(0, |r| r.groups.len());
        for i in 0..48u8 {
            if self.get(Slot::Return(i)).is_some() && (self.completed < 9 || i as usize >= count) {
                return Err("A texture return is outside the current partition.".into());
            }
        }
        for a in &g.assemblies {
            if !artifact_shape(&a.model, "blend")
                || !artifact_shape(&a.proof, "json")
                || !valid_preview(&a.preview)
                || !valid_digest(&a.partition)
                || a.inputs.is_empty()
                || a.inputs.len() > 48
                || a.inputs.iter().any(|h| !valid_digest(h))
                || a.mapped_faces == 0
                || a.preview.triangles.map(|n| n as u64) != Some(a.mapped_faces)
            {
                return Err("Invalid saved textured assembly.".into());
            }
        }
        for a in &g.fits {
            if !artifact_shape(&a.model, "blend")
                || !artifact_shape(&a.proof, "json")
                || !valid_preview(&a.preview)
                || g.assemblies
                    .get(a.assembly)
                    .is_none_or(|b| b.preview.triangles != a.preview.triangles)
            {
                return Err("Invalid saved head-fit revision.".into());
            }
        }
        if let Some(a) = self.assembly()
            && (Some(&a.partition) != self.group_run().map(|r| &r.manifest.sha256)
                || self.input_hashes().as_ref() != Some(&a.inputs))
        {
            return Err("Assembly inputs are no longer current.".into());
        }
        if let Some(a) = self.fitted()
            && Some(a.assembly) != g.assembly
        {
            return Err("Fit belongs to another assembly.".into());
        }
        Ok(())
    }
    pub fn assemble(&self, dir: &Path) -> R<Self> {
        self.assemble_checked(dir, || self.guard(dir))
    }

    pub(in crate::production) fn assemble_checked<G>(
        &self, dir: &Path, lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
        if self.completed != 9 {
            return Err("Open the active Assembly and head fit stage.".into());
        }
        if self.assembly.assemblies.len() >= MAX_REVISIONS {
            return Err("Assembly history is full.".into());
        }
        let run = self.group_run().ok_or("Missing saved component groups.")?;
        let hashes = self
            .input_hashes()
            .ok_or("Import one textured GLB for every named group.")?;
        self.require_accepted_returns()?;
        if hashes
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != hashes.len()
        {
            return Err(
                "Each group must receive its own GLB, not a byte-identical copy of another group."
                    .into(),
            );
        }
        self.verify_partition(dir)?;
        let scratch = tempfile::Builder::new()
            .prefix("aetherflow-assembly-")
            .tempdir()
            .map_err(err)?;
        let work = scratch.path().canonicalize().map_err(err)?;
        let mut inputs = vec![];
        let mut exact = vec![];
        for (i, g) in run.groups.iter().enumerate() {
            let a = self.get(Slot::Return(i as u8)).unwrap();
            let copy = work.join(format!("return-{}.glb", g.id));
            copy_checked(&a.path(dir), &copy, a)?;
            inputs.push(json!({"source":g.id,"path":copy,"hash":a.sha256}));
            exact.push((g.id.as_str(), a.sha256.clone()));
        }
        let base = work.join("baseline.blend");
        copy_checked(&run.baseline.path(dir), &base, &run.baseline)?;
        let request = json!({"mode":"assemble-returns","inputs":inputs,"baseline":base,"baselineHash":run.baseline.sha256,
           "outputDirectory":work.join("outputs"),"report":work.join("report.json"),"tolerance":0.000025,
           "tolerancePolicy":"bounded-conversion-alignment-precision"});
        let report = blender_report(&work, &request, "assemble-returns", &exact)?;
        let faces = verify_correspondence(&report, &run.baseline.sha256, run)?;
        let output = rows(&report, "outputs")?;
        if output.len() != 1 || output[0]["role"] != "assembled-textured-model" {
            return Err("Missing exact assembled BLEND.".into());
        }
        let verified_output = output[0].clone();
        let staged = work.join("assembly-verified");
        fs::create_dir(&staged).map_err(err)?;
        let model = store_output(&staged, &work, &verified_output, "blend")?;
        let (preview, pivot) = preview(&staged, &work, &model, &part_groups(run))?;
        if preview.triangles.map(|n| n as u64) != Some(faces) {
            return Err("Reopened assembly does not match the correspondence face count.".into());
        }
        let mut portable = report;
        portable.as_object_mut().unwrap().remove("outputs");
        portable["outputHash"] = json!(model.sha256);
        portable["previewHash"] = json!(preview.sha256);
        portable["partitionHash"] = json!(run.manifest.sha256);
        portable["headFitPivotBlender"] = json!(pivot);
        let _lock = lock_for_commit()?;
        self.verify_partition(dir)?;
        for slot in self.stage_slots(9) {
            check_artifact(dir, self.get(slot).unwrap())?;
        }
        if store_output(dir, &work, &verified_output, "blend")? != model {
            return Err("Verified assembled BLEND changed before publication.".into());
        }
        let saved_preview = store_output(
            dir, &work,
            &json!({"path":work.join("outputs").join("review.glb"),"hash":preview.sha256}),
            "glb",
        )?;
        if saved_preview.sha256 != preview.sha256 || saved_preview.bytes != preview.bytes {
            return Err("Verified assembled preview changed before publication.".into());
        }
        let proof = store_json(dir, "surface-mapping-report.json", &portable)?;
        let mut next = self.clone();
        next.invalidate_assembly();
        next.assembly.assembly = Some(next.assembly.assemblies.len());
        next.assembly.fit = None;
        next.assembly.assemblies.push(Assembly {
            model,
            proof,
            preview,
            mapped_faces: faces,
            partition: run.manifest.sha256.clone(),
            inputs: hashes,
        });
        next.save(dir)?;
        Ok(next)
    }
    #[cfg(test)]
    pub fn fit_head(&self, dir: &Path, transform: FitTransform) -> R<Self> {
        self.fit_head_checked(dir, transform, || self.guard(dir))
    }

    fn fit_head_checked<G>(
        &self,
        dir: &Path,
        transform: FitTransform,
        lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
        transform.check()?;
        if self.completed != 9 {
            return Err("Open the active Assembly and head fit stage.".into());
        }
        if self.assembly.fits.len() >= MAX_REVISIONS {
            return Err("Head-fit history is full.".into());
        }
        let run = self.group_run().ok_or("Missing saved component groups.")?;
        let preflight = self.guard(dir)?;
        let (source, expected_pivot) = self.require_reviewed_assembly(dir)?;
        drop(preflight);
        let scratch = tempfile::Builder::new()
            .prefix("aetherflow-fit-")
            .tempdir()
            .map_err(err)?;
        let work = scratch.path().canonicalize().map_err(err)?;
        blender_version(&work)?;
        let groups = part_groups(run);
        for (name, content) in [
            ("fit_head.py", FIT),
            ("group_contract.py", CONTRACT),
            ("validate_workflow.py", VALIDATE),
            ("preservation_fingerprint.py", FINGERPRINT),
        ] {
            fs::write(work.join(name), content).map_err(err)?;
        }
        let input = work.join("assembly-input.blend");
        let output = work.join("outputs").join("fitted-assembly.blend");
        let report_path = work.join("fit-report.json");
        copy_checked(&source.model.path(dir), &input, &source.model)?;
        write_json(
            &work.join("request.json"),
            &json!({"input":input,"inputHash":source.model.sha256,
            "output":output,"report":report_path,"groups":groups,
            "translation":transform.translation,"rotationDegrees":transform.rotation,"scale":transform.scale}),
        )?;
        let status = launch(&work, "fit_head.py", "request.json", "fit.log");
        let report = match json_read(&report_path, 1 << 20) {
            Ok(r) => r,
            Err(e) => {
                status?;
                return Err(format!("Blender did not provide a head-fit report: {e}"));
            }
        };
        if let Some(e) = report["error"].as_str() {
            return Err(format!("Blender rejected the head fit: {e}"));
        }
        status?;
        if !fit_report_ok(&report, &source.model.sha256, transform, run) {
            return Err("Head-fit verification did not match the registered assembly or the requested transform.".into());
        }
        if let Some(expected) = expected_pivot {
            let saved = parse_pivot(&report["pivot"])?;
            if saved
                .into_iter()
                .zip(expected)
                .any(|(a, b)| (a - b).abs() > 2e-5 * b.abs().max(1.))
            {
                return Err(
                    "Saved Blender fit pivot differs from the verified draft pivot.".into(),
                );
            }
        }
        // A slow worker and its derivative must not hold the project/catalog
        // lock. Independently validate both only in scratch before publication.
        let staged = work.join("head-fit-verified");
        fs::create_dir(&staged).map_err(err)?;
        let output_pin = json!({"path":output,"hash":report["outputHash"]});
        let model = store_output(&staged, &work, &output_pin, "blend")?;
        let (preview, _) = preview(&staged, &work, &model, &groups)?;
        if preview.triangles != source.preview.triangles {
            return Err("Fitted preview changed surface counts.".into());
        }
        let mut report = report;
        report["surfaceMappingReportHash"] = json!(source.proof.sha256);
        report["previewHash"] = json!(preview.sha256);
        let _lock = lock_for_commit()?;
        self.require_reviewed_assembly(dir)?;
        if store_output(dir, &work, &output_pin, "blend")? != model {
            return Err("Verified fitted BLEND changed before publication.".into());
        }
        let saved_preview = store_output(
            dir, &work,
            &json!({"path":work.join("outputs").join("review.glb"),"hash":preview.sha256}),
            "glb",
        )?;
        if saved_preview.sha256 != preview.sha256 || saved_preview.bytes != preview.bytes {
            return Err("Verified fitted preview changed before publication.".into());
        }
        let proof = store_json(dir, "head-fit-report.json", &report)?;
        let mut next = self.clone();
        next.assembly.fit = Some(next.assembly.fits.len());
        next.assembly.fits.push(Fitted {
            model,
            proof,
            preview,
            assembly: self.assembly.assembly.unwrap(),
        });
        self.require_reviewed_assembly(dir)?;
        next.save(dir)?;
        Ok(next)
    }
    pub(super) fn verify_fitted(&self, dir: &Path) -> R<()> {
        if self.completed == 9 {
            self.require_reviewed_assembly(dir)?;
        }
        let source = self.assembly().ok_or("No verified texture assembly.")?;
        let fit = self
            .fitted()
            .ok_or("Create a verified head-fit candidate first.")?;
        self.verify_partition(dir)?;
        for slot in self.stage_slots(9) {
            check_artifact(dir, self.get(slot).ok_or("Missing group return.")?)?;
        }
        for a in [
            &source.model,
            &source.proof,
            &source.preview,
            &fit.model,
            &fit.proof,
            &fit.preview,
        ] {
            check_artifact(dir, a)?;
        }
        Ok(())
    }
    pub fn export_assembly_evidence(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        let source = self.assembly().ok_or("No verified texture assembly.")?;
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        let bundle = tempfile::Builder::new()
            .prefix("Character-Assembly-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut artifacts = vec![
            ("assembled.blend", &source.model),
            ("surface-mapping-report.json", &source.proof),
        ];
        if let Some(fit) = self.fitted() {
            artifacts.extend([
                ("fitted-assembly.blend", &fit.model),
                ("head-fit-report.json", &fit.proof),
            ]);
        }
        let mut records = vec![];
        for (name, item) in artifacts {
            copy_checked(&item.path(dir), &bundle.path().join(name), item)?;
            records.push(json!({"path":name,"sha256":item.sha256,"bytes":item.bytes}));
        }
        write_json(
            &bundle.path().join("manifest.json"),
            &json!({"files":records,"approved":self.completed>9,"format":1}),
        )?;
        sync_dir(bundle.path());
        let path = bundle.keep();
        sync_dir(&target);
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn live_fit_keeps_body_and_camera_and_uses_authentic_pivot_with_shared_material() {
        use glam::{Vec2, Vec3, Vec4};
        use std::sync::Arc;
        let entry = json!({"sha256":"a".repeat(64),"bytes":12,"extension":"json","original":"fixture.json","triangles":null});
        let groups = [("head","head"),("hair","head"),("upper_body","body"),("lower_body","body")]
            .map(|(id,source)| json!({"id":id,"name":id,"source":source,"components":1,"swatch":[1,2,3],"model":entry,"front":entry,"back":entry}));
        let run: GroupRun =
            serde_json::from_value(json!({"inventory":0,"baseline":entry,"manifest":entry,
                "overview":vec![entry.clone();4], "groups":groups
            }))
            .unwrap();
        let k = std::f32::consts::FRAC_1_SQRT_2;
        let part = |id: usize, name: &str, offset| glb::Primitive {
            owner: Some((id, Arc::from(name))),
            mat: 0,
            tris: vec![[0, 1, 2]],
            verts: [
                Vec3::ZERO,
                Vec3::new(2. * k, 0., -2. * k),
                Vec3::new(-k, 0., -k),
            ]
            .map(|pos| glb::Vertex {
                pos: pos + offset,
                normal: Vec3::Y,
                tangent: Vec4::new(1., 0., 0., -1.),
                uv: Vec2::ONE,
                color: Vec4::ONE,
            })
            .to_vec(),
        };
        let source = glb::Scene {
            name: "static test".into(),
            parts: vec![
                part(1, "Atelier_head", Vec3::ZERO),
                part(2, "Atelier_hair", Vec3::Y),
                part(3, "Atelier_upper_body", -Vec3::Y),
                part(4, "Atelier_lower_body", -Vec3::Y * 2.),
            ],
            materials: vec![],
            images: vec![],
            image_keys: vec![],
            nodes: vec![],
            triangles: 4,
            bones: 0,
            min: Vec3::splat(-3.),
            max: Vec3::splat(3.),
            bytes: Arc::new(vec![1, 2, 3]),
        };
        let k = std::f64::consts::FRAC_1_SQRT_2;
        let pivot = [k / 2., k * 1.5, 0.];
        let plan = HeadFitPreview::new(&source, &run, pivot).unwrap();
        let transform = FitTransform {
            translation: [0.02, -0.03, 0.04],
            rotation: [20., -30., 37.],
            scale: 1.2,
        };
        let posed = plan.pose(&source, transform).unwrap();
        let moved = posed.parts[0].verts[0].pos;
        // Independent numerical reference from sequential Blender Rx, Ry, Rz.
        assert!(
            (moved - Vec3::new(0.9737381, -0.5491307, 0.014664336)).length() < 2e-6,
            "{moved}"
        );
        assert_eq!(posed.parts[2].verts[0].pos, source.parts[2].verts[0].pos);
        assert_eq!(posed.parts[3].verts[1].pos, source.parts[3].verts[1].pos);
        assert_ne!(posed.parts[1].verts[0].pos, source.parts[1].verts[0].pos);
        assert_eq!(posed.parts[0].verts[0].tangent.w, -1.);
        assert_eq!(posed.parts[0].verts[0].uv, Vec2::ONE);
        assert_eq!((posed.min, posed.max), (source.min, source.max));
        assert!(Arc::ptr_eq(&source.bytes, &posed.bytes));
        assert_eq!(
            plan.pose(&source, transform).unwrap().parts[0].verts[0].pos,
            moved
        );
        assert_eq!(
            plan.pose(&source, FitTransform::default()).unwrap().parts[0].verts[0].pos,
            source.parts[0].verts[0].pos
        );
        let wrong = HeadFitPreview::new(&source, &run, [k / 2., k, 0.])
            .unwrap()
            .pose(&source, transform)
            .unwrap();
        assert!((wrong.parts[0].verts[0].pos - moved).length() > 0.1);
        let mut broken = source.clone();
        broken.parts[1].owner = Some((2, Arc::from("Atelier_head")));
        assert!(HeadFitPreview::new(&broken, &run, pivot).is_err());
    }

    use super::*;
    #[test]
    fn fit_entry_only_accepts_bounded_translation_rotation_and_positive_uniform_scale() {
        let v = FitTransform::parse("0.12, -0.02, 0, 0 90 -45 1.05").unwrap();
        assert_eq!(v.translation, [0.12, -0.02, 0.]);
        assert_eq!(v.rotation, [0., 90., -45.]);
        assert_eq!(v.scale, 1.05);
        for bad in [
            "0 0 0 0 0 0",
            "0 0 0 0 0 0 1 5",
            "0 0 0 0 0 0 0",
            "nan 0 0 0 0 0 1",
            "0 0 0 0 inf 0 1",
            "0 0 0 361 0 0 1",
        ] {
            assert!(FitTransform::parse(bad).is_err(), "{bad}");
        }
    }
}
