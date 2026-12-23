//! Native project folders and portable, integrity-checked backup directories.
use crate::{
    assets_catalog, characters,
    workspace::{Review, Slot},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub(crate) const PROJECT: &str = "aetherflow-project.json";
const SETTINGS: &str = "project-library.json";
const OPENED: &str = "recently-opened.json";
const LANGUAGE: &str = "interface-language.json";
const MOTION: &str = "interface-motion.json";
const SNAPSHOT: &str = "aetherflow-backup.json";
const FORMAT: u32 = 1;
const MAX_FILES: usize = 32_000;
const INDEX_BYTES: u64 = 8 * 1024 * 1024;
const DELIVERY_READ_LIMIT: usize = 4_096;
const DELIVERY_DRIFT: &str = "A verified delivery input changed. Reopen Assembly.";
type Result<T> = std::result::Result<T, String>;
type Plan = BTreeMap<PathBuf, Option<String>>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Info {
    format: u32,
    pub id: String,
    pub name: String,
}

#[derive(Clone)]
pub struct Project {
    pub info: Info,
    pub root: PathBuf,
    _lease: Arc<File>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    home: Option<PathBuf>,
    active: Option<PathBuf>,
    recent: Vec<PathBuf>,
}

#[derive(Clone)]
pub struct Library {
    data: PathBuf,
}

#[derive(Clone)]
pub struct Row {
    pub root: PathBuf,
    pub info: Option<Info>,
    pub issue: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenedProject {
    pub root: PathBuf,
    pub id: String,
}

pub struct Listing {
    pub home: PathBuf,
    pub(crate) opened: Vec<(OpenedProject, String)>,

    pub rows: Vec<Row>,
    pub warning: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRecord {
    path: PathBuf,
    bytes: u64,
    sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    format: u32,
    source: Info,
    files: Vec<FileRecord>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(crate) fn ordinary(m: &Metadata) -> bool {
    if m.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A junction is a reparse point even when file_type().is_symlink() is false.
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    true
}

pub(crate) fn directory(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err("Select an absolute folder path.".into());
    }
    let m = fs::symlink_metadata(path).map_err(err)?;
    if !ordinary(&m) || !m.is_dir() {
        return Err("Select a regular directory, not a link.".into());
    }
    path.canonicalize().map_err(err)
}

fn rel(path: &Path) -> bool {
    let Some(s) = path.to_str() else {
        return false;
    };
    !s.is_empty()
        && !s.contains(':')
        && !s.chars().any(|c| c.is_control())
        && path.components().all(|c| matches!(c, Component::Normal(_)))
        && s.split(['/', '\\'])
            .all(|part| !matches!(part, "" | "." | "..") && !part.ends_with(['.', ' ']))
}

pub(crate) fn checked(root: &Path, path: &Path) -> Result<Option<Metadata>> {
    if !rel(path) {
        return Err("Invalid relative project path.".into());
    }
    let mut full = root.to_path_buf();
    let mut parts = path.components().peekable();
    while let Some(p) = parts.next() {
        full.push(p);
        match fs::symlink_metadata(&full) {
            Ok(m) if ordinary(&m) && parts.peek().is_none() => return Ok(Some(m)),
            Ok(m) if ordinary(&m) && m.is_dir() => (),
            Ok(_) => return Err(format!("Unsafe storage path: {}", full.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Cannot inspect {}: {e}", full.display())),
        }
    }
    Err("Empty project path.".into())
}

// Only synchronous, bounded off-thread native proofs install a scope.
// Record the identities of the files actually verified, not extra paths
// from a second (and potentially divergent) walk of the project or receipts.
thread_local! {
    static DELIVERY_READS: RefCell<Option<DeliveryReads>> = const { RefCell::new(None) };
}

pub(crate) struct DeliveryReads {
    root: PathBuf,
    files: BTreeMap<PathBuf, Metadata>,
    parents: BTreeMap<PathBuf, Metadata>,
    failure: Option<&'static str>,
}

impl DeliveryReads {
    fn observe(&mut self, path: &Path, meta: Metadata) {
        fn pin(map: &mut BTreeMap<PathBuf, Metadata>, path: &Path, meta: Metadata) -> bool {
            if let Some(before) = map.get(path) {
                return crate::viewer_inspect::same_object(before, &meta);
            }
            map.insert(path.to_path_buf(), meta);
            true
        }

        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let Ok(Some(stamp)) = checked(&self.root, parent) else {
                self.failure = Some(DELIVERY_DRIFT);
                return;
            };
            if !stamp.is_dir() || !pin(&mut self.parents, parent, stamp) {
                self.failure = Some(DELIVERY_DRIFT);
                return;
            }
        }
        if !pin(&mut self.files, path, meta) {
            self.failure = Some(DELIVERY_DRIFT);
        } else if self.files.len() + self.parents.len() > DELIVERY_READ_LIMIT {
            self.failure = Some("The delivery input verification limit was reached.");
        }
    }

    pub(crate) fn recheck(&self, root: &Path) -> Result<()> {
        use crate::viewer_inspect::same_object;
        if let Some(failure) = self.failure {
            return Err(failure.into());
        }
        if root != self.root || self.files.is_empty() {
            return Err(DELIVERY_DRIFT.into());
        }
        for (path, old) in &self.parents {
            let current = checked(root, path)
                .map_err(|_| DELIVERY_DRIFT)?
                .filter(|m| m.is_dir())
                .ok_or(DELIVERY_DRIFT)?;
            if !same_object(old, &current) {
                return Err(DELIVERY_DRIFT.into());
            }
        }
        for (path, old) in &self.files {
            let current = open_regular_member(root, path)
                .and_then(|f| f.metadata().map_err(err))
                .map_err(|_| DELIVERY_DRIFT)?;
            if !same_object(old, &current) {
                return Err(DELIVERY_DRIFT.into());
            }
        }
        Ok(())
    }
}

pub(crate) fn capture_delivery_reads<T>(
    root: &Path,
    prove: impl FnOnce() -> Result<T>,
) -> Result<(T, DeliveryReads)> {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            DELIVERY_READS.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }

    let guard = DELIVERY_READS.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return Err("A delivery input verification is already active.");
        }
        *slot = Some(DeliveryReads {
            root: root.to_path_buf(),
            files: BTreeMap::new(),
            parents: BTreeMap::new(),
            failure: None,
        });
        Ok(Clear)
    })?;
    let result = prove();
    let stamps = DELIVERY_READS
        .with(|slot| slot.borrow_mut().take())
        .ok_or(DELIVERY_DRIFT)?;
    drop(guard);
    let result = result?;
    stamps.recheck(root)?;
    Ok((result, stamps))
}

/// In addition to the verified inputs, pin the exact project marker for a
/// delayed native dispatch that carries the project's identity.
pub(crate) fn capture_project_reads<T>(
    root: &Path,
    prove: impl FnOnce() -> Result<T>,
) -> Result<(T, DeliveryReads)> {
    capture_delivery_reads(root, || {
        open_regular_member(root, Path::new(PROJECT))?;
        prove()
    })
}

/// Open a regular project member for read-only inspection. The kernel anchors
/// each directory component on Unix; Windows checks the opened handle path.
pub(crate) fn open_regular_member(root: &Path, path: &Path) -> Result<File> {
    if !rel(path) {
        return Err("Invalid relative project file.".into());
    }
    let file = open_member(root, path)?;
    let meta = file.metadata().map_err(err)?;
    if !ordinary(&meta) || !meta.is_file() {
        return Err("Project member is not a regular file.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err("Project member must be a regular copy, not a hard link.".into());
        }
    }
    DELIVERY_READS.with(|slot| {
        if let Some(scope) = slot.borrow_mut().as_mut()
            && scope.root == root
            && scope.failure.is_none()
        {
            scope.observe(path, meta);
        }
    });
    Ok(file)
}

#[cfg(unix)]
fn open_member(root: &Path, path: &Path) -> Result<File> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        },
    };
    let mut parent = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)
        .map_err(err)?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let c = CString::new(part.as_os_str().as_bytes()).map_err(err)?;
        let flags = if parts.peek().is_some() {
            libc::O_DIRECTORY
        } else {
            libc::O_NONBLOCK
        };
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | flags,
            )
        };
        if fd < 0 {
            return Err("Project member is unavailable or unsafe.".into());
        }
        parent = unsafe { File::from_raw_fd(fd) };
    }
    Ok(parent)
}

#[cfg(windows)]
fn open_member(root: &Path, path: &Path) -> Result<File> {
    open_windows_member(root, path, 7)
}

/// Keep a read-sharing-only file handle over executable validation and launch.
#[cfg(windows)]
pub(crate) fn lock_windows_executable(root: &Path, path: &Path) -> Result<File> {
    if !rel(path) || path.components().count() != 1 {
        return Err("Invalid executable filename.".into());
    }
    open_windows_member(root, path, 1)
}

#[cfg(windows)]
fn open_windows_member(root: &Path, path: &Path, share: u32) -> Result<File> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    if !checked(root, path)?.is_some_and(|m| m.is_file()) {
        return Err("Project member is unavailable or unsafe.".into());
    }
    let requested = root.join(path);
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(0x0020_0000)
        .share_mode(share)
        .open(&requested)
        .map_err(err)?; // FILE_FLAG_OPEN_REPARSE_POINT
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFinalPathNameByHandleW(
            file: std::os::windows::io::RawHandle,
            path: *mut u16,
            len: u32,
            flags: u32,
        ) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            f.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    if len == 0 || len >= buffer.len() {
        return Err("Cannot verify the opened project file.".into());
    }
    let actual = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]));
    if actual != requested {
        return Err("Opened project file differs from the requested member.".into());
    }
    Ok(f)
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let m = fs::symlink_metadata(path).map_err(err)?;
    if !ordinary(&m) || !m.is_file() || m.len() > INDEX_BYTES {
        return Err(format!("Invalid or oversized manifest: {}", path.display()));
    }
    let f = File::open(path).map_err(err)?;
    let mut raw = Vec::new();
    f.take(INDEX_BYTES + 1).read_to_end(&mut raw).map_err(err)?;
    if raw.len() as u64 > INDEX_BYTES {
        return Err("Manifest too large.".into());
    }
    serde_json::from_slice(&raw).map_err(err)
}

pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    let _ = File::open(dir).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = dir;
}

pub(crate) fn write_json(root: &Path, name: &str, data: &impl Serialize, new: bool) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(data).map_err(err)?;
    if bytes.len() as u64 > INDEX_BYTES {
        return Err("Manifest too large.".into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(root).map_err(err)?;
    tmp.write_all(&bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(err)?;
    let path = root.join(name);
    if new {
        tmp.persist_noclobber(path).map_err(err)?;
    } else {
        tmp.persist(path).map_err(err)?;
    }
    sync_dir(root);
    Ok(())
}

pub(crate) fn lease(root: &Path, name: &str) -> Result<File> {
    if checked(root, Path::new(name))?.is_some_and(|m| !m.is_file()) {
        return Err("Project lock is not a regular file.".into());
    }
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(name))
        .map_err(err)?;
    f.try_lock()
        .map_err(|e| format!("This workspace is busy in another window: {e}"))?;
    Ok(f)
}

fn valid_name(s: &str) -> bool {
    !s.is_empty() && s == s.trim() && s.chars().count() <= 64 && !s.chars().any(char::is_control)
}
pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("project-").is_some_and(|suffix| {
        suffix.len() == 12 && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    })
}
fn read_info(root: &Path) -> Result<Info> {
    let info: Info =
        read_json(&root.join(PROJECT)).map_err(|e| format!("Not an AetherFlow project: {e}"))?;
    if info.format != FORMAT || !valid_id(&info.id) || !valid_name(&info.name) {
        return Err("Unsupported project manifest.".into());
    }
    Ok(info)
}

pub(crate) fn storage_id(root: &Path) -> Result<Option<String>> {
    if checked(root, Path::new(PROJECT))?.is_none() {
        return Ok(None);
    }
    read_info(root).map(|info| Some(info.id))
}

fn has_ancestor_marker(path: &Path, marker: &str) -> bool {
    let check = |p: &Path| {
        p.ancestors()
            .any(|a| fs::symlink_metadata(a.join(marker)).is_ok())
    };
    // Resolve the closest existing parent, including symlink aliases.
    check(path)
        || path
            .ancestors()
            .find_map(|p| p.canonicalize().ok())
            .is_some_and(|p| check(&p))
}

fn inside_project(path: &Path) -> bool {
    has_ancestor_marker(path, PROJECT)
}
fn in_backup(path: &Path) -> bool {
    has_ancestor_marker(path, SNAPSHOT)
}
pub fn inspect_project(path: &Path) -> Result<(PathBuf, Info)> {
    let root = directory(path)?;
    if in_backup(&root) || root.parent().is_some_and(inside_project) {
        return Err("Select the root of a native project.".into());
    }
    let info = read_info(&root)?;
    Ok((root, info))
}

pub fn reserved_storage(path: &Path) -> bool {
    inside_project(path) || in_backup(path)
}

fn safe_parent(path: &Path) -> Result<PathBuf> {
    let dir = directory(path)?;
    if reserved_storage(&dir) {
        return Err("Choose a folder outside existing projects and backups.".into());
    }
    Ok(dir)
}

impl Project {
    pub fn open(path: &Path) -> Result<Self> {
        let root = directory(path)?;
        if in_backup(&root) {
            return Err("Use Restore a copy to open a backup.".into());
        }
        if root.parent().is_some_and(inside_project) {
            return Err("Projects cannot be nested.".into());
        }
        let info = read_info(&root)?;
        let lock = Arc::new(lease(&root, ".project.lock")?);
        plan(&root)?;
        Ok(Self {
            info,
            root,
            _lease: lock,
        })
    }

    pub fn backup(&self, parent: &Path) -> Result<PathBuf> {
        let parent = safe_parent(parent)?;
        let stage = reserved(&parent, "backup-")?;
        let payload = stage.path().join("files");
        fs::create_dir(&payload).map_err(err)?;
        let files = plan(&self.root)?;
        let mut records = Vec::with_capacity(files.len());
        for (path, expected) in &files {
            records.push(copy_checked(
                &self.root,
                &payload,
                path,
                expected.as_deref(),
                None,
            )?);
        }
        // External review MCP may commit its own manifest while we copy. The
        // live catalog is leased; reject changed review manifests, don't publish
        // a mixture of states. Stored GLBs and references are content addressed.
        if plan(&self.root)? != files {
            return Err("Project changed during backup. Try again.".into());
        }
        for r in &records {
            if r.path.extension().is_some_and(|x| x == "json")
                && hash_file(&self.root, &r.path)? != (r.bytes, r.sha256.clone())
            {
                return Err("Project changed during backup. Try again.".into());
            }
        }
        write_json(
            stage.path(),
            SNAPSHOT,
            &Backup {
                format: FORMAT,
                source: self.info.clone(),
                files: records,
            },
            true,
        )?;
        Ok(stage.keep())
    }
}

