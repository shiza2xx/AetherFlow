//! Explicit local editor handoff for just the saved Character Workbench copy.
use super::*;
use crate::{projects, viewer_inspect::same_object};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::Metadata,
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock, mpsc},
};

const MANIFEST_LIMIT: u64 = 8192;
const CHANGED: &str =
    "The Workbench copy changed. Save a fresh copy to open, or submit your edited copy.";
const STORAGE: &str = "Choose a regular Workbench folder outside projects and backups.";
const EDITOR: &str = "Choose a local Blender 5.3 executable with AETHERFLOW_BLENDER.";
const SCOPE: &str = "The character or Workbench source changed. Reload Texture repair.";

pub(super) fn outside_folder(path: &Path, project: &Path) -> R<PathBuf> {
    let canonical = projects::directory(path).map_err(|_| STORAGE)?;
    // Reject a symlink, junction or other reparse point even in a selected
    // folder's parents. A Windows drive prefix itself is not a directory.
    for parent in path.ancestors().filter(|p| p.is_absolute()) {
        let meta = fs::symlink_metadata(parent).map_err(|_| STORAGE)?;
        if !projects::ordinary(&meta) || !meta.is_dir() {
            return Err(STORAGE.into());
        }
    }
    if canonical.starts_with(project) || projects::reserved_storage(&canonical) {
        return Err(STORAGE.into());
    }
    Ok(canonical)
}

fn member(dir: &Path, name: &str) -> R<File> {
    projects::open_regular_member(dir, Path::new(name))
        .map_err(|_| "The exact Workbench copy or manifest is missing or unsafe.".into())
}

#[derive(Clone)]
pub(super) struct EditableSeal {
    folder: Metadata,
    manifest: Metadata,
    model: Metadata,
}

impl EditableSeal {
    pub(super) fn inspect(folder: &Path, pin: &Binding) -> R<Self> {
        if projects::directory(folder).ok().as_deref() != Some(folder) {
            return Err(STORAGE.into());
        }
        let dir = fs::symlink_metadata(folder).map_err(|_| STORAGE)?;
        let manifest = member(folder, MANIFEST)?;
        let stamp = manifest.metadata().map_err(|_| CHANGED)?;
        if !(1..=MANIFEST_LIMIT).contains(&stamp.len()) {
            return Err("Invalid Workbench copy manifest size.".into());
        }
        let mut raw = Vec::new();
        projects::stream(manifest, &mut raw, stamp.len()).map_err(|_| CHANGED)?;
        let saved: Binding =
            serde_json::from_slice(&raw).map_err(|_| "Invalid Workbench copy manifest.")?;
        if &saved != pin {
            return Err(
                "This Workbench copy belongs to another project, character or source revision."
                    .into(),
            );
        }
        let model = member(folder, COPY)?.metadata().map_err(|_| CHANGED)?;
        if !(1..=MAX_MODEL).contains(&model.len()) {
            return Err("Workbench BLEND is empty or too large.".into());
        }
        let seal = Self {
            folder: dir,
            manifest: stamp,
            model,
        };
        seal.recheck(folder)?;
        Ok(seal)
    }

