//! Shared process custody for the two exact local Workbench adapters.
//! Neither a caller-selected command nor a caller-selected model basename.
use super::{R, groups::blender_version_at};
use crate::{projects, viewer_inspect::same_object};
use std::{
    collections::BTreeSet,
    fs::{self, Metadata},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock, mpsc},
};

const STORAGE: &str = "Choose a regular Workbench folder outside projects and backups.";
const EDITOR: &str = "Choose a local Blender 5.3 executable with AETHERFLOW_BLENDER.";
pub(super) const WORKING: &str = "working.blend";

pub(super) fn outside_folder(path: &Path, project: &Path) -> R<PathBuf> {
    let canonical = projects::directory(path).map_err(|_| STORAGE)?;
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

pub(super) struct Executable {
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

    pub(super) fn resolve(copy: &Path) -> R<Self> {
        if let Some(path) = std::env::var_os("AETHERFLOW_BLENDER") {
            return Self::from_path(Path::new(&path), copy);
        }
        let path = std::env::var_os("PATH").ok_or(EDITOR)?;
        let name = if cfg!(windows) {
            "blender.exe"
        } else {
            "blender"
        };
        std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .find_map(|p| Self::from_path(&p.join(name), copy).ok())
            .ok_or_else(|| EDITOR.into())
    }

    pub(super) fn recheck(&self) -> R<()> {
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

    pub(super) fn command(&self, work: &Path, home: &Path) -> Command {
        let mut command = Command::new(&self.path);
        let user = home.join("user");
        command
            .current_dir(work)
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
        command
    }
}

pub(super) fn private_settings(scratch: &Path) -> R<()> {
    fs::create_dir(scratch.join("user"))
        .and_then(|_| fs::create_dir(scratch.join("cache")))
        .map_err(|_| "Cannot create private Blender editor settings.".into())
}

pub(crate) struct Editor {
    folder: PathBuf,
    exe: Executable,
    private: tempfile::TempDir,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditorOpen {
    Started,
    AlreadyRunning,
}

impl Editor {
    pub(crate) fn prepare(folder: &Path) -> R<Self> {
        let exe = Executable::resolve(folder)?;
        let private = tempfile::Builder::new()
            .prefix("aetherflow-editor-")
            .tempdir()
            .map_err(|_| "Cannot create private Blender editor settings.")?;
        blender_version_at(&exe.path, private.path()).map_err(|_| EDITOR)?;
        private_settings(private.path())?;
        exe.recheck()?;
        Ok(Self {
            folder: folder.into(),
            exe,
            private,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = self.exe.command(&self.folder, self.private.path());
        cmd.args(["--disable-autoexec", "--threads", "1"])
            .arg(self.folder.join(WORKING));
        cmd
    }

    pub(crate) fn launch(self, check: impl Fn() -> R<()>) -> R<EditorOpen> {
        check()?;
        self.exe.recheck()?;
        let Some(owned) = EditorLease::take(&self.folder)? else {
            return Ok(EditorOpen::AlreadyRunning);
        };
        let mut command = self.command();
        let (tx, rx) = mpsc::sync_channel::<(Child, tempfile::TempDir)>(1);
        std::thread::Builder::new()
            .name("aetherflow-blender-editor".into())
            .spawn(move || {
                let _owned = owned;
                if let Ok((mut child, _runtime)) = rx.recv() {
                    let _ = child.wait();
                }
            })
            .map_err(|_| "Cannot watch the local Blender editor.")?;
        check()?;
        self.exe.recheck()?;
        let child = command
            .spawn()
            .map_err(|_| "Could not start Blender. The Workbench copy was kept.")?;
        tx.send((child, self.private))
            .map_err(|_| "Could not watch the started Blender editor.")?;
        Ok(EditorOpen::Started)
    }

    #[cfg(test)]
    pub(crate) fn test_handoff(self, check: impl FnOnce() -> R<()>) -> R<TestEditorRequest> {
        check()?;
        self.exe.recheck()?;
        let cmd = self.command();
        Ok(TestEditorRequest {
            executable: PathBuf::from(cmd.get_program()),
            directory: self.folder,
            args: cmd.get_args().map(|s| s.to_os_string()).collect(),
        })
    }
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct TestEditorRequest {
    pub(crate) executable: PathBuf,
    pub(crate) directory: PathBuf,
    pub(crate) args: Vec<std::ffi::OsString>,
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
