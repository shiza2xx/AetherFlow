//! Bridge to the bundled, audited Electron Blender helper. Only GLB source
//! copies and bounded JSON assignments enter the subprocess. No external
//! scripts, package installs, or approval are provided by the runner.
use super::*;
mod handoff_inspect;
pub(crate) use handoff_inspect::{
    TextureArchivePreparation, TextureDeliveryBatch, export_texture_group, export_texture_group_batch, prepare_texture_archive,
    HandoffInspection, HandoffPreparation, inspect_handoff, prepare_handoff,
};
pub(super) use handoff_inspect::texture_binding;
mod list;
pub(crate) use list::{ComponentList, list_components};
mod texture_return;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub(crate) use texture_return::{
    TextureReturnBatch, TextureReturnStaging, stage_texture_return, stage_texture_return_batch, texture_return_staging,
};

pub(super) const MAX_REPORT: u64 = 128 * 1024 * 1024;
const MAX_COMPONENTS: usize = 8192;
const MAX_RUNS: usize = 8;
pub(super) const HELPER: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/guided_surface_tools.py"
);
pub(super) const CONTRACT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/group_contract.py"
);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GroupState {
    inventory: Vec<Inventory>,
    runs: Vec<GroupRun>,
    inventory_current: Option<usize>,
    run_current: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    sources: [String; 2],
    count: usize,
    model: Artifact,
    report: Artifact,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub source: Part,
    pub components: usize,
    pub swatch: [u8; 3],
    pub model: Artifact,
    pub front: Artifact,
    pub back: Artifact,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupRun {
    inventory: usize,
    pub baseline: Artifact,
    pub manifest: Artifact,
    pub groups: Vec<Group>,
    pub overview: [Artifact; 4],
}
/// Exact immutable group selection. The preview is disposable and never
/// becomes a new Production artifact or increments the route revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupPreview {
    pub phase: usize,
    pub index: usize,
    pub group_id: String,
    pub model_sha256: String,
    revision: u64,
    partition: String,
}
impl Route {
    pub(crate) fn group_preview_pin(&self, phase: usize, index: usize) -> Option<GroupPreview> {
        if !matches!(phase,7|8) || self.completed<phase { return None; }
        let run=self.group_run()?;
        let group=run.groups.get(index)?;
        if group.model.extension!="fbx" || !valid_digest(&group.model.sha256) {return None;}
        Some(GroupPreview {phase,index,group_id:group.id.clone(),model_sha256:group.model.sha256.clone(),
            revision:self.revision,partition:run.manifest.sha256.clone()})
    }
}

pub(crate) fn preview_group_model(root:&Path,project:&str,card:&str,source:&[String],pin:&GroupPreview)
    ->R<glb::Scene>{
    let scope=staged_return::Scope::new(root,project,project,card,pin.revision,source)?;
    let route=scope.load()?;
    if route.group_preview_pin(pin.phase,pin.index).as_ref()!=Some(pin) {
        return Err("The selected group changed. Reopen the partition.".into());
    }
    route.verify_partition(&scope.folder)?;
    let group=&route.group_run().ok_or("Missing partition.")?.groups[pin.index];
    let path=group.model.path(&scope.folder);
    let relative=path.strip_prefix(root).map_err(err)?;
    let snapshot=mesh_fbx::FbxSourceSnapshot::from_inbox(root,relative,mesh_fbx::STATIC_FBX_BYTES,&pin.model_sha256)?;
    if snapshot.original.bytes!=group.model.bytes {return Err("Saved group model size changed.".into());}
    let mut scene=snapshot.scene()?;
    route.verify_partition(&scope.folder)?;
    if scope.load()?!=route {return Err("The production revision changed during group inspection.".into());}
    scene.name=group.name.clone();
    Ok(scene)
}

impl GroupRun {
    fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.baseline, &self.manifest]
            .into_iter()
            .chain(&self.overview)
            .chain(
                self.groups
                    .iter()
                    .flat_map(|g| [&g.model, &g.front, &g.back]),
            )
    }
}

fn group_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && ![
            "body",
            "assembled",
            "rig",
            "constructor",
            "prototype",
            "con",
            "prn",
            "aux",
            "nul",
        ]
        .contains(&s)
        && !(s.len() == 4
            && (s.starts_with("com") || s.starts_with("lpt"))
            && matches!(s.as_bytes()[3], b'1'..=b'9'))
}
pub(super) fn artifact_shape(a: &Artifact, ext: &str) -> bool {
    a.extension == ext
        && valid_digest(&a.sha256)
        && !a.original.is_empty()
        && a.original.len() <= 160
        && !a.original.chars().any(char::is_control)
        && a.triangles.is_none()
        && (1..=if ext == "json" {
            MAX_REPORT
        } else if ext == "png" {
            MAX_IMAGE
        } else {
            MAX_MODEL
        })
            .contains(&a.bytes)
}
fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 120 && !s.chars().any(char::is_control)
}
pub(super) fn dir_for_export(path: &Path) -> R<PathBuf> {
    let canonical = path.canonicalize().map_err(err)?;
    if !path.is_absolute() || !canonical.is_dir() || crate::projects::reserved_storage(&canonical) {
        return Err("Choose an existing folder outside the project or backup.".into());
    }
    Ok(canonical)
}
pub(super) fn json_read(path: &Path, limit: u64) -> R<Value> {
    let file = marked(path)?;
    if file.metadata().map_err(err)?.len() > limit {
        return Err("Grouping JSON is too large.".into());
    }
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes).map_err(err)?;
    if bytes.len() as u64 > limit {
        return Err("Grouping JSON is too large.".into());
    }
    serde_json::from_slice(&bytes).map_err(err)
}
pub(super) fn text<'a>(v: &'a Value, key: &str) -> R<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| format!("Missing {key} in grouping report."))
}
pub(super) fn rows<'a>(v: &'a Value, key: &str) -> R<&'a [Value]> {
    v[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("Missing {key} in grouping report."))
}

pub(super) fn copy_checked(from: &Path, to: &Path, a: &Artifact) -> R<()> {
    let mut input = marked(from)?;
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(to)
        .map_err(err)?;
    if io::copy(&mut input, &mut output).map_err(err)? != a.bytes {
        return Err("Copy size mismatch.".into());
    }
    output.sync_all().map_err(err)?;
    let mut h = Sha256::new();
    if io::copy(&mut marked(to)?, &mut h).map_err(err)? != a.bytes
        || format!("{:x}", h.finalize()) != a.sha256
    {
        return Err("Copy digest mismatch.".into());
    }
    Ok(())
}
pub(super) fn write_json(path: &Path, value: &Value) -> R<()> {
    let out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(err)?;
    serde_json::to_writer_pretty(&out, value).map_err(err)?;
    out.sync_all().map_err(err)
}
pub(super) fn run_blender(
    work: &Path,
    args: &[&std::ffi::OsStr],
    log: &str,
    timeout: Duration,
) -> R<()> {
    run_blender_observed(work, args, log, timeout, None, None)
}

// Observer receives neither an OS pid nor command control. It runs only after
// this exact child is successfully spawned and can veto publication.
pub(super) fn run_blender_observed(
    work: &Path,
    args: &[&std::ffi::OsStr],
    log: &str,
    timeout: Duration,
    spawned: Option<&mut dyn FnMut() -> R<()>>,
    control: Option<&super::blender_job_control::ExportControl>,
) -> R<()> {
    if let Some(control)=control {control.check()?;}
    let exe = match std::env::var_os("AETHERFLOW_BLENDER") {
        Some(exe) if Path::new(&exe).is_absolute() => exe,
        Some(_) => return Err("AETHERFLOW_BLENDER must be the full path to Blender 5.3.".into()),
        None => "blender".into(),
    };
    run_blender_executable(&exe, work, args, log, timeout, spawned, control)
}