    pub(super) fn recheck(&self, folder: &Path) -> R<()> {
        if projects::directory(folder).ok().as_deref() != Some(folder)
            || !same_object(
                &self.folder,
                &fs::symlink_metadata(folder).map_err(|_| CHANGED)?,
            )
        {
            return Err(CHANGED.into());
        }
        for (name, stamp) in [(MANIFEST, &self.manifest), (COPY, &self.model)] {
            if !same_object(
                stamp,
                &member(folder, name)?.metadata().map_err(|_| CHANGED)?,
            ) {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    pub(super) fn snapshot(&self, folder: &Path, mut output: File) -> R<String> {
        let hash = self.checked_stream(folder, &mut output)?;
        output
            .sync_all()
            .map_err(|_| "Cannot sync the private Workbench snapshot.")?;
        self.recheck(folder)?;
        Ok(hash)
    }

    fn checked_stream(&self, folder: &Path, sink: impl Write) -> R<String> {
        self.recheck(folder)?;
        let file = member(folder, COPY)?;
        if !same_object(&self.model, &file.metadata().map_err(|_| CHANGED)?) {
            return Err(CHANGED.into());
        }
        let digest = projects::stream(file, sink, self.model.len())
            .map_err(|_| CHANGED)?
            .1;
        self.recheck(folder)?;
        Ok(digest)
    }
}

fn fresh_members(dir: &Path) -> R<()> {
    let got: BTreeSet<_> = fs::read_dir(dir)
        .map_err(|_| CHANGED)?
        .take(3)
        .map(|e| e.map(|entry| entry.file_name()))
        .collect::<io::Result<_>>()
        .map_err(|_| CHANGED)?;
    if got != BTreeSet::from([OsString::from(MANIFEST), OsString::from(COPY)]) {
        return Err(CHANGED.into());
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct CharacterWorkingCopy {
    root: PathBuf,
    pub(crate) directory: PathBuf,
    pin: Binding,
    seal: EditableSeal,
}

impl CharacterWorkingCopy {
    pub(super) fn capture(
        root: PathBuf,
        directory: &Path,
        pin: Binding,
        source_bytes: u64,
    ) -> R<Self> {
        let directory = outside_folder(directory, &root)?;
        let seal = EditableSeal::inspect(&directory, &pin)?;
        fresh_members(&directory)?;
        if seal.model.len() != source_bytes
            || seal.checked_stream(&directory, io::sink())? != pin.source
        {
            return Err(CHANGED.into());
        }
        Ok(Self {
            root,
            directory,
            pin,
            seal,
        })
    }

    pub(crate) fn current_for(&self, root: &Path, pid: &str, card: &str, revision: u64) -> bool {
        self.root == root
            && self.pin.project == pid
            && self.pin.character == card
            && self.pin.revision == revision
    }

    fn recheck_fresh(&self) -> R<()> {
        if outside_folder(&self.directory, &self.root)? != self.directory {
            return Err(CHANGED.into());
        }
        self.seal.recheck(&self.directory)?;
        fresh_members(&self.directory)?;
        self.seal.recheck(&self.directory)
    }

    pub(crate) fn check_editor(&self, route: &Route) -> R<CheckedEditor> {
        self.recheck_fresh()?;
        let project_inputs = route.pin_local_workbench(&self.root, &self.pin, false)?;
        if self.seal.checked_stream(&self.directory, io::sink())? != self.pin.source {
            return Err(CHANGED.into());
        }
        let exe = Executable::resolve(&self.directory)?;
        // Probe only --version in private scratch. It is still an audited
        // short CLI check, not the interactive editor process.
        let private = tempfile::Builder::new()
            .prefix("aetherflow-editor-")
            .tempdir()
            .map_err(|_| "Cannot create private Blender editor settings.")?;
        let scratch = private.path();
        super::blender_version_at(&exe.path, scratch).map_err(|_| EDITOR)?;
        fs::create_dir(scratch.join("user"))
            .and_then(|_| fs::create_dir(scratch.join("cache")))
            .map_err(|_| "Cannot create private Blender editor settings.")?;
        let checked = CheckedEditor {
            copy: self.clone(),
            project_inputs,
            exe,
            private,
        };
        checked.recheck()?;
        Ok(checked)
    }
}

struct Executable {
    path: PathBuf,
    stamp: Metadata,
}

impl Executable {
    fn from_path(candidate: &Path, copy: &Path) -> R<Self> {
        if !candidate.is_absolute() {
            return Err(EDITOR.into());
        }
        let path = candidate.canonicalize().map_err(|_| EDITOR)?;
        if path.starts_with(copy) || projects::reserved_storage(&path) {
            return Err(EDITOR.into());
        }
        let meta = fs::symlink_metadata(&path).map_err(|_| EDITOR)?;
        if !projects::ordinary(&meta) || !meta.is_file() {
            return Err(EDITOR.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(EDITOR.into());
            }
        }
        #[cfg(windows)]
        if !path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        {
            return Err(EDITOR.into());
        }
        Ok(Self { path, stamp: meta })
    }

    fn resolve(copy: &Path) -> R<Self> {
        if let Some(path) = std::env::var_os("AETHERFLOW_BLENDER") {
            return Self::from_path(Path::new(&path), copy);
        }
        let path = std::env::var_os("PATH").ok_or(EDITOR)?;
        let name = if cfg!(windows) {
            "blender.exe"
        } else {
            "blender"
        };
        // Never use an empty/relative PATH element or a Blender executable
        // found by searching inside the editable working directory.
        std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .find_map(|p| Self::from_path(&p.join(name), copy).ok())
            .ok_or_else(|| EDITOR.into())
    }

    fn recheck(&self) -> R<()> {
        let meta = fs::symlink_metadata(&self.path).map_err(|_| EDITOR)?;
        if !projects::ordinary(&meta)
            || !meta.is_file()
            || self.path.canonicalize().ok().as_ref() != Some(&self.path)
            || projects::reserved_storage(&self.path)
            || !same_object(&self.stamp, &meta)
        {
            return Err(EDITOR.into());
        }
        Ok(())
    }
}

pub(crate) struct CheckedEditor {
    copy: CharacterWorkingCopy,
    project_inputs: projects::DeliveryReads,
    exe: Executable,
    private: tempfile::TempDir,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditorOpen {
    Started,
    AlreadyRunning,
}

impl CheckedEditor {
    fn recheck(&self) -> R<()> {
        self.project_inputs
            .recheck(&self.copy.root)
            .map_err(|_| SCOPE)?;
        self.copy.recheck_fresh()?;
        self.exe.recheck()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.exe.path);
        let home = self.private.path();
        let user = home.join("user");
        command
            .args(["--disable-autoexec", "--threads", "1"])
            .arg(self.copy.directory.join(COPY))
            .current_dir(&self.copy.directory)
            .env("TMPDIR", home)
            .env("TEMP", home)
            .env("TMP", home)
            .env("OMP_NUM_THREADS", "1")
            .env("BLENDER_USER_RESOURCES", &user)
            .env("BLENDER_USER_CONFIG", user.join("config"))
            .env("BLENDER_USER_SCRIPTS", user.join("scripts"))
            .env("BLENDER_USER_EXTENSIONS", user.join("extensions"))
            .env("BLENDER_USER_DATAFILES", user.join("datafiles"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env_remove("BLENDER_SYSTEM_SCRIPTS")
            .env_remove("BLENDER_SYSTEM_PYTHON")
            .env_remove("BLENDER_SYSTEM_DATAFILES")
            .env_remove("BLENDER_SYSTEM_EXTENSIONS")
            .env_remove("BLENDER_SYSTEM_RESOURCES")
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONHOME")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // This is deliberately NOT groups::run_blender, and there is no
        // CREATE_NO_WINDOW, background flag, completion timeout or kill.
        command
    }

    pub(crate) fn launch(self) -> R<EditorOpen> {
        self.recheck()?;
        let Some(owned) = EditorLease::take(&self.copy.directory)? else {
            return Ok(EditorOpen::AlreadyRunning);
        };
        let mut command = self.command();
        // Start the reaper before spawning Blender. A failed command closes
        // this channel and releases the copy. A successful command survives
        // navigation and lives until the user closes its editor.
        let (tx, rx) = mpsc::sync_channel::<(Child, tempfile::TempDir)>(1);
        std::thread::Builder::new()
            .name("character-blender-editor".into())
            .spawn(move || {
                let _owned = owned;
                if let Ok((mut child, _runtime)) = rx.recv() {
                    let _ = child.wait();
                }
            })
            .map_err(|_| "Cannot watch the local Blender editor.")?;
        self.recheck()?;
        let child = command
            .spawn()
            .map_err(|_| "Could not start Blender. The Workbench copy was kept.")?;
        tx.send((child, self.private))
            .map_err(|_| "Could not watch the started Blender editor.")?;
        Ok(EditorOpen::Started)
    }

    #[cfg(test)]
    pub(crate) fn test_handoff(self) -> R<TestEditorRequest> {
        self.recheck()?;
        let command = self.command();
        Ok(TestEditorRequest {
            executable: PathBuf::from(command.get_program()),
            directory: command.get_current_dir().unwrap().to_path_buf(),
            args: command.get_args().map(|s| s.to_os_string()).collect(),
        })
    }
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct TestEditorRequest {
    pub(crate) executable: PathBuf,
    pub(crate) directory: PathBuf,
    pub(crate) args: Vec<OsString>,
}

fn live_editors() -> &'static Mutex<BTreeSet<PathBuf>> {
    static LIVE: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

struct EditorLease(PathBuf);

impl EditorLease {
    fn take(folder: &Path) -> R<Option<Self>> {
        let mut open = live_editors()
            .lock()
            .map_err(|_| "Cannot track the local Blender editor.")?;
        Ok(open
            .insert(folder.to_owned())
            .then(|| Self(folder.to_owned())))
    }
}

impl Drop for EditorLease {
    fn drop(&mut self) {
        if let Ok(mut live) = live_editors().lock() {
            live.remove(&self.0);
        }
    }
}
