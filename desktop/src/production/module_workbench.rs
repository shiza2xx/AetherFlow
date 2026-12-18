//! Position-only Module copy with separate user-picked and managed custody. All Blender input is a private snapshot;
//! the caller still owns project admission, the Book writer and human review.
use super::{
    MAX_MODEL, R,
    asset_copy_audit::{GeometryScope, audit_geometry_files, verify_geometry_return},
    asset_geometry_candidate::candidate_glb,
    asset_working_copy::{closed_static, verified_baseline},
    digest,
    local_blender_editor::{Editor, EditorOpen, WORKING, outside_folder},
    publish_reference_folder, valid_digest,
};
use crate::{projects, viewer_inspect::same_object};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const SCHEMA: &str = "aetherflow-module-position-working-copy-v1";
const MANIFEST: &str = "manifest.json";
const VERIFY: &str = "verification.json";
const BASE: &str = "baseline.blend";
const GLB: &str = "source.glb";
const OLD_BLEND: &str = "working.blend1";
const JSON_MAX: u64 = 2 * 1024 * 1024;
const MANIFEST_MAX: u64 = 16 * 1024;
pub(crate) const MODULE_NOTE_BYTES: usize = 2000;
const CHANGED: &str = "The exact Module working copy or its files changed. Check the saved folder.";
const DEST_CHANGED: &str = "The chosen Module working-copy folder changed. Choose it again.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ModuleWorkBinding {
    pub project: String,
    pub job: String,
    pub workflow: String,
    pub revision: u64,
    pub generation: u64,
    pub item: Uuid,
    pub parent: Uuid,
    pub lineage: String,
    pub source_sha256: String,
    pub source_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ModuleWorkTarget {
    pub node: usize,
    pub name: String,
}

fn object_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !name.chars().any(char::is_control)
}

pub(crate) fn module_work_note(note: &str) -> R<&str> {
    let note = note.trim();
    if note.is_empty()
        || note.len() > MODULE_NOTE_BYTES
        || note
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return Err("Enter a short edit note (1–2000 UTF-8 bytes).".into());
    }
    Ok(note)
}

fn check_source(binding: &ModuleWorkBinding, source: &[u8]) -> R<()> {
    if !(1..=MAX_MODEL).contains(&binding.source_bytes)
        || source.len() as u64 != binding.source_bytes
        || digest(source) != binding.source_sha256
    {
        return Err("The exact approved Module GLB changed.".into());
    }
    closed_static(source)
}