impl Library {
    pub fn default_location() -> Option<Self> {
        crate::workspace::default_root()
            .and_then(|p| p.parent().map(|p| Self { data: p.to_owned() }))
    }
    #[cfg(test)]
    pub fn at(data: PathBuf) -> Self {
        Self { data }
    }
    fn settings(&self) -> Result<Settings> {
        match fs::symlink_metadata(self.data.join(SETTINGS)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(err(e)),
            Ok(_) => {
                let s: Settings = read_json(&self.data.join(SETTINGS))?;
                if s.home
                    .iter()
                    .chain(s.active.iter())
                    .chain(s.recent.iter())
                    .any(|p| !p.is_absolute())
                    || s.recent.len() > 100
                {
                    return Err("Invalid project library settings.".into());
                }
                Ok(s)
            }
        }
    }
    pub(crate) fn language(&self) -> Result<crate::locale::Language> {
        let path = self.data.join(LANGUAGE);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Default::default()),
            Err(e) => Err(err(e)),
            Ok(_) => read_json(&path),
        }
    }
    pub(crate) fn set_language(&self, language: crate::locale::Language) -> Result<()> {
        fs::create_dir_all(&self.data).map_err(err)?;
        let data = directory(&self.data)?;
        let _lock = lease(&data, ".interface-language.lock")?;
        self.language()?;
        write_json(&data, LANGUAGE, &language, false)
    }
    pub(crate) fn motion_enabled(&self) -> Result<bool> {
        let path = self.data.join(MOTION);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(err(e)),
            Ok(_) => read_json(&path),
        }
    }
    pub(crate) fn set_motion_enabled(&self, enabled: bool) -> Result<()> {
        fs::create_dir_all(&self.data).map_err(err)?;
        let data = directory(&self.data)?;
        let _lock = lease(&data, ".interface-motion.lock")?;
        self.motion_enabled()?;
        write_json(&data, MOTION, &enabled, false)
    }
    fn reference_alignments(&self) -> Result<Vec<(String, crate::review_reference_overlay::Alignment)>> {
        let path = self.data.join("review-reference-alignment.json");
        let store: Vec<(String, crate::review_reference_overlay::Alignment)> = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(err(e)),
            Ok(_) => read_json(&path)?,
        };
        let mut keys = std::collections::HashSet::new();
        if store.len() > 128 || !store.iter().all(|(k,v)|
            crate::characters::valid_digest(k) && keys.insert(k) && v.valid()) {
            return Err("Invalid local reference alignment preferences.".into());
        }
        Ok(store)
    }

    pub(crate) fn reference_alignment(&self, key: &str) -> Result<Option<crate::review_reference_overlay::Alignment>> {
        if !crate::characters::valid_digest(key) { return Err("Invalid reference key.".into()); }
        Ok(self.reference_alignments()?.into_iter().find(|(k, _)| k == key).map(|(_,v)| v))
    }

    pub(crate) fn set_reference_alignment(&self, key: &str, value: crate::review_reference_overlay::Alignment) -> Result<()> {
        if !crate::characters::valid_digest(key) || !value.valid() {
            return Err("Invalid reference alignment.".into());
        }
        fs::create_dir_all(&self.data).map_err(err)?;
        let data = directory(&self.data)?;
        let _lock = lease(&data, ".review-reference-alignment.lock")?;
        let mut store = self.reference_alignments()?;
        store.retain(|(k,_)| k != key);
        store.insert(0,(key.to_owned(), value));
        store.truncate(128);
        write_json(&data, "review-reference-alignment.json", &store, false)
    }

    pub fn active(&self) -> Result<Option<PathBuf>> {
        Ok(self.settings()?.active)
    }
    pub fn home(&self) -> Result<PathBuf> {
        Ok(self
            .settings()?
            .home
            .unwrap_or_else(|| self.data.join("Projects")))
    }
    pub fn backup_home(&self) -> PathBuf {
        self.data.join("Backups")
    }
    fn with_settings(&self, edit: impl FnOnce(&mut Settings)) -> Result<()> {
        fs::create_dir_all(&self.data).map_err(err)?;
        let data = directory(&self.data)?;
        let _lock = lease(&data, ".project-library.lock")?;
        let mut s = self.settings()?;
        edit(&mut s);
        write_json(&data, SETTINGS, &s, false)
    }

    fn opened_history(&self) -> Result<Vec<OpenedProject>> {
        let path = self.data.join(OPENED);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(err(e)),
            Ok(_) => {
                let entries: Vec<OpenedProject> = read_json(&path)?;
                if entries.len() > 12 || entries.iter().any(|e| !e.root.is_absolute() || !valid_id(&e.id)) {
                    return Err("Invalid local project history.".into());
                }
                Ok(entries)
            }
        }
    }

    pub(crate) fn record_opened(&self, project: &Project) -> Result<()> {
        let data = directory(&self.data)?;
        let _lock = lease(&data, ".recently-opened.lock")?;
        let mut entries = self.opened_history()?;
        entries.retain(|entry| entry.root != project.root);
        entries.insert(0, OpenedProject { root: project.root.clone(), id: project.info.id.clone() });
        entries.truncate(12);
        write_json(&data, OPENED, &entries, false)
    }

    pub(crate) fn open_recent(entry: &OpenedProject) -> Result<Project> {
        let project = Project::open(&entry.root)?;
        if project.info.id != entry.id || project.root != entry.root {
            return Err("The recent project no longer matches its saved identity.".into());
        }
        Ok(project)
    }

    pub fn remember(&self, root: &Path) -> Result<()> {
        self.with_settings(|s| {
            s.active = Some(root.to_owned());
            s.recent.retain(|p| p != root);
            s.recent.insert(0, root.to_owned());
            s.recent.truncate(100);
        })
    }
    pub fn set_home(&self, path: &Path) -> Result<()> {
        let root = safe_parent(path)?;
        self.with_settings(|s| s.home = Some(root))
    }
    pub fn list(&self) -> Listing {
        let (settings, mut warning) = match self.settings() {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(e)),
        };
        let home = settings.home.unwrap_or_else(|| self.data.join("Projects"));
        let mut roots = BTreeSet::new();
        if let Ok(dir) = directory(&home) {
            match fs::read_dir(dir) {
                Ok(list) => roots.extend(
                    list.flatten()
                        .take(2000)
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| e.path())
                        .filter(|p| fs::symlink_metadata(p.join(PROJECT)).is_ok()),
                ),
                Err(e) => warning = Some(format!("Cannot list projects: {e}")),
            }
        }
        roots.extend(settings.recent);
        let mut rows: Vec<_> = roots
            .into_iter()
            .map(|root| {
                let (info, issue) = match directory(&root).and_then(|p| read_info(&p)) {
                    Ok(info) => (Some(info), None),
                    Err(e) => (None, Some(e)),
                };
                Row { root, info, issue }
            })
            .collect();
        rows.sort_by_cached_key(|r| {
            (
                r.info.is_none(),
                r.info.as_ref().map(|i| i.name.to_lowercase()),
                r.root.clone(),
            )
        });
        let opened = self.opened_history().unwrap_or_default().into_iter()
            .filter_map(|entry| {
                let root = directory(&entry.root).ok()?;
                if root != entry.root { return None; }
                let info = read_info(&root).ok()?;
                (info.id == entry.id).then(|| (entry, info.name))
            }).take(3).collect();
        Listing {
            home,
            opened,
            rows,
            warning,
        }
    }

    pub fn create(&self, name: &str) -> Result<Project> {
        if !valid_name(name) {
            return Err("Enter a name of 1–64 characters.".into());
        }
        let home = self.home()?;
        if reserved_storage(&home) {
            return Err("Invalid project home.".into());
        }
        fs::create_dir_all(&home).map_err(err)?;
        let stage = reserved(&safe_parent(&home)?, "project-")?;
        let info = info_for(stage.path(), name.to_owned())?;
        publish(stage, info)
    }

    pub fn backup(&self, project: &Project, parent: Option<&Path>) -> Result<PathBuf> {
        let default = self.backup_home();
        let base = match parent {
            Some(p) => p,
            None => {
                if reserved_storage(&default) {
                    return Err("Invalid backup home.".into());
                }
                fs::create_dir_all(&default).map_err(err)?;
                &default
            }
        };
        project.backup(base)
    }

    pub fn restore(&self, backup: &Path) -> Result<Project> {
        // Accept a portable backup folder, not a live project.
        let root = directory(backup)?;
        if inside_project(&root) {
            return Err("Select a backup folder, not a live project.".into());
        }
        let manifest: Backup = read_json(&root.join(SNAPSHOT))
            .map_err(|e| format!("Cannot read backup manifest: {e}"))?;
        if manifest.format != FORMAT
            || manifest.source.format != FORMAT
            || !valid_name(&manifest.source.name)
            || !valid_id(&manifest.source.id)
            || manifest.files.len() > MAX_FILES
        {
            return Err("Unsupported backup manifest.".into());
        }
        let payload = match checked(&root, Path::new("files"))? {
            Some(m) if m.is_dir() => root.join("files"),
            _ => return Err("Backup files directory is missing.".into()),
        };
        let home = self.home()?;
        if reserved_storage(&home) {
            return Err("Invalid restore destination.".into());
        }
        fs::create_dir_all(&home).map_err(err)?;
        let stage = reserved(&safe_parent(&home)?, "project-")?;
        let mut seen = BTreeMap::new();
        for r in manifest.files {
            if !allowed_payload(&r.path)
                || !characters::valid_digest(&r.sha256)
                || seen.contains_key(&r.path)
            {
                return Err("Backup contains an invalid or duplicate path.".into());
            }
            copy_checked(
                &payload,
                stage.path(),
                &r.path,
                Some(&r.sha256),
                Some(r.bytes),
            )?;
            seen.insert(r.path, r.sha256);
        }
        let restored = plan(stage.path())?;
        if restored.keys().ne(seen.keys()) {
            return Err("Backup does not match its catalog.".into());
        }
        for (path, digest) in restored {
            if let Some(expected) = digest
                && seen.get(&path) != Some(&expected)
            {
                return Err("Restored file does not match the saved revision.".into());
            }
        }
        // A portable backup has no directory entries. A newly filed
        // Character can have no payload yet; keep exactly the validated
        // catalog's card directories, including archived empty cards.
        for card in characters::Catalog::open(stage.path())?.entries {
            let path = Path::new("characters").join(&card.id);
            match checked(stage.path(), &path)? {
                Some(meta) if meta.is_dir() => (),
                Some(_) => return Err("Restored Character storage is not a directory.".into()),
                None => fs::create_dir_all(stage.path().join(path)).map_err(err)?,
            }
        }
        let suffix = " (restored)";
        let name: String = manifest
            .source
            .name
            .chars()
            .take(64 - suffix.len())
            .collect();
        let info = info_for(stage.path(), format!("{name}{suffix}"))?;
        publish(stage, info)
    }
}

fn reserved(parent: &Path, prefix: &str) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(prefix)
        .rand_bytes(12)
        .tempdir_in(parent)
        .map_err(err)
}
fn info_for(path: &Path, name: String) -> Result<Info> {
    let id = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| valid_id(s))
        .ok_or("Could not allocate a unique project ID.")?
        .to_owned();
    Ok(Info {
        format: FORMAT,
        id,
        name,
    })
}
fn publish(stage: tempfile::TempDir, info: Info) -> Result<Project> {
    let root = stage.path().to_path_buf();
    let lock = Arc::new(lease(&root, ".project.lock")?);
    write_json(&root, PROJECT, &info, true)?;
    let root = stage.keep();
    if let Some(parent) = root.parent() {
        sync_dir(parent);
    }
    Ok(Project {
        info,
        root,
        _lease: lock,
    })
}