fn run_blender_executable(
    exe: &std::ffi::OsStr,
    work: &Path,
    args: &[&std::ffi::OsStr],
    log: &str,
    timeout: Duration,
    spawned: Option<&mut dyn FnMut() -> R<()>>,
    control: Option<&super::blender_job_control::ExportControl>,
) -> R<()> {
    if let Some(control)=control {control.check()?;}
    let log_file = File::create(work.join(log)).map_err(err)?;
    let mut command = Command::new(exe);
    command
        .current_dir(work)
        .args(args)
        .stdin(Stdio::null())
        .stdout(log_file.try_clone().map_err(err)?)
        .stderr(log_file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(|e| {
        format!("Could not start Blender 5.3: {e}. Set AETHERFLOW_BLENDER to its executable.")
    })?;
    let start = Instant::now();
    if let Some(spawned) = spawned && let Err(error) = spawned() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    loop {
        if let Some(control)=control && let Err(error)=control.check(){
            let _=child.kill();
            child.wait().map_err(err)?;
            return Err(error);
        }
        if let Some(status) = child.try_wait().map_err(err)? {
            if status.success() {
                return Ok(());
            }
            return Err(format!("Blender stopped with {status}."));
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Blender exceeded the local operation time limit.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
pub(super) fn ok_version(v: &str) -> bool {
    v == "5.3" || v.starts_with("5.3.") || v.starts_with("5.3-")
}
pub(super) fn blender_version(work: &Path) -> R<()> {
    let version_args = ["--version".as_ref()];
    run_blender(work, &version_args, "version.log", Duration::from_secs(15))?;
    read_blender_version(work)
}

/// Probe the same already-resolved executable that an explicit editor action
/// will launch, not a second PATH lookup in the editable folder.
pub(super) fn blender_version_at(exe: &Path, work: &Path) -> R<()> {
    run_blender_executable(
        exe.as_os_str(),
        work,
        &["--version".as_ref()],
        "version.log",
        Duration::from_secs(15),
        None,
        None,
    )?;
    read_blender_version(work)
}

fn read_blender_version(work: &Path) -> R<()> {
    let mut version = String::new();
    marked(&work.join("version.log"))?
        .take(4096)
        .read_to_string(&mut version)
        .map_err(err)?;
    if !version
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("Blender "))
        .and_then(|s| s.split_whitespace().next())
        .is_some_and(ok_version)
    {
        return Err(
            "Component operations require Blender 5.3. Set AETHERFLOW_BLENDER to its executable."
                .into(),
        );
    }
    Ok(())
}
pub(super) fn blender_report(
    work: &Path,
    config: &Value,
    mode: &str,
    inputs: &[(&str, String)],
) -> R<Value> {
    blender_version(work)?;
    fs::write(work.join("guided_surface_tools.py"), HELPER).map_err(err)?;
    fs::write(work.join("group_contract.py"), CONTRACT).map_err(err)?;
    if matches!(mode, "assemble-returns" | "restore-rig-materials") {
        fs::write(work.join("preservation_fingerprint.py"),include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py")).map_err(err)?;
    }
    write_json(&work.join("request.json"), config)?;
    let args = [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "--threads",
        "1",
        "--python-exit-code",
        "2",
        "--python",
        "guided_surface_tools.py",
        "--",
        "request.json",
    ]
    .map(std::ffi::OsStr::new);
    let status = run_blender(work, &args, "runner.log", Duration::from_secs(300));
    let report = match json_read(&work.join("report.json"), MAX_REPORT) {
        Ok(r) => r,
        Err(e) => {
            status?;
            return Err(format!("Blender did not return a readable report: {e}"));
        }
    };
    if report["ok"] != true {
        let failure = &report["failure"];
        let message = failure["message"]
            .as_str()
            .unwrap_or("Blender rejected the surface operation.");
        if let Some(group) = failure["group"].as_str().filter(|s| group_id(s)) {
            return Err(format!("{group}: {message}"));
        }
        return Err(message.to_owned());
    }
    status?;
    if report["schemaVersion"] != 1
        || report["mode"] != mode
        || report["autoexec"] != "disabled"
        || report["inputHashes"] != json!(inputs.iter().map(|(_, h)| h).collect::<Vec<_>>())
        || report["sourceHashes"] != json!(inputs.iter().cloned().collect::<BTreeMap<_, _>>())
        || !report["blenderVersion"]
            .as_str()
            .and_then(|s| s.split_whitespace().next())
            .is_some_and(ok_version)
    {
        return Err("Blender report does not match the current split inputs.".into());
    }
    Ok(report)
}

pub(super) fn store_output(dir: &Path, work: &Path, output: &Value, ext: &str) -> R<Artifact> {
    let path = PathBuf::from(text(output, "path")?);
    let verified = path.canonicalize().map_err(err)?;
    if !verified.starts_with(work.join("outputs")) || !path.extension().is_some_and(|s| s == ext) {
        return Err("Unexpected path in Blender output.".into());
    }
    let a = Artifact {
        sha256: text(output, "hash")?.to_owned(),
        original: path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Missing result filename.")?
            .to_owned(),
        extension: ext.into(),
        bytes: marked(&path)?.metadata().map_err(err)?.len(),
        triangles: None,
    };
    if !artifact_shape(&a, ext) {
        return Err("Malformed Blender output.".into());
    }
    let output_dir = owned_dir(&dir.join(FILES), true)?;
    let target = a.path(dir);
    if fs::symlink_metadata(&target).is_ok() {
        check_artifact(dir, &a)?;
    } else {
        let staging = tempfile::Builder::new()
            .prefix("surface-")
            .tempdir_in(&output_dir)
            .map_err(err)?;
        let file = staging.path().join("copy");
        copy_checked(&path, &file, &a)?;
        fs::rename(file, target).map_err(err)?;
        sync_dir(&output_dir);
    }
    Ok(a)
}
pub(super) fn store_json(dir: &Path, name: &str, v: &Value) -> R<Artifact> {
    let bytes = serde_json::to_vec_pretty(v).map_err(err)?;
    let a = Artifact {
        original: name.to_owned(),
        extension: "json".into(),
        bytes: bytes.len() as u64,
        sha256: digest(&bytes),
        triangles: None,
    };
    if !artifact_shape(&a, "json") {
        return Err("Grouping report exceeds the storage limit.".into());
    }
    store_bytes(dir, &a, &bytes)?;
    Ok(a)
}

fn component_map<'a>(inv: &'a [Value], source: &[String; 2]) -> R<BTreeMap<&'a str, &'a str>> {
    let mut items = BTreeMap::new();
    for row in inv {
        let id = text(row, "componentId")?;
        let part = text(row, "source")?;
        let input = match part {
            "head" => 0,
            "body" => 1,
            _ => return Err("Unknown component origin.".into()),
        };
        if id.len() != 24
            || !id
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || row["sourceHash"] != source[input]
            || row["vertexCount"].as_u64().unwrap_or(0) < 3
            || row["faceCount"].as_u64().unwrap_or(0) < 1
            || items.insert(id, part).is_some()
        {
            return Err("Component inventory is ambiguous or invalid.".into());
        }
    }
    if items.is_empty() || items.len() > MAX_COMPONENTS {
        return Err("Component count outside supported bounds.".into());
    }
    Ok(items)
}
#[derive(Default)]
struct Partition<'a> {
    members: BTreeMap<&'a str, BTreeSet<&'a str>>,
    names: BTreeMap<&'a str, &'a str>,
    sources: BTreeMap<&'a str, &'a str>,
}
impl<'a> Partition<'a> {
    fn read(value: &'a Value, components: &BTreeMap<&'a str, &'a str>) -> R<Self> {
        let mut p = Self::default();
        let mut seen = BTreeSet::new();
        const BASE: [&str; 5] = ["head", "hair", "upper_body", "lower_body", "accessories"];
        for row in rows(value, "assignments")? {
            let id = text(row, "componentId")?;
            let group = text(row, "group")?;
            let source = *components
                .get(id)
                .ok_or("Assignment references an unknown component.")?;
            if !group_id(group) || !seen.insert(id) {
                return Err("Every component needs exactly one valid group ID.".into());
            }
            if (matches!(group, "head" | "hair") && source != "head")
                || (matches!(group, "upper_body" | "lower_body") && source != "body")
                || p.sources.insert(group, source).is_some_and(|s| s != source)
            {
                return Err("One texture group cannot mix head and body source frames.".into());
            }
            p.members.entry(group).or_default().insert(id);
        }
        if seen.len() != components.len()
            || p.members.len() > 48
            || !["head", "upper_body", "lower_body"]
                .iter()
                .all(|k| p.members.contains_key(k))
        {
            return Err(
                "Cover every component exactly once; head, upper_body and lower_body are required."
                    .into(),
            );
        }
        for row in rows(value, "groupDefinitions")? {
            let id = text(row, "key")?;
            let name = text(row, "name")?;
            if !label(name)
                || !p.members.contains_key(id)
                || p.names.insert(id, name.trim()).is_some()
            {
                return Err("Custom group names must be nonempty and unique by ID.".into());
            }
        }
        if p.members
            .keys()
            .any(|k| !BASE.contains(k) && !p.names.contains_key(k))
        {
            return Err("Give every custom group a display name.".into());
        }
        Ok(p)
    }
}

fn swatch(report: &Value, id: &str) -> R<[u8; 3]> {
    let entry = rows(report, "partitionLegend")?
        .iter()
        .find(|r| r["key"] == id)
        .ok_or("Missing group swatch.")?;
    let colors = rows(entry, "color")?;
    if colors.len() != 4 {
        return Err("Invalid group swatch.".into());
    }
    let mut result = [0; 3];
    for (dst, src) in result.iter_mut().zip(colors) {
        let v = src
            .as_f64()
            .filter(|v| (0.0..=1.0).contains(v))
            .ok_or("Invalid group color.")?;
        // Blender's flat preview uses a display transform; this is a hue key,
        // not an attempt to sample its display color.
        *dst = (v * 255.).round() as u8;
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CharacterSurfaceRun {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_segmented: Option<SegmentedPins>,
    mode: CharacterSurfaceMode,
    expected_inventory_sha256: Option<String>,
    assignments: Option<Vec<ExactAssignment>>,
    group_definitions: Option<Vec<ExactGroupDefinition>>,
    expected_partition_sha256: Option<String>,
    expected_returns: Option<Vec<ExactAssemblyReturn>>,
    expected_fit_sha256: Option<String>,
    expected_rig_return_sha256: Option<String>,
    expected_handoff_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExactAssemblyReturn {
    group: String,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SegmentedPins {
    head: String,
    body: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExactAssignment {
    component_id: String,
    group: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExactGroupDefinition {
    key: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum CharacterSurfaceMode {
    Inventory,
    PrepareGroups,
    AssembleReturns,
    RigSource,
    RestoreRigMaterials,
}

pub(crate) fn run_character_surface(
    root: &Path,
    session: &str,
    req: CharacterSurfaceRun,
) -> R<Value> {
    if req.project_id != session {
        return Err("The requested project does not match this session.".into());
    }
    let initial = super::rig::RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (source, before) = initial.load()?;
    if matches!(req.mode, CharacterSurfaceMode::RestoreRigMaterials) {
        if req.expected_segmented.is_some() || req.expected_inventory_sha256.is_some()
            || req.assignments.is_some() || req.group_definitions.is_some()
            || req.expected_partition_sha256.is_some() || req.expected_returns.is_some()
            || req.expected_fit_sha256.is_some()
        {
            return Err("Restoration takes the exact filed FBX and handoff, not earlier-stage inputs.".into());
        }
        let fbx = before.staged_rig_fbx()
            .filter(|_| before.completed == 12 && before.returned_rig().is_none())
            .ok_or("Use the active returned-rig stage with the filed FBX before auditing it.")?;
        let handoff = before.rig_handoff_receipt().ok_or("Missing the exact manual rig handoff receipt.")?;
        if req.expected_rig_return_sha256.as_deref() != Some(fbx.sha256.as_str()) {
            return Err("Select the exact filed returned FBX SHA-256.".into());
        }
        if req.expected_handoff_sha256.as_deref() != Some(handoff.sha256.as_str()) {
            return Err("Select the exact manual rig handoff SHA-256.".into());
        }
        let next = super::restore_rig_return(
            root, session, &req.id, req.expected_revision, &source, &fbx.sha256,
        )?;
        let saved = next.rig_restoration().ok_or("The material restoration was not saved.")?;
        let after = super::rig::RigMcpScope::new(root, session, &req.id, next.revision)?;
        let model_stamp = after.verify(&saved.model, io::sink(), "restored rig BLEND")?;
        let proof_stamp = after.verify(&saved.proof, io::sink(), "rig material mapping report")?;
        after.recheck(&source, &next, &[(&saved.model, model_stamp), (&saved.proof, proof_stamp)])?;
        return Ok(json!({
            "projectId":session,"id":req.id,"mode":"restore-rig-materials",
            "workflowRevision":next.revision,"completed":next.completed,
            "returnedFbxSha256":fbx.sha256,"handoffSha256":handoff.sha256,
            "restoredBlendSha256":saved.model.sha256,"mappingSha256":saved.proof.sha256,
            "reused":next.revision==before.revision,"auditCompleted":false,"approved":false,"stageAdvanced":false,
        }));
    }
    if req.expected_rig_return_sha256.is_some() || req.expected_handoff_sha256.is_some() {
        return Err("Only restore-rig-materials takes a filed FBX or handoff pin.".into());
    }
    if matches!(req.mode, CharacterSurfaceMode::RigSource) {
        if req.expected_segmented.is_some() || req.expected_inventory_sha256.is_some()
            || req.assignments.is_some() || req.group_definitions.is_some()
            || req.expected_partition_sha256.is_some() || req.expected_returns.is_some()
        {
            return Err("Rig source takes an approved head-fit pin, not inventory or assembly inputs.".into());
        }
        let fit = before.fitted().filter(|_| before.completed == 10)
            .ok_or("Manually approve the fitted assembly before preparing a rig source.")?;
        if req.expected_fit_sha256.as_deref() != Some(fit.model.sha256.as_str()) {
            return Err("Select the exact approved head-fit BLEND SHA-256.".into());
        }
        let scope = super::staged_return::Scope::new(
            root, session, &req.project_id, &req.id, req.expected_revision, &source,
        )?;
        if scope.load()? != before {
            return Err("The approved head fit changed. Read the workflow again.".into());
        }
        let next = before.prepare_rig_source_checked(&scope.folder, || scope.lock_for_commit(&before))?;
        let source = next.rig_source().ok_or("The mesh-only rig source was not saved.")?;
        Ok(json!({
            "projectId":session,"id":req.id,"mode":"rig-source","workflowRevision":next.revision,
            "completed":next.completed,"stageAdvanced":true,"fitSha256":fit.model.sha256,
            "fbxSha256":source.mesh.sha256,"baselineSha256":source.baseline.sha256,
            "geometryAuditSha256":source.geometry.sha256,"surfaceBaselineSha256":source.surface.sha256,
            "triangles":source.triangles,"groups":source.groups,
            "handoffPrepared":false,"uploaded":false,"rigCreated":false
        }))
    } else {
        run_group_or_assembly_surface(root,session,req,source,before)
    }
}

fn run_group_or_assembly_surface(
    root: &Path,
    session: &str,
    req: CharacterSurfaceRun,
    source: Vec<String>,
    before: Route,
) -> R<Value> {
    if req.expected_fit_sha256.is_some() {
        return Err("Only rig-source takes an approved head-fit pin.".into());
    }
    if matches!(req.mode, CharacterSurfaceMode::AssembleReturns) {
        if req.expected_segmented.is_some() || req.expected_inventory_sha256.is_some()
            || req.assignments.is_some() || req.group_definitions.is_some()
        {
            return Err("Assembly does not take inventory, segmented-pair or assignments arguments.".into());
        }
        let (partition, expected) = before.surface_assembly_prepare_pins()?;
        if req.expected_partition_sha256.as_deref() != Some(partition) {
            return Err("Select the exact approved component partition SHA-256.".into());
        }
        let rows = req.expected_returns.ok_or("Supply exact accepted return SHA-256s by group.")?;
        let count = rows.len();
        if !(1..=48).contains(&count) || rows.iter().any(|r| !group_id(&r.group) || !valid_digest(&r.sha256)) {
            return Err("Use one valid accepted return SHA-256 for each registered group.".into());
        }
        let returns = rows.into_iter().map(|r| (r.group,r.sha256)).collect::<BTreeMap<_,_>>();
        if returns.len() != count || returns != expected {
            return Err("Use the exact accepted return SHA-256 for each registered group.".into());
        }
        let scope = super::staged_return::Scope::new(
            root, session, &req.project_id, &req.id, req.expected_revision, &source,
        )?;
        if scope.load()? != before {
            return Err("The accepted assembly inputs changed. Read the workflow again.".into());
        }
        let next = before.assemble_checked(&scope.folder, || scope.lock_for_commit(&before))?;
        let model = next.assembly().ok_or("The assembled candidate was not saved.")?;
        return Ok(json!({
            "projectId":session,"id":req.id,"mode":"assemble-returns",
            "workflowRevision":next.revision,"completed":next.completed,
            "partitionSha256":partition,"modelSha256":model.model.sha256,
            "previewSha256":model.preview.sha256,"auditSha256":model.proof.sha256,
            "mappedFaces":model.mapped_faces,"approved":false,"stageAdvanced":false,
        }));
    }
    if req.expected_partition_sha256.is_some() || req.expected_returns.is_some() {
        return Err("Only assemble-returns takes exact partition and material return pins.".into());
    }
    if before.completed != 7 {
        return Err("Use the active Prepare component groups stage.".into());
    }
    let sources = before.group_sources()?;
    let segmented = req.expected_segmented.ok_or("Supply exact segmented head and body SHA-256 by role.")?;
    if segmented.head != sources[0].sha256
        || segmented.body != sources[1].sha256
    {
        return Err("Select the exact segmented head and body SHA-256 by role.".into());
    }
    let inventory = before.groups.inventory_current.map(|i| &before.groups.inventory[i]);
    let (mode, assignment) = match req.mode {
        CharacterSurfaceMode::Inventory => {
            if req.expected_inventory_sha256.is_some() || req.assignments.is_some()
                || req.group_definitions.is_some()
            {
                return Err("Inventory does not take inventory pins or group assignments.".into());
            }
            ("inventory", None)
        }
        CharacterSurfaceMode::PrepareGroups => {
            let inventory = inventory.ok_or("Build the exact current inventory first.")?;
            if req.expected_inventory_sha256.as_deref() != Some(inventory.report.sha256.as_str()) {
                return Err("Select the exact current inventory SHA-256.".into());
            }
            let assignments = req.assignments.ok_or("Supply exact component assignments.")?;
            let definitions = req.group_definitions.ok_or("Supply groupDefinitions (may be empty).")?;
            if assignments.is_empty() || assignments.len() > MAX_COMPONENTS || definitions.len() > 48
                || assignments.iter().any(|a| a.component_id.len() != 24 || !group_id(&a.group))
                || definitions.iter().any(|g| !group_id(&g.key) || !label(&g.name) || g.name.trim() != g.name)
            {
                return Err("Invalid or oversized component assignments or group definitions.".into());
            }
            ("prepare-groups", Some(json!({
                "format":1,"sourceHashes":segmented,
                "assignments":assignments,"groupDefinitions":definitions,
            })))
        }
        CharacterSurfaceMode::AssembleReturns | CharacterSurfaceMode::RigSource
            | CharacterSurfaceMode::RestoreRigMaterials => {
            unreachable!("non-group modes are dispatched before component preparation")
        }
    };
    let scope = super::staged_return::Scope::new(
        root, session, &req.project_id, &req.id, req.expected_revision, &source,
    )?;
    if scope.load()? != before {
        return Err("The segmented source or route changed. Read the workflow again.".into());
    }
    let next = before.compute_groups_checked(
        &scope.folder, assignment, || scope.lock_for_commit(&before),
    )?;
    let i = next.groups.inventory_current.map(|i| &next.groups.inventory[i])
        .ok_or("The inventory was not saved.")?;
    Ok(json!({
        "id":req.id,"projectId":session,"mode":mode,"workflowRevision":next.revision,
        "completed":next.completed,"inventorySha256":i.report.sha256,
        "inventoryModelSha256":i.model.sha256,"componentCount":i.count,
        "partitionSha256":next.group_run().map(|g| &g.manifest.sha256),
        "groupCount":next.group_run().map_or(0, |g| g.groups.len()),
        "approved":false,"stageAdvanced":false
    }))
}

impl Route {
    pub(crate) fn surface_group_prepare_pins(&self) -> Option<(Value, Option<&str>)> {
        if self.completed != 7 {
            return None;
        }
        let [head, body] = self.group_sources().ok()?;
        let i = self.groups.inventory_current.map(|i| self.groups.inventory[i].report.sha256.as_str());
        Some((json!({"head":head.sha256,"body":body.sha256}), i))
    }
    pub fn component_count(&self) -> Option<usize> {
        self.groups
            .inventory_current
            .map(|i| self.groups.inventory[i].count)
    }
    pub fn group_run(&self) -> Option<&GroupRun> {
        self.groups.run_current.map(|i| &self.groups.runs[i])
    }
    pub(super) fn group_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.groups
            .inventory
            .iter()
            .flat_map(|i| [&i.report, &i.model])
            .chain(self.groups.runs.iter().flat_map(GroupRun::artifacts))
    }
    fn group_sources(&self) -> R<[&Artifact; 2]> {
        [Part::Head, Part::Body]
            .map(|p| self.get(Slot::Mesh(p, true)))
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| "Missing a segmented GLB.".into())
    }
    pub(super) fn validate_groups(&self) -> R<()> {
        let state = &self.groups;
        let current = state.inventory_current.and_then(|i| state.inventory.get(i));
        if state.inventory.len() > MAX_RUNS
            || state.runs.len() > MAX_RUNS
            || state.inventory_current.is_some() && (current.is_none() || self.completed < 7)
            || state
                .run_current
                .is_some_and(|i| state.runs.get(i).is_none())
            || self.completed > 7 && self.group_run().is_none()
        {
            return Err("Invalid component operation history.".into());
        }
        for i in &state.inventory {
            if !i.sources.iter().all(|s| valid_digest(s))
                || !(1..=MAX_COMPONENTS).contains(&i.count)
                || !artifact_shape(&i.model, "blend")
                || !artifact_shape(&i.report, "json")
            {
                return Err("Invalid saved component inventory.".into());
            }
        }
        if let Some(i) = current
            && i.sources != self.group_sources()?.map(|a| a.sha256.clone())
        {
            return Err("Saved inventory no longer matches the segmented head and body.".into());
        }
        if let Some(r) = self.group_run()
            && Some(r.inventory) != state.inventory_current
        {
            return Err("Saved group partition belongs to another inventory.".into());
        }
        for r in &state.runs {
            let ids = r
                .groups
                .iter()
                .map(|g| g.id.as_str())
                .collect::<BTreeSet<_>>();
            if state.inventory.get(r.inventory).is_none_or(|i| {
                r.groups
                    .iter()
                    .try_fold(0usize, |n, g| n.checked_add(g.components))
                    != Some(i.count)
            }) || r.groups.len() > 48
                || ids.len() != r.groups.len()
                || !["head", "upper_body", "lower_body"]
                    .iter()
                    .all(|k| ids.contains(k))
                || !artifact_shape(&r.baseline, "blend")
                || !artifact_shape(&r.manifest, "json")
                || r.overview.iter().any(|a| !artifact_shape(a, "png"))
                || r.groups.iter().any(|g| {
                    !group_id(&g.id)
                        || !label(&g.name)
                        || g.components == 0
                        || g.components > MAX_COMPONENTS
                        || matches!(g.id.as_str(), "head" | "hair") && g.source != Part::Head
                        || matches!(g.id.as_str(), "upper_body" | "lower_body")
                            && g.source != Part::Body
                        || !artifact_shape(&g.model, "fbx")
                        || !artifact_shape(&g.front, "png")
                        || !artifact_shape(&g.back, "png")
                })
            {
                return Err("Invalid saved group partition.".into());
            }
        }
        Ok(())
    }
    pub(super) fn reopen_groups(&mut self, phase: usize) {
        if phase < 7 {
            self.groups.inventory_current = None;
        }
        if phase <= 7 {
            self.groups.run_current = None;
        }
    }

    pub fn compute_groups(&self, dir: &Path, assignment_file: Option<&Path>) -> R<Self> {
        if self.completed != 7 {
            return Err("Open Prepare component groups first.".into());
        }
        let assignment = assignment_file
            .map(|p| json_read(p, 3 * 1024 * 1024))
            .transpose()?;
        self.compute_groups_checked(dir, assignment, || self.guard(dir))
    }

    fn compute_groups_checked<G>(&self, dir: &Path, assignment: Option<Value>,
        lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
        if self.completed != 7 {
            return Err("Open Prepare component groups first.".into());
        }
        let source = self.group_sources()?;
        let source_hashes = source.map(|a| a.sha256.clone());
        let inventory_index = self.groups.inventory_current;
        if assignment.is_none() && inventory_index.is_some() {
            return Err(
                "This segmented pair already has an inventory. Export its assignment template."
                    .into(),
            );
        }
        if (assignment.is_some() && self.groups.runs.len() >= MAX_RUNS)
            || (assignment.is_none() && self.groups.inventory.len() >= MAX_RUNS)
        {
            return Err("Grouping history is full; create a fresh character to continue.".into());
        }
        let saved = if assignment.is_some() {
            let inventory =
                &self.groups.inventory[inventory_index.ok_or("Build the inventory first.")?];
            check_artifact(dir, &inventory.report)?;
            Some(json_read(&inventory.report.path(dir), MAX_REPORT)?)
        } else {
            None
        };
        let partition = if let (Some(a), Some(i)) = (&assignment, &saved) {
            if a["format"] != 1 || a["sourceHashes"] != i["sourceHashes"] {
                return Err("Assignment template is for a different segmented pair.".into());
            }
            Some(Partition::read(
                a,
                &component_map(rows(i, "inventory")?, &source_hashes)?,
            )?)
        } else {
            None
        };
        let work = tempfile::Builder::new()
            .prefix("aetherflow-surface-")
            .tempdir()
            .map_err(err)?;
        let workpath = work.path().canonicalize().map_err(err)?;
        let mut inputs = vec![];
        for (i, key) in ["head", "body"].into_iter().enumerate() {
            check_artifact(dir, source[i])?;
            let path = workpath.join(format!("segmented-{key}.glb"));
            copy_checked(&source[i].path(dir), &path, source[i])?;
            inputs.push(json!({"path":path,"source":key,"hash":source_hashes[i]}));
        }
        let mode = if assignment.is_some() {
            "prepare-groups"
        } else {
            "inventory"
        };
        let mut config = json!({"mode":mode,"inputs":inputs,"outputDirectory":workpath.join("outputs"),
            "report":workpath.join("report.json"),"resolution":512});
        if let Some(a) = &assignment {
            config["assignments"] = a["assignments"].clone();
            config["groupDefinitions"] = a["groupDefinitions"].clone();
        }
        let report = blender_report(
            &workpath,
            &config,
            mode,
            &[
                ("head", source_hashes[0].clone()),
                ("body", source_hashes[1].clone()),
            ],
        )?;
        let components = rows(&report, "inventory")?;
        component_map(components, &source_hashes)?;
        let outputs = rows(&report, "outputs")?;
        let find = |role: &str, key: Option<(&str, &str)>, view: Option<&str>, ext: &str| {
            let matches = outputs
                .iter()
                .filter(|o| {
                    o["role"] == role
                        && key.is_none_or(|(field, name)| o[field] == name)
                        && view.is_none_or(|v| o["view"] == v)
                })
                .collect::<Vec<_>>();
            if matches.len() != 1 {
                return Err(format!(
                    "Missing or duplicate Blender output: {role} {key:?} {view:?}"
                ));
            }
            store_output(dir, &workpath, matches[0], ext)
        };
        let _lock = lock_for_commit()?;
        for a in source {
            check_artifact(dir, a)?;
        }
        if assignment.is_some() {
            let i = inventory_index.ok_or("Missing checked inventory.")?;
            check_artifact(dir, &self.groups.inventory[i].report)?;
        }
        let mut next = self.clone();
        if let Some(partition) = partition {
            if report["inventory"] != saved.as_ref().unwrap()["inventory"]
                || report["coverageComplete"] != true
                || report["verticesWelded"] != false
                || report["worldSurfacePreserved"] != true
                || report["uvAndMaterialPreserved"] != true
            {
                return Err(
                    "Computed groups did not preserve the checked source partition.".into(),
                );
            }
            let mut groups = Vec::new();
            let mut used = BTreeSet::new();
            let mut verified_rows = Vec::new();
            for row in rows(&report, "groups")? {
                let id = text(row, "id")?;
                let src = text(row, "source")?;
                let members = rows(row, "componentIds")?
                    .iter()
                    .map(|v| v.as_str().ok_or("Malformed group member."))
                    .collect::<Result<Vec<_>, _>>()?;
                let set = members.iter().copied().collect::<BTreeSet<_>>();
                if partition.members.get(id) != Some(&set)
                    || set.len() != members.len()
                    || !used.insert(id)
                    || partition.sources.get(id) != Some(&src)
                    || row["preservation"]["worldSurfacePreserved"] != true
                    || !row["surfaceSignature"].as_str().is_some_and(valid_digest)
                {
                    return Err("Group output does not match the saved explicit assignment.".into());
                }
                let name = partition.names.get(id).copied().unwrap_or(id).to_owned();
                let model = find("texture-group-model", Some(("group", id)), None, "fbx")?;
                let front = find("mesh-guide", Some(("group", id)), Some("front"), "png")?;
                let back = find("mesh-guide", Some(("group", id)), Some("back"), "png")?;
                verified_rows.push(json!({"id":id,"name":name,"source":src,"componentIds":members,
                    "surfaceSignature":row["surfaceSignature"],"preservation":row["preservation"],"guideProjection":row["guideProjection"],
                    "modelHash":model.sha256,"frontHash":front.sha256,"backHash":back.sha256}));
                groups.push(Group {
                    id: id.to_owned(),
                    name,
                    source: if src == "head" {
                        Part::Head
                    } else {
                        Part::Body
                    },
                    components: members.len(),
                    swatch: swatch(&report, id)?,
                    model,
                    front,
                    back,
                });
            }
            if groups.len() != partition.members.len() {
                return Err("Missing declared texture group.".into());
            }
            let baseline = find("group-baseline", None, None, "blend")?;
            let overview = [
                find(
                    "partition-overview",
                    Some(("source", "head")),
                    Some("front"),
                    "png",
                )?,
                find(
                    "partition-overview",
                    Some(("source", "head")),
                    Some("back"),
                    "png",
                )?,
                find(
                    "partition-overview",
                    Some(("source", "body")),
                    Some("front"),
                    "png",
                )?,
                find(
                    "partition-overview",
                    Some(("source", "body")),
                    Some("back"),
                    "png",
                )?,
            ];
            let manifest = store_json(
                dir,
                "groups-manifest.json",
                &json!({
                    "format":1,"sourceHashes":report["sourceHashes"],"inventoryHash":next.groups.inventory[inventory_index.unwrap()].report.sha256,
                    "groups":verified_rows,"baselineHash":baseline.sha256,"legend":report["partitionLegend"],
                    "overviewHashes":overview.iter().map(|a|&a.sha256).collect::<Vec<_>>(),
                    "autoexec":"disabled","blenderVersion":report["blenderVersion"]
                }),
            )?;
            next.groups.run_current = Some(next.groups.runs.len());
            next.groups.runs.push(GroupRun {
                inventory: inventory_index.unwrap(),
                baseline,
                manifest,
                groups,
                overview,
            });
        } else {
            let model = find("component-inventory", None, None, "blend")?;
            let a = store_json(
                dir,
                "component-inventory.json",
                &json!({"format":1,"sourceHashes":report["sourceHashes"],
                "inventory":components,"modelHash":model.sha256,"autoexec":"disabled","blenderVersion":report["blenderVersion"]}),
            )?;
            next.groups.inventory_current = Some(next.groups.inventory.len());
            next.groups.inventory.push(Inventory {
                sources: source_hashes,
                count: components.len(),
                model,
                report: a,
            });
        }
        next.save(dir)?;
        Ok(next)
    }
    pub(super) fn verify_partition(&self, dir: &Path) -> R<()> {
        let run = self
            .group_run()
            .ok_or("Generate and review a complete partition first.")?;
        let inventory = &self.groups.inventory[run.inventory];
        for a in self
            .group_sources()?
            .into_iter()
            .chain([&inventory.model, &inventory.report])
            .chain(run.artifacts())
        {
            check_artifact(dir, a)?;
        }
        Ok(())
    }
    pub fn export_inventory(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        if self.completed != 7 {
            return Err("Inventory export is available at Prepare component groups.".into());
        }
        let i = &self.groups.inventory[self
            .groups
            .inventory_current
            .ok_or("Build the inventory first.")?];
        let dest = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        check_artifact(dir, &i.report)?;
        let report = json_read(&i.report.path(dir), MAX_REPORT)?;
        let inv = rows(&report, "inventory")?;
        let out = tempfile::Builder::new()
            .prefix("Component-Inventory-")
            .tempdir_in(dest)
            .map_err(err)?;
        copy_checked(
            &i.model.path(dir),
            &out.path().join("inventory.blend"),
            &i.model,
        )?;
        copy_checked(
            &i.report.path(dir),
            &out.path().join("component-inventory.json"),
            &i.report,
        )?;
        let blank = inv
            .iter()
            .map(|row| {
                json!({"componentId":row["componentId"],"object":row["meshObject"],
            "source":row["source"],"group":""})
            })
            .collect::<Vec<_>>();
        write_json(
            &out.path().join("assignments.json"),
            &json!({"format":1,"sourceHashes":report["sourceHashes"],
            "assignments":blank,"groupDefinitions":[]}),
        )?;
        Ok(out.keep())
    }
    fn texture_files(&self, dir: &Path, dest: &Path, i: u8, g: &Group) -> R<Value> {
        fs::create_dir(dest).map_err(err)?;
        let front = self
            .get(Slot::Texture(i, Face::Front))
            .ok_or_else(|| format!("Missing {} front texture reference.", g.name))?;
        let back = self
            .get(Slot::Texture(i, Face::Back))
            .ok_or_else(|| format!("Missing {} back texture reference.", g.name))?;
        let files = [
            ("group", &g.model),
            ("guide-front", &g.front),
            ("guide-back", &g.back),
            ("reference-front", front),
            ("reference-back", back),
        ];
        let mut entries = Vec::new();
        for (role, file) in files {
            let name = format!("{role}.{}", file.extension);
            copy_checked(&file.path(dir), &dest.join(&name), file)?;
            entries.push(json!({"role":role,"path":name,"sha256":file.sha256,"bytes":file.bytes}));
        }
        sync_dir(dest);
        Ok(json!({"group":g.id,"name":g.name,"source":g.source,"files":entries}))
    }
    pub(super) fn texture_handoff(&self, dir: &Path, destination: &Path) -> R<(Self, PathBuf)> {
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        self.verify_partition(dir)?;
        let run = self.group_run().ok_or("No prepared texture groups.")?;
        if let Some(slot) = self
            .stage_slots(8)
            .into_iter()
            .find(|slot| self.get(*slot).is_none())
        {
            return Err(format!(
                "{} needs a texture reference before creating packages.",
                self.slot_label(slot)
            ));
        }
        if let Some(slot) = self
            .stage_slots(8)
            .into_iter()
            .find(|&slot| !self.texture_accepted(slot))
        {
            return Err(format!(
                "Accept {} before creating packages.",
                self.slot_label(slot)
            ));
        }
        let package = tempfile::Builder::new()
            .prefix("Tripo-Textures-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut contents = Vec::new();
        for (num, g) in run.groups.iter().enumerate() {
            contents.push(self.texture_files(dir, &package.path().join(&g.id), num as u8, g)?);
        }
        write_json(
            &package.path().join("handoff.json"),
            &json!({
                "format":1,"step":"texture-references","manifestSha256":run.manifest.sha256,"groups":contents
            }),
        )?;
        sync_dir(package.path());
        let mut next = self.clone();
        next.completed += 1;
        next.save(dir)?;
        let path = package.keep();
        sync_dir(&target);
        Ok((next, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partition_rejects_duplicate_missing_cross_source_and_unlabelled_custom_groups() {
        let map = BTreeMap::from([("h", "head"), ("t", "body"), ("l", "body"), ("a", "body")]);
        let valid = json!({"assignments":[
            {"componentId":"h","group":"head"},{"componentId":"t","group":"upper_body"},
            {"componentId":"l","group":"lower_body"},{"componentId":"a","group":"ornaments"}],
            "groupDefinitions":[{"key":"ornaments","name":"Small ornaments"}]});
        assert!(Partition::read(&valid, &map).is_ok());
        let mut v = valid.clone();
        v["assignments"][3]["componentId"] = json!("h");
        assert!(Partition::read(&v, &map).is_err());
        let mut v = valid.clone();
        v["assignments"][3]["group"] = json!("head");
        assert!(Partition::read(&v, &map).is_err());
        let mut v = valid.clone();
        v["groupDefinitions"] = json!([]);
        assert!(Partition::read(&v, &map).is_err());
        let mut v = valid.clone();
        v["assignments"].as_array_mut().unwrap().pop();
        assert!(Partition::read(&v, &map).is_err());
    }

    #[test]
    #[ignore = "requires local Blender 5.3 with working background rendering"]
    fn blender_round_trip_repairs_textures_and_caps_only_over_limit_weights() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let lib = crate::projects::Library::at(base.join("app"));
        let project = lib.create("Grouped fixture").unwrap();
        let cat = crate::characters::Catalog::default()
            .create(&project.root, "Grouped test character")
            .unwrap();
        let dir = cat.selected().unwrap().path(&project.root);
        let reference = base.join("colors.png");
        let depth = base.join("depth.png");
        image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([x as u8, y as u8, 95]))
            .save(&reference)
            .unwrap();
        image::GrayImage::from_fn(64, 64, |x, y| image::Luma([(x * 2 + y * 2) as u8]))
            .save(&depth)
            .unwrap();
        let cat = cat
            .import_reference(&project.root, &cat.selected().unwrap().id, &reference)
            .unwrap();
        let src = cat
            .selected()
            .unwrap()
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect::<Vec<_>>();
        let mut route = Route::open(&dir).unwrap().advance(&dir, &src).unwrap();
        for s in slots(1) {
            route = route
                .ingest(
                    &dir,
                    s,
                    if matches!(s, Slot::View(_, _, true)) {
                        &depth
                    } else {
                        &reference
                    },
                )
                .unwrap();
        }
        route = route
            .advance(&dir, &src)
            .unwrap()
            .advance(&dir, &src)
            .unwrap()
            .handoff(&dir, &base)
            .unwrap()
            .0;
        let head = base.join("head.glb");
        let body = base.join("body.glb");
        fs::write(&head, super::super::tests::triangles(1)).unwrap();
        fs::write(&body, super::super::tests::triangles(3)).unwrap();
        for segmented in [false, true] {
            route = route
                .ingest(&dir, Slot::Mesh(Part::Head, segmented), &head)
                .unwrap()
                .ingest(&dir, Slot::Mesh(Part::Body, segmented), &body)
                .unwrap()
                .advance(&dir, &src)
                .unwrap();
            if !segmented {
                route = route.handoff(&dir, &base).unwrap().0;
            }
        }
        route = route.compute_groups(&dir, None).unwrap();
        assert_eq!(route.component_count(), Some(4));
        let out = route.export_inventory(&dir, &base).unwrap();
        assert!(out.join("inventory.blend").is_file());
        let mut job = json_read(&out.join("assignments.json"), 1 << 20).unwrap();
        job["groupDefinitions"] = json!([{"key":"trim","name":"Decorative trim"}]);
        let mut names = ["upper_body", "lower_body", "trim"].into_iter();
        for a in job["assignments"].as_array_mut().unwrap() {
            a["group"] = if a["source"] == "head" {
                json!("head")
            } else {
                json!(names.next().unwrap())
            };
        }
        let assignment = base.join("groups.json");
        write_json(&assignment, &job).unwrap();
        let mut wrong = job.clone();
        wrong["sourceHashes"]["body"] = json!("f".repeat(64));
        let wrong_file = base.join("wrong.json");
        write_json(&wrong_file, &wrong).unwrap();
        assert!(route.compute_groups(&dir, Some(&wrong_file)).is_err());
        assert_eq!(Route::open(&dir).unwrap(), route);
        route = route.compute_groups(&dir, Some(&assignment)).unwrap();
        let groups = route.group_run().unwrap();
        assert_eq!(groups.groups.len(), 4);
        let card=cat.selected().unwrap();
        let saved_index=fs::read(dir.join(INDEX)).unwrap();
        let pin=route.group_preview_pin(7,0).unwrap();
        let model=groups.groups[0].model.path(&dir);
        let bytes=fs::read(&model).unwrap();
        let loaded=preview_group_model(&project.root,&project.info.id,&card.id,&src,&pin).unwrap();
        assert!(loaded.triangles>0);
        assert_eq!(loaded.name,groups.groups[0].name);
        assert_eq!(fs::read(&model).unwrap(),bytes);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(),saved_index);
        let mut wrong_pin=pin.clone(); wrong_pin.index=1;
        assert!(preview_group_model(&project.root,&project.info.id,&card.id,&src,&wrong_pin).is_err());
        let mut damaged=bytes.clone(); let last=damaged.len()-1; damaged[last]^=1;
        fs::write(&model,&damaged).unwrap();
        assert!(preview_group_model(&project.root,&project.info.id,&card.id,&src,&pin).is_err());
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(),saved_index);
        fs::write(&model,&bytes).unwrap();
        eprintln!("native_group_fbx_preview_exact_source_and_no_route_write_verified");
        for a in &groups.overview {
            let im = image::open(a.path(&dir)).unwrap().into_rgba8();
            assert_eq!(im.dimensions(), (512, 512));
            assert!(im.pixels().any(|p| p.0[3] != 0));
        }
        route = route.advance(&dir, &src).unwrap();
        assert!(preview_group_model(&project.root,&project.info.id,&card.id,&src,&pin).is_err());
        let texture_pin=route.group_preview_pin(8,0).unwrap();
        let texture_preview=preview_group_model(&project.root,&project.info.id,&card.id,&src,&texture_pin).unwrap();
        assert_eq!(texture_preview.triangles,loaded.triangles);
        eprintln!("native_group_fbx_preview_texture_stage_and_stale_revision_verified");
        assert!(route.handoff(&dir, &base).is_err());
        for slot in route.stage_slots(8) {
            route = route.ingest(&dir, slot, &reference).unwrap();
        }
        let card = cat.selected().unwrap();
        for slot in route.stage_slots(8) {
            let Slot::Texture(i, _) = slot else {
                unreachable!()
            };
            let run = route.group_run().unwrap();
            let (index, image) = route.pending_texture(slot).unwrap();
            let scope = ViewPromptScope {
                root: project.root.clone(),
                project: project.info.id.clone(),
                card: card.id.clone(),
                revision: route.revision,
                source: src.clone(),
                texture_group: Some(run.groups[i as usize].id.clone()),
            };
            route = scope
                .accept_texture_version(slot, index, &image.sha256, &run.manifest.sha256)
                .unwrap();
        }
        let (ready, package) = route.handoff(&dir, &base).unwrap();
        assert_eq!(ready.completed, 9);
        assert!(ready.advance(&dir, &src).is_err());
        let manifest = json_read(&package.join("handoff.json"), 1 << 20).unwrap();
        let gs = manifest["groups"].as_array().unwrap();
        assert_eq!(gs.len(), 4);
        for g in gs {
            let path = package.join(g["group"].as_str().unwrap());
            for f in g["files"].as_array().unwrap() {
                let b = fs::read(path.join(f["path"].as_str().unwrap())).unwrap();
                assert_eq!(f["sha256"], digest(&b));
            }
        }
        assert_eq!(fs::read(&head).unwrap(), super::super::tests::triangles(1));
        assert_eq!(fs::read(body).unwrap(), super::super::tests::triangles(3));
        assert!(!dir.join("review.json").exists());
        let run = ready.group_run().unwrap();
        let fixture = base.join("returns");
        let req = base.join("returns-request.json");
        write_json(
            &req,
            &json!({"output":fixture,"groups":run.groups.iter().map(|g|
            json!({"key":g.id,"path":package.join(&g.id).join("group.fbx")})).collect::<Vec<_>>()}),
        )
        .unwrap();
        fs::write(
            base.join("fixture_texture_returns.py"),
            include_str!("../../tools/fixture_texture_returns.py"),
        )
        .unwrap();
        let args = [
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--python-exit-code",
            "2",
            "--python",
            "fixture_texture_returns.py",
            "--",
            "returns-request.json",
        ]
        .map(std::ffi::OsStr::new);
        run_blender(&base, &args, "fixture.log", Duration::from_secs(60)).unwrap();
        assert!(
            ready.ingest(&dir, Slot::Return(0), &head).is_err(),
            "untextured GLB must not count as a material return"
        );
        let mut candidate = ready.clone();
        let ids = run.groups.iter().map(|g| g.id.clone()).collect::<Vec<_>>();
        for (i, key) in ids.iter().enumerate() {
            candidate = candidate
                .ingest(
                    &dir,
                    Slot::Return(i as u8),
                    &fixture.join(format!("{key}.glb")),
                )
                .unwrap();
        }
        let accept_return = |route: Route, index| {
            let pin = route.return_review(Slot::Return(index)).unwrap();
            super::super::accept_texture_return(
                &project.root,
                &project.info.id,
                &card.id,
                &src,
                &pin,
            )
            .unwrap()
        };
        assert!(
            candidate
                .assemble(&dir)
                .unwrap_err()
                .contains("Review and accept")
        );
        for i in 0..ids.len() {
            candidate = accept_return(candidate, i as u8);
        }
        let h = ids.iter().position(|k| k == "head").unwrap() as u8;
        let bad = candidate
            .ingest(&dir, Slot::Return(h), &fixture.join("bad-head.glb"))
            .unwrap();
        let bad = accept_return(bad, h);
        assert!(
            bad.assemble(&dir).is_err(),
            "moved triangles must fail correspondence"
        );
        assert_eq!(Route::open(&dir).unwrap(), bad);
        candidate = bad
            .ingest(&dir, Slot::Return(h), &fixture.join("head.glb"))
            .unwrap();
        let candidate = accept_return(candidate, h);
        let assembled = candidate.assemble(&dir).unwrap();
        assert_eq!(assembled.assembly().unwrap().mapped_faces, 4);
        assert!(assembled.advance(&dir, &src).is_err());
        let delta = crate::production::FitTransform::parse("0.12 0.02 -0.05, 0 0 5, 1.02").unwrap();
        assert!(
            assembled
                .fit_head(&dir, delta)
                .unwrap_err()
                .contains("accept the textured assembly")
        );
        let pin = assembled
            .assembly_review(&project.root, &project.info.id, &card.id)
            .unwrap();
        super::super::preview_textured_assembly(
            &project.root,
            &project.info.id,
            &card.id,
            &src,
            &pin,
        )
        .unwrap();
        let assembled = super::super::accept_textured_assembly(
            &project.root,
            &project.info.id,
            &card.id,
            &src,
            &pin,
        )
        .unwrap();
        let fitted = assembled.fit_head(&dir, delta).unwrap();
        assert_ne!(
            fitted.assembly().unwrap().model.sha256,
            fitted.fitted().unwrap().model.sha256
        );
        let evidence = fitted.export_assembly_evidence(&dir, &base).unwrap();
        let fit = json_read(&evidence.join("head-fit-report.json"), 1 << 20).unwrap();
        assert_eq!(fit["bodyTransformsPreserved"], true);
        assert_eq!(fit["boundsBefore"]["body"], fit["boundsAfter"]["body"]);
        assert_ne!(fit["boundsBefore"]["head"], fit["boundsAfter"]["head"]);
        assert_eq!(fit["anatomicalFitVerified"], false);
        assert_eq!(fitted.completed, 9);
        assert!(
            fitted.prepare_rig_source(&dir).is_err(),
            "an unapproved fit cannot be a rig source"
        );
        let approved = fitted.advance(&dir, &src).unwrap();
        assert_eq!(approved.completed, 10);
        assert!(approved.handoff(&dir, &base).is_err());
        let rig = approved.prepare_rig_source(&dir).unwrap();
        assert_eq!(rig.completed, 11);
        assert!(rig.advance(&dir, &src).is_err());
        let source = rig.rig_source().unwrap();
        assert_eq!(source.triangles, 4);
        assert_eq!(source.groups, 4);
        let audit = json_read(&source.geometry.path(&dir), 1 << 20).unwrap();
        assert_eq!(audit["reopenedFbx"], true);
        assert_eq!(audit["baselineSurfacesPreserved"], true);
        assert_eq!(audit["fbxGeometryPreserved"], true);
        assert_eq!(audit["sourceHash"], approved.fitted().unwrap().model.sha256);
        assert_eq!(audit["baselineHash"], source.baseline.sha256);
        assert_eq!(audit["surfaceBaselineHash"], source.surface.sha256);
        assert_eq!(audit["fbxHash"], source.mesh.sha256);
        let locked = source.mesh.path(&dir);
        let pristine = fs::read(&locked).unwrap();
        let mut modified = pristine.clone();
        modified[0] ^= 1;
        fs::write(&locked, modified).unwrap();
        assert!(
            rig.handoff(&dir, &base).is_err(),
            "reject same-size corrupt mesh-only FBX"
        );
        assert_eq!(Route::open(&dir).unwrap().completed, 11);
        fs::write(&locked, &pristine).unwrap();
        let (pending, bundle) = rig.handoff(&dir, &base).unwrap();
        assert_eq!(pending.completed, 11);
        let ready = pending.advance(&dir, &src).unwrap();
        assert_eq!(ready.completed, 12);
        assert_eq!(fs::read(bundle.join("rig-source.fbx")).unwrap(), pristine);
        assert_eq!(fs::read_dir(&bundle).unwrap().count(), 3);
        let manifest = json_read(&bundle.join("handoff.json"), 1 << 20).unwrap();
        assert_eq!(manifest["submitted"], false);
        assert_eq!(manifest["remoteRigVerified"], false);
        assert_eq!(manifest["upload"]["sha256"], source.mesh.sha256);
        assert_eq!(manifest["geometryBaselineSha256"], source.geometry.sha256);
        assert_eq!(
            ready.rig_handoff_receipt().unwrap().sha256,
            digest(&fs::read(bundle.join("handoff.json")).unwrap())
        );
        assert!(ready.advance(&dir, &src).is_err());
        assert!(
            ready
                .capture_rig_return(&dir, &bundle.join("rig-source.fbx"))
                .is_err()
        );
        let return_fixtures = base.join("rig-return-fixtures");
        fs::create_dir(&return_fixtures).unwrap();
        fs::write(
            base.join("fixture_rig_return.py"),
            include_str!("../../tools/fixture_rig_return.py"),
        )
        .unwrap();
        let static_args = [
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--python-exit-code",
            "2",
            "--python",
            "fixture_rig_return.py",
            "--",
        ]
        .map(std::ffi::OsStr::new);
        let source_file = bundle.join("rig-source.fbx");
        let mut args = static_args.to_vec();
        args.extend([source_file.as_os_str(), return_fixtures.as_os_str()]);
        run_blender(
            &base,
            &args,
            "rig-return-fixture.log",
            Duration::from_secs(60),
        )
        .unwrap();
        let raw = ready
            .capture_rig_return(&dir, &return_fixtures.join("offline-rig-return.fbx"))
            .unwrap();
        assert!(raw.returned_rig().is_none());
        let candidate = raw
            .verify_staged_rig(&dir, &raw.staged_rig_fbx().unwrap().sha256)
            .unwrap();
        assert_eq!(candidate.completed, 12);
        let r = candidate.returned_rig().unwrap();
        assert_eq!(r.triangles, 4);
        assert_eq!(r.bones, 3);
        assert_eq!(r.max_influences, 1);
        assert_eq!(r.weighted_vertices, 12);
        let mut failures = Vec::new();
        for bad in [
            "offline-rig-unweighted.fbx",
            "offline-rig-shifted.fbx",
            "offline-rig-return.glb",
        ] {
            let original = fs::read(dir.join(INDEX)).unwrap();
            let trial = candidate.capture_rig_return(&dir, &return_fixtures.join(bad));
            failures.push(match trial {
                Err(message) => message,
                Ok(raw) => raw
                    .verify_staged_rig(&dir, &raw.staged_rig_fbx().unwrap().sha256)
                    .unwrap_err(),
            });
            fs::write(dir.join(INDEX), original).unwrap();
            assert_eq!(Route::open(&dir).unwrap(), candidate);
        }
        assert!(
            failures[0].contains("unbound or non-normalized"),
            "{:?}",
            failures
        );
        assert!(
            failures[1].contains("same-winding baseline triangle")
                || failures[1].contains("rigged face"),
            "{:?}",
            failures
        );
        assert!(failures[2].contains("binary FBX"), "{:?}", failures);
        let evid = candidate.export_rig_evidence(&dir, &base).unwrap();
        let q = json_read(&evid.join("rig-audit.json"), 2 << 20).unwrap();
        assert_eq!(q["rigCorePreserved"], true);
        assert_eq!(q["frozenMaterialsVerified"], true);
        assert_eq!(q["surfaceAttributesReopened"], true);
        assert_eq!(q["deformationQualityVerified"], false);
        let rig_approved = candidate.advance(&dir, &src).unwrap();
        assert_eq!(rig_approved.completed, 13);
        if std::env::var_os("AETHERFLOW_QA_PART_TRANSFORM").is_some() {
            use super::super::character_part_transform::{PartTransform,verified_part_transform};
            let model=&rig_approved.returned_rig().unwrap().model;
            let original=fs::read(model.path(&dir)).unwrap();
            let before=fs::read(dir.join(INDEX)).unwrap();
            let transform=PartTransform{location:Some([0.25,0.0,0.125]),rotation_degrees:None,scale:None};
            assert!(verified_part_transform(&original,&"0".repeat(64),"Atelier_head",&transform).is_err());
            let out=verified_part_transform(&original,&model.sha256,"Atelier_head",&transform).unwrap();
            assert!(out.proof["boneCount"].as_u64().unwrap()>0);
            assert_eq!(out.proof["object"],"Atelier_head");
            assert_eq!(out.proof["sourceHash"],model.sha256);
            assert_eq!(digest(&out.blend),out.proof["blendSha256"]);
            assert_eq!(digest(&out.glb),out.proof["glbSha256"]);
            assert_eq!(fs::read(model.path(&dir)).unwrap(),original);
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(),before);
            eprintln!("native_character_part_transform_reopened_no_route_write_verified");
        }
        assert!(rig_approved.advance(&dir, &src).is_err());
        let masked=std::env::var_os("AETHERFLOW_QA_MASKED_WORKBENCH_FIXTURE_DIR");
        if let Some(out)=masked.clone().or_else(||std::env::var_os("AETHERFLOW_QA_NATIVE_WORKBENCH_SCOPED_FIXTURE_DIR")) {
            use super::super::polish::{setup_polish,polish_request};
            let out=PathBuf::from(out);
            let mut route=rig_approved.scan_textures(&dir).unwrap();
            let source=route.returned_rig().unwrap().model.sha256.clone();
            let mut masked_package=None;
            if masked.is_some(){
                use super::super::character_brush_book::{CharacterBrushBook,CharacterBrushQuery,read_drafts};
                use crate::workbench::{MapRequest,MapStatus};
                use crate::workbench_brush::{Mode,Pixel,Stroke};
                let inspected=super::super::inspect_character_workbench(&project.root,&project.info.id,&card.id,
                    route.revision,&source).unwrap();
                let map=inspected.inspection.materials.iter().enumerate().flat_map(|(i,m)|
                    m.bindings.iter().enumerate().filter(|(_,b)|b.status==MapStatus::Verified)
                        .map(move |(j,_)|(i,j))
                ).filter_map(|(i,j)|MapRequest::from_inspection(&inspected.inspection,i,j))
                    .find(|m|m.material=="OfflineTexture_head" && serde_json::to_value(m.channel).unwrap()=="base-color")
                    .unwrap();
                let book=CharacterBrushBook::load(&project.root,&project.info.id,&card.id,route.revision,&source,&map).unwrap();
                book.append(Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:8,y:8}]},(map.width,map.height)).unwrap();
                let query=CharacterBrushQuery{project_id:project.info.id.clone(),character_id:card.id.clone(),
                    expected_revision:route.revision,artifact_id:source.clone(),draft_sha256:None,stroke_offset:None,
                    stroke_limit:None,offset:0,limit:1};
                let draft=read_drafts(&project.root,&project.info.id,query).unwrap();
                let package_req=serde_json::from_value(json!({"projectId":project.info.id,"characterId":card.id,
                    "expectedRevision":route.revision,"artifactId":source,
                    "draftSha256":draft["data"]["drafts"][0]["draftSha256"],"note":"Verify one bounded pixel repair."})).unwrap();
                let package=super::super::registered_masked_request::prepare_character_masked(&project.root,&project.info.id,package_req).unwrap();
                route=Route::open(&dir).unwrap();
                masked_package=Some(package);
            }
            let target=route.texture_targets().unwrap().iter()
                .find(|t|t.material=="OfflineTexture_head" && t.channel=="base-color").unwrap();
            let target_name="Atelier_head";
            let request=serde_json::from_value(json!({"projectId":project.info.id,"id":card.id,
                "expectedRevision":route.revision,"artifactId":source,"expectedSourceHash":source,
                "purpose":"textures","note":"Replace one exact packed Base Color for the Blender QA fixture.",
                "targetObjects":[target_name],"maskedRequestId":masked_package.as_ref().map(|p|&p["requestId"])})).unwrap();
            let operation=super::super::begin_character_correction(&project.root,&project.info.id,request).unwrap();
            let managed=project.root.join(operation["workingCopy"]["relativePath"].as_str().unwrap());
            let work=base.join("qa-only-one-scoped-edit");
            fs::create_dir(&work).unwrap();
            setup_polish(&work).unwrap();
            let original=work.join("source.blend");
            let edit=work.join("outputs").join("edited.blend");
            let png=work.join("test-map.png");
            fs::copy(&managed,&original).unwrap();
            if let Some(package)=&masked_package {
                let mut image=image::open(project.root.join(package["original"]["file"].as_str().unwrap())).unwrap().into_rgba8();
                let stencil=image::open(project.root.join(package["mask"]["file"].as_str().unwrap())).unwrap().into_luma8();
                let (x,y,_)=stencil.enumerate_pixels().find(|(_,_,pixel)|pixel[0]==255).unwrap();
                image.get_pixel_mut(x,y)[0]^=0x30;
                image.save(&png).unwrap();
            } else {
                image::RgbImage::from_pixel(target.width,target.height,image::Rgb([187,67,26])).save(&png).unwrap();
            }
            let png_hash=digest(&fs::read(&png).unwrap());
            let report=polish_request(&work,"stage14_texture.py","apply",&json!({
                "input":original,"inputHash":source,"output":edit,"target":target,"png":png,"pngHash":png_hash
            })).unwrap();
            assert_ne!(report["outputHash"],source);
            fs::copy(edit,&managed).unwrap();
            let submit=serde_json::from_value(json!({"projectId":project.info.id,"id":card.id,
                "expectedRevision":route.revision,"operationId":operation["operationId"]})).unwrap();
            let saved=super::super::submit_character_workbench(&project.root,&project.info.id,submit).unwrap();
            assert_eq!(saved["status"],"pending-review");
            let next=Route::open(&dir).unwrap();
            assert!(next.scoped_workbench_reaudit_args(&project.root,&project.info.id,&card.id).is_some());
            fs::remove_file(&managed).unwrap();
            fs::write(out.join("scoped-project.path"),project.root.to_str().unwrap()).unwrap();
            let _=temp.keep();
            return;
        }
        let history=std::env::var_os("AETHERFLOW_QA_NATIVE_WORKBENCH_HISTORY_FIXTURE_DIR");
        if let Some(out)=history.clone().or_else(||std::env::var_os("AETHERFLOW_QA_NATIVE_WORKBENCH_REAUDIT_FIXTURE_DIR")) {
            use super::super::polish::{setup_polish,polish_request};
            let out=PathBuf::from(out);
            let mut route=rig_approved;
            let channels=if history.is_some(){&["base-color","normal"][..]}else{&["base-color"][..]};
            for channel in channels {
                route=route.scan_textures(&dir).unwrap();
                let target=route.texture_targets().unwrap().iter()
                    .find(|t|t.material=="OfflineTexture_head" && t.channel==*channel).unwrap();
                let working=route.prepare_character_correction(&dir,&base).unwrap();
                let work=base.join(format!("qa-only-{channel}-edit"));
                fs::create_dir(&work).unwrap();
                setup_polish(&work).unwrap();
                let original=work.join("source.blend");
                let edit=work.join("outputs").join("edited.blend");
                let png=work.join("test-map.png");
                let managed=working.directory.join("working.blend");
                fs::copy(&managed,&original).unwrap();
                let rgb=if *channel=="base-color"{[212,91,22]}else{[142,124,254]};
                image::RgbImage::from_pixel(target.width,target.height,image::Rgb(rgb)).save(&png).unwrap();
                let input_hash=route.texture_base().unwrap().0.sha256.clone();
                let png_hash=digest(&fs::read(&png).unwrap());
                let report=polish_request(&work,"stage14_texture.py","apply",&json!({
                    "input":original,"inputHash":input_hash,"output":edit,"target":target,"png":png,"pngHash":png_hash
                })).unwrap();
                assert_ne!(report["outputHash"],input_hash);
                fs::copy(edit,&managed).unwrap();
                route=route.submit_character_correction(&dir,&working.directory).unwrap();
                assert!(route.saved_workbench_reaudit_pins(&dir).is_some());
                if history.is_some(){
                    let hash=route.pending_character_correction().unwrap().model.sha256.clone();
                    route=route.review_character_correction(&dir,&hash,true).unwrap();
                }
                fs::remove_dir_all(&working.directory).unwrap();
            }
            fs::write(out.join("workbench-project.path"),project.root.to_str().unwrap()).unwrap();
            let _=temp.keep();
            return;
        }
        if let Some(output)=std::env::var_os("AETHERFLOW_QA_CHAR_INSPECT_FIXTURE_DIR"){
            let output=PathBuf::from(output);
            assert!(rig_approved.character_workbench_source_id().is_some());
            let snapshot=lib.backup(&project,Some(&output)).unwrap();
            fs::write(output.join("character-fixture.path"),snapshot.to_str().unwrap()).unwrap();
        }
        // The independent fixture is a direct map edit of the original rig.
        // The normal round trip still exercises Keep followed by a map edit.
        let texture_input=if std::env::var_os("AETHERFLOW_QA_TEXTURE_REAUDIT_FIXTURE_DIR").is_some() {
            rig_approved
        } else {
            let unchanged = rig_approved.repair_texture(&dir, None).unwrap();
            assert_eq!(
                unchanged.texture_candidate().unwrap().model.sha256,
                unchanged.returned_rig().unwrap().model.sha256
            );
            assert_eq!(unchanged.completed, 13);
            let audit = json_read(
                &unchanged.texture_candidate().unwrap().report.path(&dir),
                1 << 20,
            )
            .unwrap();
            assert_eq!(audit["choice"], "keep");
            assert_eq!(audit["packedPbrVerified"], true);
            unchanged

        };
        let scanned=texture_input.scan_textures(&dir).unwrap();
        let wanted = scanned
            .texture_targets()
            .unwrap()
            .iter()
            .position(|t| t.material == "OfflineTexture_head" && t.channel == "base-color")
            .unwrap();
        let wrong = base.join("bad-size.png");
        image::RgbImage::from_pixel(8, 16, image::Rgb([17, 80, 40]))
            .save(&wrong)
            .unwrap();
        assert!(
            scanned
                .repair_texture(&dir, Some((wanted, &wrong)))
                .unwrap_err()
                .contains("dimensions")
        );
        assert_eq!(Route::open(&dir).unwrap(), scanned);
        let color = base.join("new-color.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([251, 42, 18]))
            .save(&color)
            .unwrap();
        let painted = scanned
            .repair_texture(&dir, Some((wanted, &color)))
            .unwrap();
        assert_eq!(painted.completed, 13);
        let first = painted.texture_candidate().unwrap();
        assert_ne!(
            first.model.sha256,
            painted.returned_rig().unwrap().model.sha256
        );
        assert_eq!(first.target.as_ref().unwrap().channel, "base-color");
        if let Some(output)=std::env::var_os("AETHERFLOW_QA_TEXTURE_REAUDIT_FIXTURE_DIR") {
            let output=PathBuf::from(output);
            assert!(painted.saved_texture_reaudit_pins().is_some());
            let saved=lib.backup(&project,Some(&output)).unwrap();
            fs::write(output.join("texture-fixture.path"),saved.to_str().unwrap()).unwrap();
            return;
        }
        let scanned = painted.scan_textures(&dir).unwrap();
        let normal_id = scanned
            .texture_targets()
            .unwrap()
            .iter()
            .position(|t| t.material == "OfflineTexture_head" && t.channel == "normal")
            .unwrap();
        let normal = base.join("new-normal.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([142, 124, 254]))
            .save(&normal)
            .unwrap();
        let updated = scanned
            .repair_texture(&dir, Some((normal_id, &normal)))
            .unwrap();
        if let Some(output)=std::env::var_os("AETHERFLOW_QA_NORMAL_REAUDIT_FIXTURE_DIR") {
            let output=PathBuf::from(output);
            assert!(updated.saved_texture_reaudit_pins().is_some());
            let saved=lib.backup(&project,Some(&output)).unwrap();
            fs::write(output.join("normal-fixture.path"),saved.to_str().unwrap()).unwrap();
            return;
        }
        assert_eq!(
            updated
                .texture_candidate()
                .unwrap()
                .target
                .as_ref()
                .unwrap()
                .channel,
            "normal"
        );
        let exported = updated.export_texture_evidence(&dir, &base).unwrap();
        let proof = json_read(&exported.join("texture-repair-audit.json"), 1 << 20).unwrap();
        assert_eq!(proof["choice"], "replaced");
        assert_eq!(proof["sourceHash"], first.model.sha256);
        assert_eq!(proof["geometryUvAndRigPreserved"], true);
        assert_eq!(proof["otherMaterialGraphsPreserved"], true);
        assert_eq!(proof["mapSha256"], digest(&fs::read(&normal).unwrap()));
        assert_ne!(
            updated.texture_candidate().unwrap().preview.sha256,
            first.preview.sha256
        );
        assert_eq!(
            updated.texture_candidate().unwrap().before_preview.sha256,
            first.preview.sha256
        );
        let texture_ready = updated.advance(&dir, &src).unwrap();
        assert_eq!(texture_ready.completed, 14);
        assert!(texture_ready.advance(&dir, &src).is_err());
        assert!(
            texture_ready.cleanup_weights(&dir, true).is_err(),
            "an already compliant skin does not need edits"
        );
        let keep = texture_ready.cleanup_weights(&dir, false).unwrap();
        let k = keep.weight_candidate().unwrap();
        assert_eq!(k.changed_vertices, 0);
        assert_eq!(
            k.model.sha256,
            texture_ready.texture_candidate().unwrap().model.sha256
        );
        let compliant = keep.advance(&dir, &src).unwrap();
        assert_eq!(compliant.completed, 15);

        let multi = base.join("multi-rig");
        fs::create_dir(&multi).unwrap();
        let mut args = static_args.to_vec();
        args.extend([source_file.as_os_str(), multi.as_os_str(), "multi".as_ref()]);
        run_blender(
            &base,
            &args,
            "multibone-fixture.log",
            Duration::from_secs(60),
        )
        .unwrap();
        let earlier = compliant.reopen(&dir, 12).unwrap();
        assert!(earlier.weight_candidate().is_none());
        let raw = earlier
            .capture_rig_return(&dir, &multi.join("offline-rig-return.fbx"))
            .unwrap();
        let return_multi = raw
            .verify_staged_rig(&dir, &raw.staged_rig_fbx().unwrap().sha256)
            .unwrap();
        assert_eq!(return_multi.returned_rig().unwrap().max_influences, 6);
        let accepted = return_multi.advance(&dir, &src).unwrap();
        let tex = accepted
            .repair_texture(&dir, None)
            .unwrap()
            .advance(&dir, &src)
            .unwrap();
        assert!(
            tex.cleanup_weights(&dir, false).is_err(),
            "The keep path must not bypass the four-influence limit."
        );
        assert_eq!(Route::open(&dir).unwrap(), tex);
        if let Some(output)=std::env::var_os("AETHERFLOW_QA_JOINED_WEIGHT_FIXTURE_DIR") {
            let output=PathBuf::from(output);
            let list=base.join("approved-weight-meshes.json");
            let blend=tex.texture_candidate().unwrap().model.path(&dir);
            run_blender(&base,&[
                std::ffi::OsStr::new("--background"),std::ffi::OsStr::new("--factory-startup"),
                std::ffi::OsStr::new("--disable-autoexec"),std::ffi::OsStr::new("--python-exit-code"),
                std::ffi::OsStr::new("2"),blend.as_os_str(),std::ffi::OsStr::new("--python-expr"),
                std::ffi::OsStr::new("import bpy,json,sys; from pathlib import Path; Path(sys.argv[-1]).write_text(json.dumps(sorted(o.name for o in bpy.context.scene.objects if o.type == 'MESH')),encoding='utf-8')"),
                std::ffi::OsStr::new("--"),list.as_os_str(),
            ],"joined-weight-fixture-meshes.log",Duration::from_secs(60)).unwrap();
            let names:Vec<String>=serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
            assert!(names.len()>=2,"need an actual multi-mesh rig: {names:?}");
            let req=serde_json::from_value(json!({"projectId":project.info.id,"id":card.id,
                "expectedRevision":tex.revision,"expectedTextureSha256":tex.texture_candidate().unwrap().model.sha256,
                "objects":names})).unwrap();
            let receipt=super::super::rigged_join::prepare_character(&project.root,&project.info.id,req).unwrap();
            let key=receipt["joinAuditSha256"].as_str().unwrap();
            let with_join=Route::open(&dir).unwrap().select_joined_weight_input(&dir,Some(key)).unwrap();
            assert_eq!(with_join.joined_weight_audit(),Some(key));
            let weight=with_join.cleanup_weights(&dir,true).unwrap();
            let candidate=weight.weight_candidate().unwrap();
            assert_eq!((candidate.before_max,candidate.after_max),(6,4));
            assert_ne!(candidate.model.sha256,tex.texture_candidate().unwrap().model.sha256);
            let saved=lib.backup(&project,Some(&output)).unwrap();
            fs::write(output.join("joined-weight-fixture.path"),saved.to_str().unwrap()).unwrap();
            return;
        }
        let capped = tex.cleanup_weights(&dir, true).unwrap();
        let c = capped.weight_candidate().unwrap();
        assert_eq!((c.before_max, c.after_max), (6, 4));
        assert_eq!(c.changed_vertices, 4);
        assert_eq!(c.vertices, 12);
        if let Some(output) = std::env::var_os("AETHERFLOW_QA_WEIGHT_FIXTURE_DIR") {
            let output=PathBuf::from(output);
            assert!(capped.saved_weight_preview_retry_pins().is_some(),
                "The real capped Weight candidate must have a distinct unjoined preview.");
            let snapshot=lib.backup(&project,Some(&output)).unwrap();
            fs::write(output.join("fixture.path"), snapshot.to_str().unwrap()).unwrap();
        }
        assert_ne!(
            c.model.sha256,
            tex.texture_candidate().unwrap().model.sha256
        );
        let evidence = capped.export_weight_evidence(&dir, &base).unwrap();
        let proof = json_read(&evidence.join("weight-audit.json"), 1 << 20).unwrap();
        assert_eq!(proof["choice"], "cap");
        assert_eq!(proof["changedVertices"], 4);
        assert_eq!(proof["untouchedRowsPreserved"], true);
        assert_eq!(proof["exactWeightRowsVerified"], true);
        assert_eq!(proof["nonWeightStatePreserved"], true);
        assert_eq!(proof["deformationQualityVerified"], false);
        let ready = capped.advance(&dir, &src).unwrap();
        assert_eq!(ready.completed, 15);
        assert!(!dir.join("review.json").exists());
        // The Weight fixture ends here; final export is a separate test scope.
        if std::env::var_os("AETHERFLOW_QA_WEIGHT_FIXTURE_DIR").is_some() {
            return;
        }

        assert!(ready.advance(&dir, &src).is_err());
        assert!(ready.export_final(&dir, &base).is_err());
        let final_candidate = ready.prepare_final(&dir).unwrap();
        if let Some(output)=std::env::var_os("AETHERFLOW_QA_FINAL_REAUDIT_FIXTURE_DIR") {
            let output=PathBuf::from(output);
            assert!(final_candidate.final_reaudit_pins().is_some());
            let saved=lib.backup(&project,Some(&output)).unwrap();
            fs::write(output.join("final-fixture.path"),saved.to_str().unwrap()).unwrap();
            return;
        }
        assert_eq!(final_candidate.completed, 15);
        assert!(final_candidate.export_final(&dir, &base).is_err());
        let c = final_candidate.final_candidate().unwrap();
        let file = c.glb.path(&dir);
        let exact = fs::read(&file).unwrap();
        let mut changed = exact.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        fs::write(&file, changed).unwrap();
        assert!(final_candidate.advance(&dir, &src).is_err());
        assert_eq!(Route::open(&dir).unwrap(), final_candidate);
        fs::write(&file, &exact).unwrap();
        let done = final_candidate.advance(&dir, &src).unwrap();
        assert_eq!(done.completed, 16);
        let package = done.export_final(&dir, &base).unwrap();
        assert_eq!(fs::read(package.join("character.glb")).unwrap(), exact);
        assert_eq!(
            fs::read(package.join("character-source.blend")).unwrap(),
            fs::read(ready.weight_candidate().unwrap().model.path(&dir)).unwrap()
        );
        let proof = json_read(&package.join("final-validation-report.json"), 2 << 20).unwrap();
        assert_eq!(proof["audit"]["details"]["fullMaterialEquivalence"], true);
        assert_eq!(proof["unityImportVerified"], false);
        assert!(ready.prepare_final(&dir).is_err());

        let cid = &cat.selected().unwrap().id;
        assert!(ready.issue_final_delivery(&project.root, &project.info.id, cid, &base).is_err());
        let issued = done.issue_final_delivery(&project.root, &project.info.id, cid, &base).unwrap();
        let receipt = super::final_deliveries(&project.root, &project.info.id, cid).unwrap().remove(0);
        assert!(done.recover_final_delivery(&project.root, &project.info.id, cid, &receipt.id, &project.root).is_err());
        let check_package = |a: &Path, b: &Path| {
            for f in ["character.glb", "character-source.blend", "final-validation-report.json", "manifest.json"] {
                assert_eq!(fs::read(a.join(f)).unwrap(), fs::read(b.join(f)).unwrap(), "{f}");
            }
        };
        check_package(&package, &issued);
        fs::remove_dir_all(issued).unwrap(); // disposable exact target which we just created

        let snap = lib.backup(&project, None).unwrap();
        let portable = lib.restore(&snap).unwrap();
        let restore_dir = cat.selected().unwrap().path(&portable.root);
        let restored = Route::open(&restore_dir).unwrap();
        assert_eq!(restored, done);
        restored.verify_final(&restore_dir).unwrap();
        let from_backup = restored.recover_final_delivery(&portable.root, &portable.info.id, cid, &receipt.id, &base).unwrap();
        check_package(&package, &from_backup);

        let reopened = done.reopen(&dir, 7).unwrap();
        assert!(reopened.final_candidate().is_none());
        assert!(
            reopened
                .final_artifacts()
                .any(|a| a.original == "final-validation-report.json")
        );
        assert!(reopened.export_final(&dir, &base).is_err());
        assert!(done.recover_final_delivery(&project.root, &project.info.id, cid, &receipt.id, &base).is_err());
        let from_history = reopened.recover_final_delivery(&project.root, &project.info.id, cid, &receipt.id, &base).unwrap();
        check_package(&package, &from_history);
        assert_eq!(Route::open(&dir).unwrap(), reopened);
        assert!(reopened.group_run().is_none());
        assert!(reopened.get(Slot::Texture(0, Face::Front)).is_none());
        assert_eq!(reopened.component_count(), Some(4));
        assert_eq!(reopened.groups.runs.len(), 1);
        assert!(reopened.assembly().is_none());
        assert!(reopened.fitted().is_none());
        assert!(reopened.rig_source().is_none());
        assert!(reopened.rig_handoff_receipt().is_none());
        assert!(reopened.returned_rig().is_none());
        assert!(reopened.texture_candidate().is_none());
        assert!(reopened.weight_candidate().is_none());
        assert!(
            reopened
                .weight_artifacts()
                .any(|a| a.original == "weight-audit.json")
        );
        assert!(!reopened.polish_artifacts().collect::<Vec<_>>().is_empty());
        assert!(
            reopened
                .rig_artifacts()
                .any(|a| a.original == "rig-audit.json")
        );
        assert!(!reopened.rig_artifacts().collect::<Vec<_>>().is_empty());
        assert!(reopened.get(Slot::Return(0)).is_none());
        assert!(!reopened.assembly_artifacts().collect::<Vec<_>>().is_empty());
    }
}