/// Exact source node names and dense individually owned POSITION accessors.
/// The real Blender mapping is still verified on return, never inferred here.
pub(crate) fn module_work_targets(
    binding: &ModuleWorkBinding,
    source: &[u8],
) -> R<Vec<ModuleWorkTarget>> {
    check_source(binding, source)?;
    let doc = gltf::Gltf::from_slice(source).map_err(|_| "Invalid exact Module GLB.")?;
    if doc.nodes().len() > 2048 {
        return Err("The Module Workbench supports at most 2,048 source nodes.".into());
    }
    let mut accessors = BTreeMap::<usize, usize>::new();
    let mut mesh_uses = BTreeMap::<usize, usize>::new();
    let mut names = BTreeMap::<&str, usize>::new();
    for node in doc.nodes() {
        if let Some(mesh) = node.mesh() {
            *mesh_uses.entry(mesh.index()).or_default() += 1;
        }
        if let Some(name) = node.name() {
            *names.entry(name).or_default() += 1;
        }
    }
    for p in doc.meshes().flat_map(|m| m.primitives()) {
        for (_, a) in p.attributes() {
            *accessors.entry(a.index()).or_default() += 1;
        }
        if let Some(a) = p.indices() {
            *accessors.entry(a.index()).or_default() += 1;
        }
    }
    let mut targets = Vec::new();
    for node in doc.nodes() {
        let Some(mesh) = node
            .mesh()
            .filter(|m| mesh_uses.get(&m.index()) == Some(&1))
        else {
            continue;
        };
        let Some(name) = node
            .name()
            .filter(|n| object_name(n) && names.get(n) == Some(&1))
        else {
            continue;
        };
        let mut count = 0usize;
        if mesh.primitives().len() == 0
            || !mesh.primitives().all(|primitive| {
                let Some(a) = primitive.get(&gltf::mesh::Semantic::Positions) else {
                    return false;
                };
                count = count.saturating_add(a.count());
                count <= 750_000
                    && a.count() > 0
                    && accessors.get(&a.index()) == Some(&1)
                    && a.data_type() == gltf::accessor::DataType::F32
                    && a.dimensions() == gltf::accessor::Dimensions::Vec3
                    && a.view().is_some()
                    && a.sparse().is_none()
                    && !a.normalized()
            })
        {
            continue;
        }
        targets.push(ModuleWorkTarget {
            node: node.index(),
            name: name.into(),
        });
    }
    if targets.is_empty() {
        return Err(
            "No exact named Module mesh has independently owned dense POSITION data.".into(),
        );
    }
    Ok(targets)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pin {
    bytes: u64,
    sha256: String,
}

impl Pin {
    fn new(raw: &[u8]) -> Self {
        Self {
            bytes: raw.len() as u64,
            sha256: digest(raw),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    format: String,
    binding: ModuleWorkBinding,
    target: ModuleWorkTarget,
    note: String,
    source_scene_sha256: String,
    files: BTreeMap<String, Pin>,
}

fn member(folder: &Path, name: &str) -> R<fs::File> {
    projects::open_regular_member(folder, Path::new(name)).map_err(|_| CHANGED.into())
}

#[derive(Clone)]
enum ModuleCustody {
    External,
    Managed { parent: PathBuf },
}

fn managed_parent(root: &Path, binding: &ModuleWorkBinding) -> R<PathBuf> {
    let suffix = binding.job.strip_prefix("asset-studio-job-")
        .filter(|_| crate::asset_studio_jobs::valid_id(&binding.job))
        .ok_or("The saved Module job ID is invalid.")?;
    if binding.workflow.strip_prefix("asset-studio-workflow-") != Some(suffix)
        || binding.item.is_nil() || binding.parent.is_nil()
    {
        return Err("The saved Module scope is invalid.".into());
    }
    Ok(root.join("asset-module-workbench").join(&binding.job).join(binding.item.to_string()))
}

impl ModuleCustody {
    fn directory(&self, root: &Path, path: &Path) -> R<PathBuf> {
        match self {
            Self::External => outside_folder(path, root),
            Self::Managed { parent } => {
                if path != parent && path.parent() != Some(parent.as_path()) {
                    return Err(DEST_CHANGED.into());
                }
                let relative = path.strip_prefix(root).map_err(|_| DEST_CHANGED)?;
                if !projects::checked(root, relative)?.is_some_and(|m| m.is_dir())
                    || projects::directory(path)? != path
                {
                    return Err(DEST_CHANGED.into());
                }
                Ok(path.into())
            }
        }
    }
}

#[derive(Clone)]
struct Seal {
    root: PathBuf,
    custody: ModuleCustody,
    folder: PathBuf,
    dir: Metadata,
    files: Vec<(&'static str, Metadata)>,
}

impl Seal {
    fn recheck(&self) -> R<()> {
        if self.custody.directory(&self.root, &self.folder)? != self.folder
            || !same_object(
                &self.dir,
                &fs::symlink_metadata(&self.folder).map_err(|_| CHANGED)?,
            )
        {
            return Err(CHANGED.into());
        }
        for &(name, ref expected) in &self.files {
            if !same_object(
                expected,
                &member(&self.folder, name)?
                    .metadata()
                    .map_err(|_| CHANGED)?,
            ) {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    fn read(&mut self, name: &'static str, cap: u64, sink: impl Write) -> R<Pin> {
        let file = member(&self.folder, name)?;
        let stamp = file.metadata().map_err(|_| CHANGED)?;
        if !(1..=cap).contains(&stamp.len()) {
            return Err("A Module working-copy file is empty or over its size limit.".into());
        }
        let (bytes, sha256) = projects::stream(file, sink, stamp.len()).map_err(|_| CHANGED)?;
        self.files.push((name, stamp));
        self.recheck()?;
        Ok(Pin { bytes, sha256 })
    }

    fn read_blend(&mut self, name: &'static str, work: Option<&Path>) -> R<Pin> {
        let file = member(&self.folder, name)?;
        let first = file.metadata().map_err(|_| CHANGED)?;
        let mut header = [0; 7];
        (&file).read_exact(&mut header).map_err(|_| CHANGED)?;
        if &header != b"BLENDER" && !header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            return Err("Choose a saved Blender 5.x working copy.".into());
        }
        self.files.push((name, first));
        let result = if let Some(work) = work {
            let output = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(work.join(name))
                .map_err(|_| "Cannot stage the private BLEND snapshot.")?;
            self.read(name, MAX_MODEL, output)?
        } else {
            self.read(name, MAX_MODEL, io::sink())?
        };
        Ok(result)
    }
}

struct Checked {
    manifest: Manifest,
    working: Pin,
    seal: Seal,
}

fn fixed_members(folder: &Path, fresh: bool) -> R<()> {
    let mut actual = fs::read_dir(folder)
        .map_err(|_| CHANGED)?
        .take(7)
        .map(|r| r.map(|e| e.file_name()))
        .collect::<io::Result<BTreeSet<_>>>()
        .map_err(|_| CHANGED)?;
    if !fresh && actual.remove(std::ffi::OsStr::new(OLD_BLEND)) {
        let backup = member(folder, OLD_BLEND)?;
        if backup.metadata().map_err(|_| CHANGED)?.len() > MAX_MODEL {
            return Err(CHANGED.into());
        }
    }
    let required = [MANIFEST, VERIFY, BASE, GLB, WORKING].map(std::ffi::OsString::from);
    if actual != required.into_iter().collect::<BTreeSet<_>>() {
        return Err("Choose the exact Module package. Only working.blend and its fixed Blender backup may change.".into());
    }
    Ok(())
}

fn inspect(
    root: &Path,
    path: &Path,
    binding: &ModuleWorkBinding,
    fresh: bool,
    scratch: Option<&Path>,
    custody: &ModuleCustody,
) -> R<Checked> {
    if !path.is_absolute() {
        return Err("Choose the full path of a Module working-copy folder.".into());
    }
    let folder = custody.directory(root, path)?;
    let mut seal = Seal {
        root: root.into(),
        custody: custody.clone(),
        dir: fs::symlink_metadata(&folder).map_err(|_| CHANGED)?,
        folder,
        files: Vec::new(),
    };
    fixed_members(&seal.folder, fresh)?;
    let mut raw = Vec::new();
    seal.read(MANIFEST, MANIFEST_MAX, &mut raw)?;
    let manifest: Manifest =
        serde_json::from_slice(&raw).map_err(|_| "Invalid Module working-copy manifest.")?;
    if manifest.format != SCHEMA
        || &manifest.binding != binding
        || !object_name(&manifest.target.name)
        || module_work_note(&manifest.note) != Ok(manifest.note.as_str())
        || !valid_digest(&manifest.source_scene_sha256)
        || manifest
            .files
            .keys()
            .map(String::as_str)
            .ne([BASE, GLB, VERIFY, WORKING])
    {
        return Err("This working copy does not belong to the exact active Module, references and job revision.".into());
    }
    let source = seal.read(GLB, MAX_MODEL, io::sink())?;
    if source != manifest.files[GLB]
        || source.bytes != binding.source_bytes
        || source.sha256 != binding.source_sha256
    {
        return Err("The working copy's source GLB is not the exact approved Module.".into());
    }
    let mut verification = Vec::new();
    let proof_pin = seal.read(VERIFY, JSON_MAX, &mut verification)?;
    let proof: Value = serde_json::from_slice(&verification).map_err(|_| CHANGED)?;
    let baseline = seal.read_blend(BASE, scratch)?;
    if proof_pin != manifest.files[VERIFY]
        || baseline != manifest.files[BASE]
        || manifest.files[WORKING] != baseline
        || proof["format"] != 1
        || proof["mode"] != "verify-asset-blend"
        || proof["autoexec"] != "disabled"
        || proof["blenderReopened"] != true
        || proof["geometryUvNormalsMaterialNamesVerified"] != true
        || proof["sourceHash"] != binding.source_sha256
        || proof["outputHash"] != baseline.sha256
        || proof["sourceSceneSha256"] != manifest.source_scene_sha256
        || !proof["objectNames"]
            .as_array()
            .is_some_and(|o| o.iter().any(|n| n == &manifest.target.name))
    {
        return Err("The verified Module baseline or its protected evidence changed.".into());
    }
    let working = seal.read_blend(WORKING, scratch)?;
    if fresh && working != baseline {
        return Err(
            "The working copy has edits. Submit it for audit instead of opening a fresh copy."
                .into(),
        );
    }
    fixed_members(&seal.folder, fresh)?;
    seal.recheck()?;
    Ok(Checked {
        manifest,
        working,
        seal,
    })
}

fn write(path: &Path, data: &[u8]) -> R<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| "Cannot create an exact Module working-copy file.")?;
    file.write_all(data)
        .and_then(|_| file.sync_all())
        .map_err(|_| "Cannot save the Module working copy.".into())
}

struct LocalDirectory {
    path: PathBuf,
    custody: ModuleCustody,
    handle: fs::File,
}

impl LocalDirectory {
    fn capture(root: &Path, path: &Path, custody: ModuleCustody) -> R<Self> {
        let path = custody.directory(root, path)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // BACKUP_SEMANTICS permits a directory handle;
            // OPEN_REPARSE_POINT does not follow a replaced junction/leaf.
            options.custom_flags(0x0200_0000 | 0x0020_0000);
        }
        let handle = options.open(&path).map_err(|_| DEST_CHANGED)?;
        let directory = Self { path, custody, handle };
        directory.recheck(root)?;
        Ok(directory)
    }

    fn recheck(&self, root: &Path) -> R<()> {
        if self.custody.directory(root, &self.path).ok().as_deref() != Some(&self.path) {
            return Err(DEST_CHANGED.into());
        }
        let opened = self.handle.metadata().map_err(|_| DEST_CHANGED)?;
        let live = fs::symlink_metadata(&self.path).map_err(|_| DEST_CHANGED)?;
        // The open handle observes our own directory-member updates as well.
        // A fresh regular directory at the same path cannot inherit this pin.
        if !projects::ordinary(&opened)
            || !opened.is_dir()
            || !projects::ordinary(&live)
            || !live.is_dir()
            || !same_object(&opened, &live)
        {
            return Err(DEST_CHANGED.into());
        }
        Ok(())
    }
}

/// Captured when the native picker returns, before starting any project reads
/// or Blender work that could leave the selected path text stale.
pub(crate) struct ModuleWorkDestination {
    root: PathBuf,
    folder: LocalDirectory,
    operation: Option<Uuid>,
}

impl ModuleWorkDestination {
    pub(crate) fn choose(root: &Path, path: &Path) -> R<Self> {
        Ok(Self {
            root: root.into(),
            folder: LocalDirectory::capture(root, path, ModuleCustody::External)?,
            operation: None,
        })
    }

    /// App-owned directory under one validated job and item. No caller path.
    pub(crate) fn managed(root: &Path, binding: &ModuleWorkBinding) -> R<Self> {
        let fixed = managed_parent(root, binding)?;
        let mut parent = root.to_path_buf();
        for name in fixed.strip_prefix(root).map_err(|_| DEST_CHANGED)?.components() {
            parent.push(name.as_os_str());
            if projects::checked(root, parent.strip_prefix(root).map_err(|_| DEST_CHANGED)?)?.is_none() {
                match fs::create_dir(&parent) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(_) => return Err(DEST_CHANGED.into()),
                }
            }
            if projects::directory(&parent)? != parent {
                return Err(DEST_CHANGED.into());
            }
        }
        let folder = LocalDirectory::capture(root, &parent, ModuleCustody::Managed { parent: parent.clone() })?;
        Ok(Self { root: root.into(), folder, operation: Some(Uuid::new_v4()) })
    }

    pub(crate) fn recheck(&self, root: &Path) -> R<()> {
        if self.root != root {
            return Err(DEST_CHANGED.into());
        }
        self.folder.recheck(root)
    }
}

struct LocalStage {
    dest: ModuleWorkDestination,
    directory: LocalDirectory,
    owned: Option<tempfile::TempDir>,
}

impl LocalStage {
    fn start(dest: ModuleWorkDestination) -> R<Self> {
        dest.recheck(&dest.root)?;
        let owned = tempfile::Builder::new()
            .prefix(".Module-Working-Copy-")
            .tempdir_in(&dest.folder.path)
            .map_err(|_| "Cannot stage the working copy in the chosen folder.")?;
        if let Ok(directory) = LocalDirectory::capture(&dest.root, owned.path(), dest.folder.custody.clone())
            && dest.recheck(&dest.root).is_ok()
        {
            return Ok(Self {
                dest,
                directory,
                owned: Some(owned),
            });
        }
        // Don't delete recursively through a path we can no longer verify.
        // Nothing has been written to this private staging folder yet.
        let _ = owned.keep();
        Err(DEST_CHANGED.into())
    }

    fn checked(&self) -> R<&Path> {
        self.dest.recheck(&self.dest.root)?;
        self.directory.recheck(&self.dest.root)?;
        Ok(&self.directory.path)
    }
}

impl Drop for LocalStage {
    fn drop(&mut self) {
        if self.owned.is_some()
            && self.checked().is_err()
            && let Some(owned) = self.owned.take()
        {
            // If the user/OS moved an ancestor, never clean up its substitute.
            let _ = owned.keep();
        }
    }
}

pub(crate) struct StagedModuleCopy {
    staged: LocalStage,
    manifest: Manifest,
    ready: Seal,
}

pub(crate) fn stage_module_working_copy(
    root: &Path,
    binding: &ModuleWorkBinding,
    target: &ModuleWorkTarget,
    note: &str,
    source: &[u8],
    dest: ModuleWorkDestination,
) -> R<StagedModuleCopy> {
    dest.recheck(root)?;
    let note = module_work_note(note)?;
    if !module_work_targets(binding, source)?.contains(target) {
        return Err("Select one exact supported mesh on the approved Module.".into());
    }
    let baseline = verified_baseline(source, &binding.source_sha256, true)?;
    if !baseline.proof["objectNames"]
        .as_array()
        .is_some_and(|o| o.iter().any(|n| n == &target.name))
    {
        return Err("Blender did not reopen the exact selected mesh name.".into());
    }
    let verification = serde_json::to_vec_pretty(&baseline.proof).map_err(|_| CHANGED)?;
    let stage = LocalStage::start(dest)?;
    let mut files = BTreeMap::new();
    for (name, bytes) in [
        (BASE, baseline.raw.as_slice()),
        (GLB, source),
        (VERIFY, &verification),
        (WORKING, &baseline.raw),
    ] {
        write(&stage.checked()?.join(name), bytes)?;
        files.insert(name.into(), Pin::new(bytes));
    }
    if files[BASE].sha256 != baseline.output_hash {
        return Err("The new Module baseline failed its exact byte check.".into());
    }
    let manifest = Manifest {
        format: SCHEMA.into(),
        binding: binding.clone(),
        target: target.clone(),
        note: note.into(),
        source_scene_sha256: baseline.scene_hash,
        files,
    };
    let raw = serde_json::to_vec_pretty(&manifest).map_err(|_| CHANGED)?;
    write(&stage.checked()?.join(MANIFEST), &raw)?;
    let checked = inspect(root, stage.checked()?, binding, true, None, &stage.directory.custody)?;
    if checked.manifest != manifest {
        return Err(CHANGED.into());
    }
    Ok(StagedModuleCopy {
        staged: stage,
        manifest,
        ready: checked.seal,
    })
}

impl StagedModuleCopy {
    pub(crate) fn publish(mut self, admit: impl FnOnce() -> R<()>) -> R<ModuleWorkingCopy> {
        let root = &self.staged.dest.root;
        let dest = &self.staged.dest.folder.path;
        let temp = self.staged.checked()?;
        let token = temp
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix('.'))
            .ok_or("Missing staged Module folder identity.")?;
        let directory = match self.staged.dest.operation {
            Some(id) => dest.join(id.to_string()),
            None => dest.join(token),
        };
        projects::sync_dir(temp);
        self.ready.recheck()?;
        admit()?;
        self.staged.checked()?;
        let result = if self.staged.dest.operation.is_some() {
            let parent_stamp = self.staged.dest.folder.handle.metadata().map_err(|_| DEST_CHANGED)?;
            super::manual_view_prompts::publish_reference_folder_checked(temp, &directory, &parent_stamp)
        } else {
            publish_reference_folder(temp, &directory)
        };
        result.map_err(
            |_| "Could not publish the Module working copy without replacing another folder.",
        )?;
        let _ = self.staged.owned.take().unwrap().keep();
        self.staged.dest.recheck(root)?;
        projects::sync_dir(dest);
        let mut fresh = self.ready;
        fresh.folder = fresh.custody.directory(root, &directory)?;
        fresh.dir = fs::symlink_metadata(&fresh.folder).map_err(|_| CHANGED)?;
        // The atomic rename changes the directory's own timestamp. Its exact
        // member set and the previously checked objects must remain unchanged.
        fixed_members(&fresh.folder, true)?;
        fresh.recheck()?;
        Ok(ModuleWorkingCopy {
            directory,
            custody: self.staged.dest.folder.custody.clone(),
            operation: self.staged.dest.operation,
            managed_return: None,
            manifest: self.manifest,
            fresh: Some(fresh),
        })
    }
}

pub(crate) struct ModuleWorkingCopy {
    pub directory: PathBuf,
    custody: ModuleCustody,
    operation: Option<Uuid>,
    managed_return: Option<(Seal, Pin)>,
    manifest: Manifest,
    fresh: Option<Seal>,
}

impl ModuleWorkingCopy {
    pub(crate) fn managed_context(&self, root: &Path) -> R<Value> {
        let operation = self.operation.ok_or("This is not an app-owned Module operation.")?;
        let seal = self.fresh.as_ref().ok_or(CHANGED)?;
        seal.recheck()?;
        let path = self.directory.strip_prefix(root).map_err(|_| CHANGED)?
            .to_str().ok_or(CHANGED)?.replace(std::path::MAIN_SEPARATOR, "/");
        let mut lease = seal.clone();
        let manifest = lease.read(MANIFEST, MANIFEST_MAX, io::sink())?;
        let expected = serde_json::to_vec_pretty(&self.manifest).map_err(|_| CHANGED)?;
        if manifest != Pin::new(&expected) {
            return Err(CHANGED.into());
        }
        Ok(serde_json::json!({
            "operationId":operation,"manifestSha256":manifest.sha256,
            "workingSha256":self.manifest.files[WORKING].sha256,
            "packageDirectory":path,
            "workingRelativePath":format!("{path}/{WORKING}"),
            "baselineRelativePath":format!("{path}/{BASE}"),
            "sourceSha256":self.manifest.binding.source_sha256,
            "acceptedCandidateId":self.manifest.binding.parent,
            "target":self.manifest.target,
        }))
    }

    pub(crate) fn target(&self) -> &ModuleWorkTarget {
        &self.manifest.target
    }
    pub(crate) fn note(&self) -> &str {
        &self.manifest.note
    }
    pub(crate) fn can_open(&self) -> bool {
        self.fresh.is_some() || self.managed_return.is_some()
    }

    pub(crate) fn managed_operation(&self) -> Option<Uuid> {
        self.operation.filter(|_| self.managed_return.is_some())
    }
}

pub(crate) fn select_module_working_copy(
    root: &Path,
    binding: &ModuleWorkBinding,
    targets: &[ModuleWorkTarget],
    folder: &Path,
) -> R<ModuleWorkingCopy> {
    let captured = inspect(root, folder, binding, false, None, &ModuleCustody::External)?;
    if !targets.contains(&captured.manifest.target) {
        return Err("The saved folder has no exact supported target on the current Module.".into());
    }
    Ok(ModuleWorkingCopy {
        directory: captured.seal.folder,
        custody: ModuleCustody::External,
        operation: None,
        managed_return: None,
        manifest: captured.manifest,
        fresh: None,
    })
}

/// Reacquire only a previously prepared operation in the active item's
/// app-owned namespace; edited bytes are never chosen by path.
pub(crate) fn select_managed_module_working_copy(
    root: &Path,
    binding: &ModuleWorkBinding,
    targets: &[ModuleWorkTarget],
    operation: Uuid,
    manifest_sha256: &str,
    working_sha256: &str,
) -> R<ModuleWorkingCopy> {
    if operation.is_nil() || !valid_digest(manifest_sha256) || !valid_digest(working_sha256) {
        return Err("Use the exact managed Module operation, manifest and working BLEND SHA-256.".into());
    }
    let parent = managed_parent(root, binding)?;
    let directory = parent.join(operation.to_string());
    let custody = ModuleCustody::Managed { parent };
    let mut captured = inspect(root, &directory, binding, false, None, &custody)?;
    let manifest = captured.seal.read(MANIFEST, MANIFEST_MAX, io::sink())?;
    if manifest.sha256 != manifest_sha256
        || captured.working.sha256 != working_sha256
        || !targets.contains(&captured.manifest.target)
    {
        return Err("The managed Module operation, manifest or working BLEND no longer matches.".into());
    }
    let working = captured.working;
    Ok(ModuleWorkingCopy {
        directory,
        custody,
        operation: Some(operation),
        managed_return: Some((captured.seal, working)),
        manifest: captured.manifest,
        fresh: None,
    })
}

pub(crate) struct ModuleEditor {
    editor: Editor,
    input: projects::DeliveryReads,
    seal: Seal,
}

impl ModuleWorkingCopy {
    pub(crate) fn check_editor(
        &self,
        root: &Path,
        binding: &ModuleWorkBinding,
        input: projects::DeliveryReads,
    ) -> R<ModuleEditor> {
        let seal = self.fresh.as_ref().or_else(||self.managed_return.as_ref().map(|(seal,_)|seal))
            .ok_or("Only a verified Module working copy can be opened here.")?;
        seal.recheck()?;
        let captured = inspect(root, &self.directory, binding, self.fresh.is_some(), None, &self.custody)?;
        if captured.manifest != self.manifest
            || self.managed_return.as_ref().is_some_and(|(_,working)| working != &captured.working)
        {
            return Err(CHANGED.into());
        }
        seal.recheck()?;
        let editor = Editor::prepare(&self.directory)?;
        input
            .recheck(root)
            .map_err(|_| "The active Module changed. Reopen Geometry.")?;
        seal.recheck()?;
        Ok(ModuleEditor {
            editor,
            input,
            seal: seal.clone(),
        })
    }
}

impl ModuleEditor {
    pub(crate) fn launch(self) -> R<EditorOpen> {
        let Self {
            editor,
            input,
            seal,
        } = self;
        editor.launch(|| {
            input
                .recheck(&seal.root)
                .map_err(|_| "The active Module changed. Reopen Geometry.")?;
            seal.recheck()
        })
    }

    #[cfg(test)]
    pub(crate) fn test_handoff(self) -> R<super::local_blender_editor::TestEditorRequest> {
        let Self {
            editor,
            input,
            seal,
        } = self;
        editor.test_handoff(|| {
            input
                .recheck(&seal.root)
                .map_err(|_| "The active Module changed. Reopen Geometry.")?;
            seal.recheck()
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ModulePositionProof {
    pub target: ModuleWorkTarget,
    pub changed_vertices: u64,
    pub total_vertices: u64,
    pub working_sha256: String,
    pub baseline_sha256: String,
    pub position_patch_sha256: String,
    pub positions_sha256: String,
    pub source_scene_sha256: String,
    pub audit_sha256: String,
    pub reopen_sha256: String,
}

impl ModulePositionProof {
    pub(crate) fn valid(&self) -> bool {
        self.target.node < 2048
            && object_name(&self.target.name)
            && (1..=750_000).contains(&self.total_vertices)
            && (1..=self.total_vertices).contains(&self.changed_vertices)
            && self.working_sha256 != self.baseline_sha256
            && [
                &self.working_sha256,
                &self.baseline_sha256,
                &self.position_patch_sha256,
                &self.positions_sha256,
                &self.source_scene_sha256,
                &self.audit_sha256,
                &self.reopen_sha256,
            ]
            .into_iter()
            .all(|hash| valid_digest(hash))
    }
}

pub(crate) struct AuditedModuleEdit {
    pub(crate) scene: crate::glb::Scene,
    pub(crate) proof: ModulePositionProof,
    pub(crate) note: String,
    seal: Seal,
}

impl AuditedModuleEdit {
    pub(crate) fn recheck(&self) -> R<()> {
        self.seal.recheck()
    }
    pub(crate) fn split(
        self,
    ) -> (
        crate::glb::Scene,
        ModulePositionProof,
        String,
        impl FnOnce() -> R<()>,
    ) {
        let Self {
            scene,
            proof,
            note,
            seal,
        } = self;
        (scene, proof, note, move || seal.recheck())
    }
}

pub(crate) fn audit_module_working_copy(
    root: &Path,
    binding: &ModuleWorkBinding,
    source: &[u8],
    copy: &ModuleWorkingCopy,
) -> R<AuditedModuleEdit> {
    let targets = module_work_targets(binding, source)?;
    let scratch = tempfile::Builder::new()
        .prefix("aetherflow-module-position-audit-")
        .tempdir()
        .map_err(|_| "Cannot prepare a private Module audit folder.")?;
    let work = scratch
        .path()
        .canonicalize()
        .map_err(|_| "Cannot prepare a private Module audit folder.")?;
    if let Some((seal, _)) = &copy.managed_return {
        seal.recheck()?;
    }
    let checked = inspect(root, &copy.directory, binding, false, Some(&work), &copy.custody)?;
    if let Some((seal, expected_working)) = &copy.managed_return {
        seal.recheck()?;
        if &checked.working != expected_working {
            return Err(CHANGED.into());
        }
    }
    let manifest = &checked.manifest;
    if manifest != &copy.manifest || !targets.contains(&manifest.target) {
        return Err(CHANGED.into());
    }
    let baseline = &manifest.files[BASE].sha256;
    if checked.working.sha256 == *baseline {
        return Err("Working copy is unchanged. Save the Blender edit first.".into());
    }
    let audit = audit_geometry_files(
        &work,
        source,
        GeometryScope {
            source_sha: &binding.source_sha256,
            baseline_sha: baseline,
            working_sha: &checked.working.sha256,
            scene_sha: &manifest.source_scene_sha256,
            object: &manifest.target.name,
        },
        true,
        true,
    )?;
    if audit.node != Some(manifest.target.node) {
        return Err("The Blender mapping does not match the exact selected source node.".into());
    }
    let positions = audit.report["workingPositionSha256"]
        .as_str()
        .filter(|sha| valid_digest(sha))
        .ok_or("Missing exact edited POSITION evidence.")?;
    let candidate = candidate_glb(
        source,
        manifest.target.node,
        &manifest.target.name,
        &audit.patch,
    )?;
    let reopened = verify_geometry_return(
        source,
        &binding.source_sha256,
        &manifest.target.name,
        positions,
        &candidate,
        true,
    )?;
    let proof = ModulePositionProof {
        target: manifest.target.clone(),
        changed_vertices: audit.changed_vertices,
        total_vertices: audit.total_vertices,
        working_sha256: checked.working.sha256,
        baseline_sha256: baseline.clone(),
        position_patch_sha256: digest(&audit.patch),
        positions_sha256: positions.into(),
        source_scene_sha256: manifest.source_scene_sha256.clone(),
        audit_sha256: digest(&serde_json::to_vec(&audit.report).map_err(|_| CHANGED)?),
        reopen_sha256: digest(&serde_json::to_vec(&reopened).map_err(|_| CHANGED)?),
    };
    if !proof.valid() {
        return Err("Incomplete exact Module position evidence.".into());
    }
    let name = format!(
        "Workbench correction · {}.glb",
        manifest.target.name.chars().take(105).collect::<String>()
    );
    let scene = crate::glb::parse_staged_bytes(name.into(), candidate)?;
    if scene.triangles == 0 || scene.triangles > 250_000 {
        return Err("The corrected Module GLB has no bounded visible geometry.".into());
    }
    checked.seal.recheck()?;
    Ok(AuditedModuleEdit {
        scene,
        proof,
        note: manifest.note.clone(),
        seal: checked.seal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_workbench_targets_refuse_linked_placements_and_shared_position_accessors() {
        use crate::asset_studio_jobs::catalog::image_roles::readiness::textured_fixture;
        use serde_json::json;
        use std::borrow::Cow;
        let raw = textured_fixture(false);
        let fixture = |mode: usize| {
            let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
            let mut doc: Value = serde_json::from_slice(&glb.json).unwrap();
            doc["nodes"][0]["name"] = json!("Carved trim");
            if mode != 0 {
                doc["nodes"].as_array_mut().unwrap().push(json!({
                    "name":"Second facade","mesh":if mode == 1 {0} else {1},
                    "translation":[2.0,0.0,0.0],
                }));
                doc["scenes"][0]["nodes"] = json!([0,1]);
            }
            if mode == 2 {
                let mesh = doc["meshes"][0].clone();
                doc["meshes"].as_array_mut().unwrap().push(mesh);
            }
            glb.json = Cow::Owned(serde_json::to_vec(&doc).unwrap());
            glb.to_vec().unwrap()
        };
        let binding = |bytes: &[u8]| ModuleWorkBinding {
            project:"project".into(), job:"asset-studio-job-qa0000000000".into(),
            workflow:"asset-studio-workflow-qa0000000000".into(), revision:12, generation:1,
            item:Uuid::new_v4(), parent:Uuid::new_v4(), lineage:"a".repeat(64),
            source_sha256:digest(bytes), source_bytes:bytes.len() as u64,
        };
        let single = fixture(0);
        let expected = vec![ModuleWorkTarget {node:0,name:"Carved trim".into()}];
        assert_eq!(module_work_targets(&binding(&single), &single).unwrap(), expected);
        for mode in [1,2] {
            let shared = fixture(mode);
            assert_eq!(module_work_targets(&binding(&shared), &shared).unwrap_err(),
                "No exact named Module mesh has independently owned dense POSITION data.");
        }
    }

    #[test]
    fn module_workbench_destination_refuses_a_different_directory_before_staging() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("project");
        let dest = base.join("chosen");
        let previous = base.join("original");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&dest).unwrap();
        let pin = ModuleWorkDestination::choose(&root, &dest).unwrap();
        fs::rename(&dest, &previous).unwrap();
        fs::create_dir(&dest).unwrap();
        assert_eq!(LocalStage::start(pin).err().as_deref(), Some(DEST_CHANGED));
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&previous).unwrap().count(), 0);
    }
}