fn allowed_payload(path: &Path) -> bool {
    if !rel(path) {
        return false;
    }
    let v: Vec<_> = path.iter().filter_map(|s| s.to_str()).collect();
    let named = |s: &str, prefix: &str| {
        s.strip_prefix(prefix)
            .is_some_and(|x| x.len() == 6 && x.bytes().all(|b| b.is_ascii_alphanumeric()))
    };
    let object = |s: &str| s.strip_suffix(".glb").is_some_and(characters::valid_digest);
    let preview = |s: &str| {
        s.strip_prefix("preview-")
            .and_then(|s| s.strip_suffix(".png"))
            .is_some_and(characters::valid_digest)
    };
    match v.as_slice() {
        [crate::asset_studio_jobs::catalog::image_roles::foliage::STORE, job, item, op, name] => {
            crate::asset_studio_jobs::catalog::image_roles::foliage::allowed_backup(job, item, op, name)
        }
        [
            "review.json"
            | "characters.json"
            | "assets.json"
            | crate::asset_sets::INDEX
            | crate::asset_layout::INDEX
            | crate::asset_studio_jobs::INDEX
            | "plan.json"
            | "unity-reports.json"
            | "private-notebook.json"
            | "gallery.json"
            | crate::workbench_marks::INDEX
            | crate::workbench_map_notes::INDEX
            | crate::workbench_asset_notes::INDEX
            | crate::production::character_brush_book::INDEX_FILE,
        ] => true,
        ["unity-report-media", file] => [".png", ".jpg", ".jpeg", ".gif", ".mp4", ".webp"]
            .iter()
            .any(|ext| file.strip_suffix(ext).is_some_and(characters::valid_digest)),
        ["gallery-media", file] => [".png", ".jpg", ".jpeg", ".webp", ".gif", ".preview.png"]
            .iter()
            .any(|ext| file.strip_suffix(ext).is_some_and(characters::valid_digest)),
        [
            (crate::asset_studio_jobs::catalog::image_roles::module_return::STORE
            | crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MODEL_STORE),
            id,
            item_or_sheet,
            file,
        ] => {
            let uuid = |v: &str| {
                uuid::Uuid::parse_str(v).is_ok_and(|id| !id.is_nil() && id.to_string() == v)
            };
            crate::asset_studio_jobs::valid_id(id)
                && uuid(item_or_sheet)
                && (file.strip_suffix(".glb").is_some_and(uuid)
                    || file.strip_suffix(".fbx").is_some_and(uuid)
                    || file.strip_suffix(".zip").is_some_and(uuid))
        }
        [
            (crate::asset_studio_jobs::catalog::image_roles::module_return::STORE
            | crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MODEL_STORE),
            id,
            item,
            source,
            file,
        ] => {
            let uuid=|v:&str|uuid::Uuid::parse_str(v).is_ok_and(|id|!id.is_nil()&&id.to_string()==v);
            crate::asset_studio_jobs::valid_id(id) && uuid(item) && uuid(source)
                && [".obj",".mtl",".png",".jpg",".jpeg"].iter()
                    .any(|ext|file.strip_suffix(ext).is_some_and(characters::valid_digest))
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::STORE,
            id,
            sheet,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(sheet)
                    .is_ok_and(|v| !v.is_nil() && v.to_string() == *sheet)
                && matches!(*file, "prop-sheet.png" | "sheet-map.json")
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::INVENTORY_STORE,
            id,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && file.strip_suffix(".json").is_some_and(|raw| {
                    uuid::Uuid::parse_str(raw).is_ok_and(|op| !op.is_nil() && op.to_string() == raw)
                })
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::GUIDE_STORE,
            id,
            operation,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(operation)
                    .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation)
                && matches!(*file, "guide.png" | "receipt.json")
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::INSPECTION_STORE,
            id,
            operation,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(operation)
                    .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation)
                && (*file == "receipt.json"
                    || file
                        .strip_prefix("inspect-")
                        .and_then(|name| name.strip_suffix(".png"))
                        .is_some_and(crate::production::component_id_valid))
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::PARTITION_STORE,
            id,
            operation,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(operation)
                    .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation)
                && (*file == "receipt.json"
                    || crate::production::PartitionFormat::safe_file_name(file))
        }
        [
            crate::asset_studio_jobs::assembly::STORE,
            job,
            candidate,
            "receipt.json" | crate::production::SCENE_BLEND | crate::production::SCENE_GLB,
        ] => crate::asset_studio_jobs::valid_id(job)
            && uuid::Uuid::parse_str(candidate)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == *candidate),
        [
            crate::asset_studio_jobs::assembly::delivery::STORE,
            job,
            operation,
            "manifest.json" | crate::production::SCENE_BLEND | crate::production::SCENE_GLB
            | crate::asset_studio_jobs::assembly::delivery::FOLIAGE_README,
        ] => crate::asset_studio_jobs::valid_id(job)
            && uuid::Uuid::parse_str(operation)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation),
        [
            crate::asset_studio_jobs::assembly::delivery::STORE,
            job,
            operation,
            master,
            file,
        ] => crate::asset_studio_jobs::valid_id(job)
            && uuid::Uuid::parse_str(operation)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation)
            && crate::asset_studio_jobs::assembly::delivery::safe_master_member(master, file),
        [
            crate::asset_studio_jobs::assembly::delivery::STORE,
            job,
            operation,
            master,
            "textures",
            crate::production::asset_foliage::ATLAS,
        ] => crate::asset_studio_jobs::valid_id(job)
            && uuid::Uuid::parse_str(operation)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation)
            && crate::asset_studio_jobs::assembly::delivery::safe_master_atlas(master),
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::TEXTURE_HANDOFF_STORE,
            id,
            operation,
            "handoff.json",
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(operation)
                    .is_ok_and(|id| !id.is_nil() && id.to_string() == *operation)
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::shared_sheet::TEXTURE_HANDOFF_STORE,
            id,
            operation,
            item,
            file,
        ] => {
            let uuid = |s: &str| {
                uuid::Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s)
            };
            crate::asset_studio_jobs::valid_id(id) && uuid(operation) && uuid(item)
                && crate::asset_studio_jobs::catalog::image_roles::shared_sheet::texture_handoff_asset_name(file)
        }
        [store, id, item, operation, file]
            if matches!(*store,
                crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MATERIAL_SOURCES_STORE
                | crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MATERIAL_RETURNS_STORE) => {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MATERIAL_SOURCES_STORE;
            let uuid = |s: &str| {
                uuid::Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s)
            };
            crate::asset_studio_jobs::valid_id(id) && uuid(item) && uuid(operation)
                && if *store == MATERIAL_SOURCES_STORE {matches!(*file,"source.glb"|"original.fbx"|"original.zip") || file.strip_prefix("original-obj-").and_then(|s| s.strip_suffix(".bin")).is_some_and(|s| s.len() == 2 && s.parse::<u8>().is_ok_and(|n| n < 32) && s.bytes().all(|v| v.is_ascii_digit()))}
                else {matches!(*file,"receipt.json"|"preview.glb")}
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::depth_candidate::STORE,
            id,
            item,
            role,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(item).is_ok_and(|v| !v.is_nil() && v.to_string() == *item)
                && matches!(*role, "depth-front" | "depth-side")
                && file
                    .strip_suffix(".png")
                    .is_some_and(characters::valid_digest)
        }
        [
            crate::asset_studio_jobs::catalog::image_roles::candidate::STORE,
            id,
            item,
            role,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && uuid::Uuid::parse_str(item).is_ok_and(|v| !v.is_nil() && v.to_string() == *item)
                && matches!(
                    *role,
                    "image-front"
                        | "image-side"
                        | "foliage-front"
                        | "foliage-back"
                        | "foliage-side"
                        | "foliage-top"
                )
                && [".png", ".jpg", ".webp"]
                    .iter()
                    .any(|ext| file.strip_suffix(ext).is_some_and(characters::valid_digest))
        }
        [crate::asset_studio_jobs::SOURCES, id, digest, file] => {
            crate::asset_studio_jobs::valid_id(id)
                && characters::valid_digest(digest)
                && matches!(
                    *file,
                    "original.png" | "original.jpg" | "original.webp" | "preview.png"
                )
        }
        [
            crate::asset_studio_jobs::reference_plan::INPUTS,
            id,
            digest,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && characters::valid_digest(digest)
                && matches!(
                    *file,
                    "source-1.png"
                        | "source-1.jpg"
                        | "source-1.webp"
                        | "source-2-crop.png"
                        | "request.md"
                )
        }
        [
            crate::asset_studio_jobs::reference_plan::STORE,
            id,
            lineage,
            file,
        ] => {
            crate::asset_studio_jobs::valid_id(id)
                && characters::valid_digest(lineage)
                && file
                    .strip_suffix(".md")
                    .is_some_and(characters::valid_digest)
        }
        ["objects" | crate::asset_sets::FILES, file] => object(file),
        [base @ ("characters" | "assets"), id, file] => {
            named(
                id,
                if *base == "characters" {
                    "character-"
                } else {
                    "asset-"
                },
            ) && (*file == "review.json"
                || preview(file)
                || (*base == "characters"
                    && matches!(*file, crate::production::INDEX | crate::production::FINAL_DELIVERY_INDEX)))
        }
        ["characters", id, package, file] if package.starts_with("uv-restore-") => {
            crate::production::allowed_restore_payload(id, package, file)
        }
        ["characters", id, package, file] if package.starts_with("uv-surface-") => {
            crate::production::allowed_surface_payload(id, package, file)
        }
        ["characters", id, package, file] if package.starts_with("uv-mask-") => {
            crate::production::allowed_mask_payload(id, package, file)
        }
        ["characters", id, capture, file] if capture.starts_with("viewer-capture-") => {
            crate::viewer_capture::allowed(id, capture, file)
        }
        [base @ ("characters" | "assets"), id, "objects", file] => {
            named(
                id,
                if *base == "characters" {
                    "character-"
                } else {
                    "asset-"
                },
            ) && object(file)
        }
        ["assets", id, "static-join", artifact, file] => {
            named(id,"asset-") && characters::valid_digest(artifact) && matches!(*file,"joined.blend"|"audit.json")
        }
        ["assets", id, crate::assets_catalog::SOURCES, file] => {
            named(id, "asset-")
                && [".fbx", ".obj", ".mtl", ".png", ".jpg", ".zip", ".gltf", ".bin"]
                    .iter()
                    .any(|ext| file.strip_suffix(ext).is_some_and(characters::valid_digest))
        }
        ["characters", id, crate::production::FILES, file] => {
            named(id, "character-")
                && [
                    ".png", ".jpg", ".webp", ".glb", ".blend", ".fbx", ".obj", ".mtl", ".gltf",
                    ".bin", ".json", ".md",
                ]
                .iter()
                .any(|ext| file.strip_suffix(ext).is_some_and(characters::valid_digest))
        }
        ["characters", id, "references", file] => {
            named(id, "character-")
                && [".preview.png", ".png", ".jpg", ".webp", ".gif"]
                    .iter()
                    .any(|ext| file.strip_suffix(ext).is_some_and(characters::valid_digest))
        }
        _ => false,
    }
}

fn add(
    plan: &mut Plan,
    root: &Path,
    absolute: &Path,
    optional: bool,
    expected: Option<&str>,
) -> Result<()> {
    let path = absolute.strip_prefix(root).map_err(err)?;
    if !allowed_payload(path) {
        return Err("Unknown project data path.".into());
    }
    match checked(root, path)? {
        Some(m) if m.is_file() => {
            let entry = plan.entry(path.to_owned()).or_default();
            if let Some(hash) = expected {
                if entry.as_deref().is_some_and(|old| old != hash) {
                    return Err(format!(
                        "Conflicting project file checksums: {}",
                        path.display()
                    ));
                }
                *entry = Some(hash.to_owned());
            }
            if plan.len() > MAX_FILES {
                return Err("Project has too many files to back up.".into());
            }
        }
        None if optional => (),
        _ => {
            return Err(format!(
                "Missing or unsafe project file: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn safe_storage_dir(root: &Path, path: &Path) -> Result<()> {
    let p = path.strip_prefix(root).map_err(err)?;
    if !p.as_os_str().is_empty() && checked(root, p)?.is_some_and(|m| !m.is_dir()) {
        return Err(format!("Invalid storage folder: {}", path.display()));
    }
    Ok(())
}

fn review_plan(plan: &mut Plan, root: &Path, folder: &Path, with_previews: bool) -> Result<()> {
    safe_storage_dir(root, folder)?;
    safe_storage_dir(root, &folder.join("objects"))?;
    add(plan, root, &folder.join("review.json"), true, None)?;
    let review = Review::open(folder)?;
    for slot in [Slot::Current, Slot::Candidate, Slot::Previous] {
        if let Some(r) = review.get(slot) {
            add(plan, root, &r.path(folder), false, Some(r.id()))?;
            if with_previews {
                add(
                    plan,
                    root,
                    &folder.join(format!("preview-{}.png", r.id())),
                    true,
                    None,
                )?;
            }
        }
    }
    for r in review.archived() {
        add(plan, root, &r.path(folder), false, Some(r.id()))?;
    }
    for origin in [Slot::Current, Slot::Candidate, Slot::Previous]
        .into_iter().filter_map(|slot| review.get(slot)).chain(review.archived())
        .filter_map(|r|r.manual_version.as_ref().map(|o|(r.id(),o)))
    {
        let (artifact,origin)=origin;
        if root.join("assets").join(&origin.asset_id) != folder {
            return Err("Manual model version is missing its exact saved asset card.".into());
        }
        let path=folder.join("objects").join(format!("{}.glb",origin.baseline_sha256));
        add(plan,root,&path,false,Some(&origin.baseline_sha256))?;
        if let Some(fbx)=&origin.fbx_source {
            safe_storage_dir(root,&folder.join(crate::assets_catalog::SOURCES))?;
            add(plan,root,&fbx.source_path(folder),false,Some(&fbx.source_sha256))?;
        }
        if let Some(obj)=&origin.obj_source {
            safe_storage_dir(root,&folder.join(crate::assets_catalog::SOURCES))?;
            for a in &obj.originals {
                add(plan,root,&crate::assets_catalog::ObjImport::path_for(folder,a),false,Some(&a.sha256))?;
            }
        }
        if let Some(gltf)=&origin.gltf_source {
            safe_storage_dir(root,&folder.join(crate::assets_catalog::SOURCES))?;
            for a in &gltf.originals {
                let path=crate::assets_catalog::GltfImport::path_for(folder,a);
                add(plan,root,&path,false,Some(&a.sha256))?;
                if checked(root,path.strip_prefix(root).map_err(err)?)?.is_none_or(|m|m.len()!=a.bytes) {
                    return Err("Saved glTF Candidate source changed size.".into());
                }
            }
        }
        if let Some(zip)=&origin.zip_source{
            safe_storage_dir(root,&folder.join(crate::assets_catalog::SOURCES))?;
            add(plan,root,&zip.archive_path(folder),false,Some(&zip.archive_sha256))?;
            if let Some(fbx)=zip.fbx_path(folder){
                add(plan,root,&fbx,false,Some(&zip.member_sha256))?;
            }
            for a in &zip.obj_originals{
                add(plan,root,&crate::assets_catalog::ObjImport::path_for(folder,a),false,Some(&a.sha256))?;
            }
        }
        if let Some(join)=&origin.static_join{
            for (path,sha) in join.paths(folder,artifact)?{
                add(plan,root,&path,false,Some(sha))?;
            }
        }
    }
    for pin in review.checkpoints() {
        if folder.file_name().and_then(|name|name.to_str())!=Some(&pin.owner_id) {
            return Err("A Review checkpoint is owned by another card.".into());
        }
        add(plan,root,&pin.path(folder),false,Some(&pin.source_sha256))?;
    }
    Ok(())
}

fn character_plan(out: &mut Plan, root: &Path, c: characters::Character) -> Result<()> {
    safe_storage_dir(root, &root.join("characters"))?;
    let dir = c.path(root);
    review_plan(out, root, &dir, true)?;
    for (path, sha) in crate::viewer_capture::backup_files(root, &c.id)? {
        add(out, root, &root.join(path), false, Some(&sha))?;
    }
    safe_storage_dir(root, &dir.join(crate::production::FILES))?;
    let saved_route = crate::production::Route::open(&dir)?;
    for (path, sha) in crate::production::backup_restores(root, &c.id, &saved_route)? {
        add(out, root, &root.join(path), false, Some(&sha))?;
    }
    for (path, sha) in crate::production::backup_surfaces(root, &c.id, &saved_route)? {
        add(out, root, &root.join(path), false, Some(&sha))?;
    }
    for (path, sha) in crate::production::backup_uv_masks(root, &c.id, &saved_route)? {
        add(out, root, &root.join(path), false, Some(&sha))?;
    }
    if let Some((path, sha)) = crate::production::final_delivery_backup(root, &c.id, &saved_route)? {
        add(out, root, &root.join(path), false, Some(&sha))?;
    }
    for path in crate::production::Route::backup_paths(&dir)? {
        let hash = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| characters::valid_digest(s));
        add(out, root, &path, false, hash)?;
    }
    safe_storage_dir(root, &dir.join("references"))?;
    for r in &c.references {
        add(out, root, &r.source(&dir), false, Some(r.digest()))?;
        add(out, root, &r.thumb(&dir), true, None)?;
    }
    Ok(())
}

const STORAGE_AUDIT_MAX_ROWS: usize = 100;
const STORAGE_AUDIT_DEFAULT_ROWS: usize = 24;
const STORAGE_AUDIT_HASH_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditEntry {
    path: String,
    byte_status: &'static str,
}

fn logical_storage_path(path: &Path) -> String {
    path.iter().map(|s| s.to_str().expect("checked UTF-8 storage path"))
        .collect::<Vec<_>>().join("/")
}

pub(crate) fn storage_audit(
    root: &Path,
    character: Option<characters::Character>,
    max: Option<usize>,
    offset: usize,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let max = max.unwrap_or(STORAGE_AUDIT_DEFAULT_ROWS);
    if !(1..=STORAGE_AUDIT_MAX_ROWS).contains(&max) || offset > MAX_FILES {
        return Err("Choose an allowed storage audit page.".into());
    }
    let files = if let Some(c) = character {
        let mut out = BTreeMap::new();
        character_plan(&mut out, root, c)?;
        out
    } else {
        plan(root)?
    };
    let mut remaining = STORAGE_AUDIT_HASH_LIMIT;
    let mut rows = Vec::with_capacity(max);
    for (path, hash) in files.iter().skip(offset).take(max) {
        let state = match hash {
            None => "noRecordedChecksum",
            Some(expected) => match open_regular_member(root, path)
                .and_then(|file| Ok((file.metadata().map_err(err)?.len(),file))) {
                Ok((len, file)) if len <= remaining => {
                    remaining -= len;
                    let result: Result<String> = (|| {
                        let before = file.metadata().map_err(err)?;
                        let (_, actual) = stream(file, io::sink(), len)?;
                        let after = checked(root, path)?.ok_or("Storage entry changed.")?;
                        if !crate::viewer_inspect::same_object(&before, &after) {
                            return Err("Storage entry changed.".into());
                        }
                        Ok(actual)
                    })();
                    match result {
                        Ok(actual) if actual == *expected => "verified",
                        Ok(_) => "checksumMismatch",
                        Err(_) => "unreadableOrChanged",
                    }
                }
                Ok(_) => "byteLimit",
                Err(_) => "unreadableOrChanged",
            },
        };
        rows.push(AuditEntry {path: logical_storage_path(path), byte_status: state});
    }
    let next = offset.saturating_add(rows.len());
    let truncated = offset > 0 || next < files.len();
    let clean = !truncated && rows.iter().all(|r|
        matches!(r.byte_status, "verified" | "noRecordedChecksum"));
    let hashed_files = rows.iter().filter(|r| r.byte_status == "verified").count();
    Ok(json!({"registeredFiles":files.len(),"entries":rows,"offset":offset,"truncated":truncated,
        "nextOffset":(next<files.len()).then_some(next),
        "allRecordedChecksumsVerified":clean,
        "checksumVerifiedFiles":hashed_files,"checksumBytesReadBudget":STORAGE_AUDIT_HASH_LIMIT,
        "includesUnregisteredFiles":false,"maintenanceApplied":false}))
}

fn plan(root: &Path) -> Result<Plan> {
    let mut out = BTreeMap::new();
    for dir in ["characters", "assets"] {
        safe_storage_dir(root, &root.join(dir))?;
    }
    safe_storage_dir(root, &root.join(crate::asset_sets::FILES))?;
    for file in [
        "characters.json",
        "assets.json",
        crate::asset_sets::INDEX,
        crate::asset_layout::INDEX,
        crate::asset_studio_jobs::INDEX,
    ] {
        add(&mut out, root, &root.join(file), true, None)?;
    }
    for file in [
        "plan.json",
        "private-notebook.json",
        crate::workbench_marks::INDEX,
        crate::workbench_map_notes::INDEX,
        crate::workbench_asset_notes::INDEX,
        crate::production::character_brush_book::INDEX_FILE,
    ] {
        add(&mut out, root, &root.join(file), true, None)?;
    }
    crate::plan::Board::load(root)?;
    safe_storage_dir(root, &root.join(crate::asset_studio_jobs::SOURCES))?;
    safe_storage_dir(
        root,
        &root.join(crate::asset_studio_jobs::catalog::image_roles::candidate::STORE),
    )?;
    safe_storage_dir(
        root,
        &root.join(crate::asset_studio_jobs::catalog::image_roles::shared_sheet::STORE),
    )?;
    safe_storage_dir(
        root,
        &root.join(crate::asset_studio_jobs::catalog::image_roles::depth_candidate::STORE),
    )?;
    safe_storage_dir(
        root,
        &root.join(crate::asset_studio_jobs::reference_plan::INPUTS),
    )?;
    safe_storage_dir(
        root,
        &root.join(crate::asset_studio_jobs::reference_plan::STORE),
    )?;
    for (path, hash) in crate::asset_studio_jobs::backup_files(root)? {
        add(&mut out, root, &root.join(path), false, Some(&hash))?;
    }
    crate::notebook::validate(root).map_err(err)?;
    crate::workbench_marks::Book::load(root)?;
    crate::workbench_map_notes::Book::load(root)?;
    for (path, hash) in crate::workbench_asset_notes::backup_files(root)? {
        add(&mut out, root, &root.join(path), false, Some(&hash))?;
    }
    for (path, hash) in crate::production::character_brush_book::backup_files(root)? {
        add(&mut out, root, &root.join(path), false, Some(&hash))?;
    }
    for folder in ["unity-report-media", "gallery-media"] {
        safe_storage_dir(root, &root.join(folder))?;
    }
    for path in crate::unity_report::Book::backup_files(root)?
        .into_iter()
        .chain(crate::gallery::Gallery::backup_files(root)?)
    {
        let expected = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| characters::valid_digest(s));
        add(&mut out, root, &root.join(&path), false, expected)?;
    }
    review_plan(&mut out, root, root, false)?;
    for c in characters::Catalog::open(root)?.entries {
        character_plan(&mut out, root, c)?;
    }
    for a in assets_catalog::Catalog::open(root)?.entries {
        review_plan(&mut out, root, &a.path(root), true)?;
        let review = Review::open(&a.path(root))?;
        if a.fbx_import.is_some() || a.obj_import.is_some() || a.gltf_import.is_some() || a.zip_import.is_some() {
            let dir = a.path(root);
            safe_storage_dir(root, &dir.join(crate::assets_catalog::SOURCES))?;
            let mut add_original = |file: PathBuf, hash: &str, bytes: u64| -> Result<()> {
                add(&mut out, root, &file, false, Some(hash))?;
                let rel = file.strip_prefix(root).map_err(err)?;
                if checked(root, rel)?.is_none_or(|m| m.len() != bytes) {
                    return Err("Saved asset source package has changed size.".into());
                }
                Ok(())
            };
            if let Some(origin) = &a.fbx_import {
                add_original(
                    origin.source_path(&dir),
                    &origin.source_sha256,
                    origin.source_bytes,
                )?;
                add_original(
                    origin.model_path(&dir),
                    &origin.model_sha256,
                    origin.model_bytes,
                )?;
            }
            if let Some(origin) = &a.obj_import {
                for file in &origin.originals {
                    add_original(
                        assets_catalog::ObjImport::path_for(&dir, file),
                        &file.sha256,
                        file.bytes,
                    )?;
                }
                add_original(
                    origin.model_path(&dir),
                    &origin.model_sha256,
                    origin.model_bytes,
                )?;
            }
            if let Some(origin) = &a.gltf_import {
                for file in &origin.originals {
                    add_original(assets_catalog::GltfImport::path_for(&dir, file), &file.sha256, file.bytes)?;
                }
                add_original(origin.model_path(&dir), &origin.model_sha256, origin.model_bytes)?;
            }
            if let Some(origin) = &a.zip_import {
                add_original(
                    origin.archive_path(&dir),
                    &origin.archive_sha256,
                    origin.archive_bytes,
                )?;
                if let Some(fbx) = origin.fbx_path(&dir) {
                    add_original(fbx, &origin.member_sha256, origin.member_bytes)?;
                }
                for file in &origin.obj_originals {
                    add_original(
                        assets_catalog::ObjImport::path_for(&dir, file),
                        &file.sha256,
                        file.bytes,
                    )?;
                }
                add_original(
                    origin.model_path(&dir),
                    &origin.model_sha256,
                    origin.model_bytes,
                )?;
            }
        }
        for origin in [Slot::Current, Slot::Candidate, Slot::Previous]
            .into_iter()
            .filter_map(|slot| review.get(slot)?.prop_return.as_ref())
        {
            if origin.asset_id != a.id
                || !a.prop_jobs.iter().any(|j| {
                    j.id == origin.job_id
                        && j.reference.image.sha256 == origin.source_sha256
                        && j.baseline_sha256 == origin.baseline_sha256
                })
            {
                return Err("Manual prop return is missing its exact saved card or job.".into());
            }
        }
        for origin in [Slot::Current, Slot::Candidate, Slot::Previous]
            .into_iter()
            .filter_map(|slot| review.get(slot))
            .chain(review.archived())
            .filter_map(|r| r.texture_edit.as_ref())
        {
            if origin.asset_id != a.id {
                return Err("Texture edit is missing its exact saved asset card.".into());
            }
            // Keep the content-addressed source of a texture edit even after
            // that baseline leaves the ordinary review/archive slots.
            let path = a
                .path(root)
                .join("objects")
                .join(format!("{}.glb", origin.baseline_sha256));
            add(&mut out, root, &path, false, Some(&origin.baseline_sha256))?;
        }
        for origin in [Slot::Current, Slot::Candidate, Slot::Previous]
            .into_iter()
            .filter_map(|slot| review.get(slot))
            .chain(review.archived())
            .filter_map(|r| r.geometry_edit.as_ref())
        {
            if origin.asset_id != a.id {
                return Err("Geometry edit is missing its exact saved asset card.".into());
            }
            // Keep the content-addressed source of a geometry edit even after
            // that baseline leaves the ordinary review/archive slots.
            let path = a
                .path(root)
                .join("objects")
                .join(format!("{}.glb", origin.baseline_sha256));
            add(&mut out, root, &path, false, Some(&origin.baseline_sha256))?;
        }
        for reference in a.gallery_references {
            for (file, hash) in reference.backup_files(root) {
                add(&mut out, root, &file, false, Some(hash))?;
            }
        }
    }
    crate::asset_layout::Layouts::open(root)?;
    for (path, hash) in crate::asset_sets::Book::backup_files(root)? {
        add(&mut out, root, &root.join(path), false, Some(&hash))?;
    }
    Ok(out)
}

pub(crate) fn checked_file(root: &Path, path: &Path) -> Result<(File, u64)> {
    if !checked(root, path)?.is_some_and(|m| m.is_file()) {
        return Err(format!("Missing file: {}", path.display()));
    }
    let file = File::open(root.join(path)).map_err(err)?;
    let len = file.metadata().map_err(err)?.len();
    Ok((file, len))
}

pub(crate) fn stream(mut file: File, mut sink: impl Write, limit: u64) -> Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buffer).map_err(err)?;
        if n == 0 {
            break;
        }
        bytes = bytes.checked_add(n as u64).ok_or("File too large.")?;
        if bytes > limit {
            return Err("File grew while it was being copied.".into());
        }
        hasher.update(&buffer[..n]);
        sink.write_all(&buffer[..n]).map_err(err)?;
    }
    if bytes != limit {
        return Err("File changed size during copy.".into());
    }
    Ok((bytes, format!("{:x}", hasher.finalize())))
}

fn hash_file(root: &Path, path: &Path) -> Result<(u64, String)> {
    let (src, len) = checked_file(root, path)?;
    stream(src, io::sink(), len)
}

fn copy_checked(
    from: &Path,
    to: &Path,
    path: &Path,
    digest: Option<&str>,
    size: Option<u64>,
) -> Result<FileRecord> {
    let (src, len) = checked_file(from, path)?;
    if size.is_some_and(|size| size != len) {
        return Err(format!("Backup file size changed: {}", path.display()));
    }
    let target = to.join(path);
    let parent = target.parent().ok_or("No target parent.")?;
    fs::create_dir_all(parent).map_err(err)?;
    let mut dst = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&target)
        .map_err(err)?;
    let (bytes, sha256) = stream(src, &mut dst, len)?;
    if digest.is_some_and(|digest| digest != sha256) {
        return Err(format!("Checksum mismatch: {}", path.display()));
    }
    dst.sync_all().map_err(err)?;
    sync_dir(parent);
    Ok(FileRecord {
        path: path
            .iter()
            .map(|x| x.to_str().expect("checked relative storage path"))
            .collect::<Vec<_>>()
            .join("/")
            .into(),
        bytes,
        sha256,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn recent_projects_exclude_untouched_projects_and_pin_same_name_identity_after_restart() {
        let temp = tempfile::tempdir().unwrap();
        let lib = super::Library::at(temp.path().to_owned());
        let a = lib.create("Same name").unwrap();
        let b = lib.create("Same name").unwrap();
        assert!(lib.list().opened.is_empty());
        assert_ne!(a.root, b.root);
        lib.remember(&a.root).unwrap();
        lib.record_opened(&a).unwrap();
        lib.remember(&b.root).unwrap();
        lib.record_opened(&b).unwrap();
        let a_root = a.root.clone();
        let b_id = b.info.id.clone();
        drop(a);
        drop(b);
        let reopened = super::Library::at(temp.path().to_owned());
        let list = reopened.list();
        assert_eq!(list.opened.len(), 2);
        assert_eq!(list.opened[0].0.id, b_id);
        assert_eq!(list.opened[1].0.root, a_root);
        assert_eq!(list.opened[0].1, list.opened[1].1);
        assert_eq!(super::Library::open_recent(&list.opened[0].0).unwrap().info.id, b_id);
        let mut mismatched = list.opened[0].0.clone();
        mismatched.root = a_root;
        assert!(super::Library::open_recent(&mismatched).is_err());
    }

    #[test]
    fn interface_language_survives_reopen_and_does_not_touch_project_settings() {
        use crate::locale::Language;
        let temp = tempfile::tempdir().unwrap();
        let lib = super::Library::at(temp.path().to_owned());
        assert_eq!(lib.language().unwrap(), Language::En);
        lib.set_language(Language::Ru).unwrap();
        let reopened = super::Library::at(temp.path().to_owned());
        assert_eq!(reopened.language().unwrap(), Language::Ru);
        assert!(reopened.motion_enabled().unwrap());
        reopened.set_motion_enabled(false).unwrap();
        let reopened = super::Library::at(temp.path().to_owned());
        assert!(!reopened.motion_enabled().unwrap());
        assert_eq!(reopened.language().unwrap(), Language::Ru);
        assert!(!temp.path().join(super::SETTINGS).exists());
        let motion = temp.path().join(super::MOTION);
        std::fs::write(&motion, b"invalid").unwrap();
        assert!(reopened.set_motion_enabled(true).is_err());
        assert_eq!(std::fs::read(motion).unwrap(), b"invalid");
        let data = temp.path().join(super::LANGUAGE);
        std::fs::write(&data, b"\"invalid\"").unwrap();
        assert!(reopened.set_language(Language::En).is_err());
        assert_eq!(std::fs::read(data).unwrap(), b"\"invalid\"");
    }

    use super::*;

    #[test]
    fn native_foliage_delivery_archive_allowlist_is_exact_for_nested_atlas_and_root_note() {
        let job = "asset-studio-job-AABBCCDDEEFF";
        let operation = "00000000-0000-0000-0000-000000a33001";
        let master = "asset-Épinette-00000000-0000-0000-0000-000000a33101";
        let base = format!("asset-studio-exports/{job}/{operation}");
        for leaf in [
            "README-foliage-Unity.txt".to_owned(),
            format!("{master}/textures/foliage-atlas.png"),
        ] {
            assert!(allowed_payload(Path::new(&format!("{base}/{leaf}"))));
        }
        for leaf in [
            "README-other.txt".to_owned(),
            "foliage-atlas.png".to_owned(),
            format!("{master}/README-foliage-Unity.txt"),
            format!("{master}/foliage-atlas.png"),
            format!("{master}/textures/Front.png"),
            format!("{master}/textures/child/foliage-atlas.png"),
            "asset-Épinette/textures/foliage-atlas.png".to_owned(),
        ] {
            assert!(!allowed_payload(Path::new(&format!("{base}/{leaf}"))));
        }
    }
    use assets_catalog::Kind;
    use image::{Rgba, RgbaImage};

    #[test]
    fn verified_delivery_reads_are_scoped_nonreentrant_and_reject_changed_files() {
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let path = Path::new("accepted/front.png");
        for t in [&one, &two] {
            fs::create_dir(t.path().join("accepted")).unwrap();
            fs::write(t.path().join(path), b"old bytes").unwrap();
        }
        let fail = capture_delivery_reads(one.path(), || -> Result<()> {
            open_regular_member(one.path(), path)?;
            Err("Proof failed.".into())
        });
        assert!(matches!(fail, Err(e) if e == "Proof failed."));
        let (_, pinned) = capture_delivery_reads(one.path(), || {
            assert!(capture_delivery_reads(one.path(), || Ok(())).is_err());
            open_regular_member(one.path(), path)?;
            open_regular_member(two.path(), path)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(pinned.files.len(), 1);
        assert_eq!(pinned.parents.len(), 1);
        assert!(pinned.recheck(two.path()).is_err());
        fs::write(two.path().join(path), b"different external bytes").unwrap();
        assert!(pinned.recheck(one.path()).is_ok());
        fs::write(one.path().join(path), b"new bytes, different length").unwrap();
        assert!(matches!(pinned.recheck(one.path()), Err(e) if e == DELIVERY_DRIFT));
        assert!(matches!(
            capture_delivery_reads(one.path(), || {
                open_regular_member(one.path(), path)?;
                fs::write(one.path().join(path), b"changed during proof").map_err(err)?;
                Ok(())
            }),
            Err(e) if e == DELIVERY_DRIFT
        ));
        assert!(
            capture_delivery_reads(one.path(), || open_regular_member(one.path(), path)).is_ok()
        );
    }

    #[test]
    fn native_foliage_backup_accepts_only_its_canonical_sealed_members() {
        let store = crate::asset_studio_jobs::catalog::image_roles::foliage::STORE;
        let job = "asset-studio-job-AABBCCDDEEFF";
        let item = "09397d78-c7bc-4cde-ad71-e312a206c8ca";
        let operation = "bff97d78-c7bc-4cde-ad71-e312a206c8ca";
        let path = Path::new(store).join(job).join(item).join(operation);
        for name in [
            "foliage-atlas.png",
            "atlas-map.json",
            "foliage.blend",
            "foliage.fbx",
            "foliage.glb",
            "receipt.json",
        ] {
            assert!(allowed_payload(&path.join(name)), "{name}");
        }
        for invalid in [
            path.join("report.json"),
            path.join("foliage.blend1"),
            path.join("user-note.txt"),
            Path::new(store)
                .join(job)
                .join(item)
                .join(item)
                .join("receipt.json"),
            Path::new(store)
                .join(job)
                .join(item)
                .join(operation.to_uppercase())
                .join("receipt.json"),
            Path::new(store)
                .join(job)
                .join(uuid::Uuid::nil().to_string())
                .join(operation)
                .join("receipt.json"),
        ] {
            assert!(!allowed_payload(&invalid), "{invalid:?}");
        }
    }

    #[test]
    fn shared_partition_backup_admits_only_canonical_job_operation_and_output_names() {
        let store = crate::asset_studio_jobs::catalog::image_roles::shared_sheet::PARTITION_STORE;
        let job = "asset-studio-job-AABBCCDDEEFF";
        let op = "bff97d78-c7bc-4cde-ad71-e312a206c8ca";
        let folder = Path::new(store).join(job).join(op);
        for file in [
            "receipt.json",
            "part-0.fbx",
            "part-99.glb",
            "partition.blend",
        ] {
            assert!(allowed_payload(&folder.join(file)), "{file}");
        }
        for bad in [
            format!("{store}/unrelated/{op}/part-0.glb"),
            format!("{store}/{job}/{}/partition.blend", uuid::Uuid::nil()),
            format!("{store}/{job}/{}/part-0.fbx", op.to_ascii_uppercase()),
            format!("{store}/{job}/{op}/part-08.fbx"),
            format!("{store}/{job}/{op}/part-100.glb"),
            format!("{store}/{job}/{op}/part-2.png"),
            format!("{store}/{job}/{op}/nested/receipt.json"),
            format!("{store}/{job}/{op}/../partition.blend"),
        ] {
            assert!(!allowed_payload(Path::new(&bad)), "{bad}");
        }
    }

    #[test]
    fn shared_inspection_backup_only_allows_exact_scoped_receipt_and_png_names() {
        let store = crate::asset_studio_jobs::catalog::image_roles::shared_sheet::INSPECTION_STORE;
        let job = "asset-studio-job-AABBCCDDEEFF";
        let op = "bff97d78-c7bc-4cde-ad71-e312a206c8ca";
        let png = "inspect-4879abe68f418ec5d4882cbb.png";
        let folder = Path::new(store).join(job).join(op);
        assert!(allowed_payload(&folder.join("receipt.json")));
        assert!(allowed_payload(&folder.join(png)));
        for bad in [
            format!("{store}/unrelated/{op}/{png}"),
            format!("{store}/{job}/{}/{png}", uuid::Uuid::nil()),
            format!("{store}/{job}/{}/{png}", op.to_ascii_uppercase()),
            format!("{store}/{job}/{op}/arbitrary.png"),
            format!("{store}/{job}/{op}/inspect-{}.png", "A".repeat(24)),
            format!("{store}/{job}/{op}/inspect-{}.glb", "a".repeat(24)),
            format!("{store}/{job}/{op}/nested/{png}"),
            format!("{store}/{job}/{op}/../{png}"),
        ] {
            assert!(!allowed_payload(Path::new(&bad)), "{bad}");
        }
    }

    #[test]
    fn shared_inventory_backup_only_allows_exact_native_job_and_operation_payload() {
        let store = crate::asset_studio_jobs::catalog::image_roles::shared_sheet::INVENTORY_STORE;
        let op = "bff97d78-c7bc-4cde-ad71-e312a206c8ca";
        let job = "asset-studio-job-AABBCCDDEEFF";
        assert!(crate::asset_studio_jobs::valid_id(job));
        assert!(allowed_payload(
            &Path::new(store).join(job).join(format!("{op}.json"))
        ));
        for bad in [
            format!("{store}/foreign/{op}.json"),
            format!("{store}/{job}/{}.json", uuid::Uuid::nil()),
            format!("{store}/{job}/{}.json", op.to_ascii_uppercase()),
            format!("{store}/{job}/{}.json", op.replace('-', "")),
            format!("{store}/{job}/{op}.glb"),
            format!("{store}/{job}/{op}.json.bak"),
            format!("{store}/{job}/{op}/extra.json"),
            format!("{store}/{job}/../{op}.json"),
            format!("{store}/{job}/report.json"),
        ] {
            assert!(!allowed_payload(Path::new(&bad)), "{bad}");
        }
    }
    #[test]
    fn projects_are_independent_locked_and_reopen_from_persisted_selection() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let a = lib.create("Север").unwrap();
        let b = lib.create("South").unwrap();
        assert_ne!(a.root, b.root);
        assert!(Project::open(&a.root).is_err());
        assert!(inside_project(&a.root.join("future/subdir")));
        let (ar, _) = Review::default().stage(&a.root, "A.glb", b"first").unwrap();
        let (br, _) = Review::default()
            .stage(&b.root, "B.glb", b"second")
            .unwrap();
        lib.remember(&b.root).unwrap();
        let b_path = b.root.clone();
        let a_path = a.root.clone();
        drop((a, b));
        assert_eq!(lib.active().unwrap(), Some(b_path.clone()));
        let b = Project::open(&b_path).unwrap();
        let a = Project::open(&a_path).unwrap();
        assert_eq!(Review::open(&a.root).unwrap(), ar);
        assert_eq!(Review::open(&b.root).unwrap(), br);
        assert_eq!(lib.list().rows.len(), 2);
    }

    #[test]
    fn backup_round_trip_restores_cards_references_and_revisions_as_a_new_project() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let a = lib.create("Winter").unwrap();
        let catalog = characters::Catalog::default()
            .create(&a.root, "Scout")
            .unwrap();
        let reference = temp.path().join("reference.png");
        RgbaImage::from_pixel(20, 20, Rgba([40, 45, 50, 255]))
            .save(&reference)
            .unwrap();
        let catalog = catalog
            .import_reference(&a.root, &catalog.selected().unwrap().id, &reference)
            .unwrap();
        let character = catalog.selected().unwrap();
        let ch_dir = character.path(&a.root);
        let (r, _) = Review::default()
            .stage(&ch_dir, "01.glb", b"first revision")
            .unwrap();
        let (r, _) = r.stage(&ch_dir, "02.glb", b"approved revision").unwrap();
        let r = r.accept(&ch_dir).unwrap();
        let (r, _) = r.stage(&ch_dir, "03.glb", b"pending revision").unwrap();

        let (assets, _) = assets_catalog::Catalog::default()
            .add(&a.root, "Wall.glb", Kind::Modular, b"wall")
            .unwrap();
        fs::create_dir(ch_dir.join("codex-jobs")).unwrap();
        fs::write(ch_dir.join("codex-jobs/job.log"), "temporary job").unwrap();
        let snap = lib.backup(&a, None).unwrap();
        assert!(
            !snap
                .join("files")
                .join(&character.id)
                .join("codex-jobs")
                .exists()
        );
        assert!(Project::open(&snap).is_err());
        assert!(reserved_storage(&snap.join("files")));

        let other_disk = temp.path().join("portable-backup");
        fs::rename(&snap, &other_disk).unwrap();
        let restored = lib.restore(&other_disk).unwrap();
        assert_ne!(restored.info.id, a.info.id);
        assert_ne!(restored.root, a.root);
        assert_eq!(restored.info.name, "Winter (restored)");
        assert_eq!(characters::Catalog::open(&restored.root).unwrap(), catalog);
        assert_eq!(
            assets_catalog::Catalog::open(&restored.root).unwrap(),
            assets
        );
        assert_eq!(Review::open(&character.path(&restored.root)).unwrap(), r);
        assert_eq!(Review::open(&ch_dir).unwrap(), r);
        assert_eq!(
            fs::read(character.references[0].source(&character.path(&restored.root))).unwrap(),
            fs::read(&reference).unwrap(),
        );
        assert!(!character.path(&restored.root).join("codex-jobs").exists());
        assert_eq!(plan(&a.root).unwrap(), plan(&restored.root).unwrap());

        let manifest: Backup = read_json(&other_disk.join(SNAPSHOT)).unwrap();
        let model = manifest
            .files
            .iter()
            .find(|f| f.path.extension().is_some_and(|x| x == "glb"))
            .unwrap();
        let path = other_disk.join("files").join(&model.path);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 0x80;
        fs::write(path, bytes).unwrap();
        let before = fs::read_dir(lib.home().unwrap()).unwrap().count();
        assert!(
            lib.restore(&other_disk)
                .err()
                .unwrap()
                .contains("Checksum mismatch")
        );
        assert_eq!(fs::read_dir(lib.home().unwrap()).unwrap().count(), before);
        assert_eq!(Review::open(&ch_dir).unwrap(), r);
    }

    #[test]
    fn corrupt_settings_cannot_be_overwritten_and_home_change_does_not_move_projects() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let a = lib.create("A").unwrap();
        lib.remember(&a.root).unwrap();
        let home = temp.path().join("Новые проекты");
        fs::create_dir(&home).unwrap();
        lib.set_home(&home).unwrap();
        let b = lib.create("B").unwrap();
        assert_eq!(
            b.root.parent(),
            Some(home.canonicalize().unwrap().as_path())
        );
        assert!(a.root.join(PROJECT).is_file());
        assert_eq!(lib.list().rows.len(), 2);
        let settings = lib.data.join(SETTINGS);
        fs::write(&settings, b"broken json").unwrap();
        assert!(lib.remember(&b.root).is_err());
        assert_eq!(fs::read(settings).unwrap(), b"broken json");
        assert!(lib.create("Must not create").is_err());
        assert!(a.root.join(PROJECT).is_file());
    }

    #[test]
    fn asset_gallery_reference_keeps_exact_managed_bytes_after_source_detach_and_restore() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let project = lib.create("Asset workshop").unwrap();
        let other = lib.create("Separate project").unwrap();
        let root = &project.root;
        let source = temp.path().join("cliff-front.png");
        RgbaImage::from_pixel(32, 24, Rgba([148, 87, 36, 255]))
            .save(&source)
            .unwrap();
        let (g, id) = crate::gallery::Gallery::open(root)
            .unwrap()
            .import(root, None, &[source.clone()], Some("Grey Cliff"), None)
            .unwrap();
        let image = g.get(&id).unwrap().images[0].clone();
        let revision = g.get(&id).unwrap().revision;
        let (assets, review) = assets_catalog::Catalog::default()
            .add(
                root,
                "Cliff.glb",
                assets_catalog::Kind::Modular,
                b"review fixture",
            )
            .unwrap();
        let asset = assets.active.clone().unwrap();
        let request = |state: &crate::gallery::Gallery, catalog: &assets_catalog::Catalog| {
            state.attach_to_asset(root, catalog, &id, revision, &image.sha256, &asset)
        };
        let (next, added) = request(&g, &assets).unwrap();
        assert!(added);
        assert!(request(&g, &assets).is_err()); // stale destination snapshot
        assert_eq!(request(&g, &next).unwrap(), (next.clone(), false));
        assert!(
            g.attach_to_asset(root, &next, &id, revision + 1, &image.sha256, &asset)
                .is_err()
        );
        assert!(
            g.attach_to_asset(root, &next, &id, revision, &"a".repeat(64), &asset)
                .is_err()
        );
        assert!(
            g.attach_to_asset(&other.root, &next, &id, revision, &image.sha256, &asset)
                .is_err()
        );
        assert!(
            assets_catalog::Catalog::open(&other.root)
                .unwrap()
                .entries
                .is_empty()
        );
        let detached = g.remove_image(root, &id, &image.sha256).unwrap();
        assert!(detached.get(&id).unwrap().images.is_empty());
        assert!(request(&g, &next).is_err()); // stale Gallery snapshot
        let reference = &next.get(&asset).unwrap().gallery_references[0];
        let saved_preview = fs::read(image.thumb(root)).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&backup).unwrap();
        assert_eq!(assets_catalog::Catalog::open(&restored.root).unwrap(), next);
        assert_eq!(
            fs::read(image.path(&restored.root)).unwrap(),
            fs::read(&source).unwrap()
        );
        assert_eq!(
            fs::read(reference.preview(&restored.root).unwrap()).unwrap(),
            saved_preview
        );
        assert_eq!(
            crate::workspace::Review::open(&restored.root.join("assets").join(asset)).unwrap(),
            review
        );
        fs::write(image.thumb(root), b"wrong preview").unwrap();
        assert!(lib.backup(&project, None).is_err());
    }

    #[test]
    fn backup_round_trip_includes_the_native_workflow_catalogs() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let project = lib.create("Workflow catalog").unwrap();
        crate::plan::Board::default()
            .update(&project.root, |board| {
                let id = board.new_id()?;
                board.plans.push(crate::plan::Plan {
                    id,
                    name: "Lighting".into(),
                    ..Default::default()
                });
                Ok(())
            })
            .unwrap();
        crate::notebook::Notebook::create(
            &project.root,
            "Private round trip",
            crate::notebook::Document {
                text: "Working notes".into(),
                spans: Vec::new(),
            },
        )
        .unwrap();
        crate::unity_report::create_draft(&project.root, "Lighting verification".into()).unwrap();
        let image = temp.path().join("photo.png");
        RgbaImage::from_pixel(24, 24, Rgba([40, 45, 50, 255]))
            .save(&image)
            .unwrap();
        crate::gallery::Gallery::open(&project.root)
            .unwrap()
            .import(&project.root, None, &[image], Some("North Gate"), None)
            .unwrap();
        crate::workbench_marks::Book::load(&project.root)
            .unwrap()
            .add(
                &project.root,
                crate::workbench_marks::Target {
                    source: "a".repeat(64),
                    geometry: "b".repeat(64),
                    frame: None,
                },
                crate::raster::Anchor {
                    primitive: 0,
                    triangle: 0,
                    barycentric: [1.0, 0.0, 0.0],
                    world: [0.0; 3],
                },
                "Local surface proof",
            )
            .unwrap();
        let map = crate::workbench_map_notes::tests::fixture_map("base-color", 'e');
        crate::workbench_map_notes::Book::load(&project.root)
            .unwrap()
            .write(
                &project.root,
                &map,
                crate::workbench_map_notes::Edit::Add(
                    crate::workbench_map_notes::ImagePoint { u: 0.21, v: 0.15 },
                    "Weave".into(),
                ),
                || Ok(()),
            )
            .unwrap();
        let snapshot = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&snapshot).unwrap();
        for file in [
            "plan.json",
            "private-notebook.json",
            "gallery.json",
            "unity-reports.json",
            crate::workbench_marks::INDEX,
            crate::workbench_map_notes::INDEX,
        ] {
            assert_eq!(
                fs::read(project.root.join(file)).unwrap(),
                fs::read(restored.root.join(file)).unwrap()
            );
        }
        let gallery = crate::gallery::Gallery::open(&restored.root).unwrap();
        assert_eq!(gallery.concepts[0].name, "North Gate");
        assert!(gallery.concepts[0].images[0].path(&restored.root).is_file());
    }

    #[test]
    fn failed_backup_and_unsafe_locations_do_not_publish_anything() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let a = lib.create("A").unwrap();
        let (r, _) = Review::default()
            .stage(&a.root, "A.glb", b"original")
            .unwrap();
        let stored = r.current.as_ref().unwrap().path(&a.root);
        fs::write(&stored, b"corrupt!").unwrap();
        let backups = lib.backup_home();
        assert!(
            lib.backup(&a, None)
                .err()
                .unwrap()
                .contains("Checksum mismatch")
        );
        assert_eq!(fs::read_dir(backups).unwrap().count(), 0);
        assert!(lib.set_home(&a.root).is_err());
        assert!(lib.backup(&a, Some(&a.root)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_storage_without_following_it() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("app-data"));
        let a = lib.create("A").unwrap();
        let outside = temp.path().join("elsewhere");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, a.root.join("objects")).unwrap();
        assert!(lib.backup(&a, None).is_err());
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        assert_eq!(fs::read_dir(lib.backup_home()).unwrap().count(), 0);
    }
}
