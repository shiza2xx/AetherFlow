//! Fixed names only. A cooperative CAS lock for one bounded, nonportable row.
use super::{BUSY, R, Record};
use crate::{projects, viewer_inspect::same_object};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const LOCK: &str = ".viewer-capture-request.lock";
const STATE: &str = ".viewer-capture-request.json";
const MAX_BYTES: u64 = 8 * 1024;
const UNSAFE: &str = "The local viewport request mailbox is incomplete, changed or unsafe.";

pub(super) struct Mailbox {
    root: PathBuf,
    project: String,
    anchor: File,
    lock: File,
    marker: Metadata,
    // Not yet loaded, known absent, or the exact read instance.
    state: Option<Option<Metadata>>,
}

impl Mailbox {
    pub(super) fn open(root: &Path, project: &str, create: bool) -> R<Option<Self>> {
        if !projects::valid_id(project) {
            return Err("The project scope changed.".into());
        }
        let anchor = open_root(root).map_err(|_| UNSAFE)?;
        let marker = projects::open_regular_member(root, Path::new(projects::PROJECT))
            .map_err(|_| UNSAFE)
            .and_then(|f| f.metadata().map_err(|_| UNSAFE))?;
        if !projects::inspect_project(root)
            .is_ok_and(|(path, info)| path == root && info.id == project)
        {
            return Err("The project scope changed.".into());
        }
        let lock = match open_regular(root, &anchor, LOCK, Access::Update)? {
            Some(lock) => lock,
            None => {
                if open_regular(root, &anchor, STATE, Access::Read)?.is_some() {
                    return Err(UNSAFE.into());
                }
                if !create {
                    return Ok(None);
                }
                open_regular(root, &anchor, LOCK, Access::CreateLock)?.ok_or(UNSAFE)?
            }
        };
        if lock.metadata().map_err(|_| UNSAFE)?.len() != 0 {
            return Err(UNSAFE.into());
        }
        lock.try_lock().map_err(|_| BUSY)?;
        let mailbox = Self {
            root: root.into(),
            project: project.into(),
            anchor,
            lock,
            marker,
            state: None,
        };
        mailbox.recheck()?;
        Ok(Some(mailbox))
    }

    fn member(&self, name: &str, access: Access) -> R<Option<File>> {
        open_regular(&self.root, &self.anchor, name, access)
    }

    fn state_metadata(&self) -> R<Option<Metadata>> {
        self.member(STATE, Access::Read)?
            .map(|f| f.metadata().map_err(|_| UNSAFE.into()))
            .transpose()
    }

    pub(super) fn recheck(&self) -> R<()> {
        let at_root = fs::symlink_metadata(&self.root).map_err(|_| UNSAFE)?;
        let opened = self.anchor.metadata().map_err(|_| UNSAFE)?;
        if !projects::ordinary(&at_root) || !at_root.is_dir() || !same_directory(&opened, &at_root)
        {
            return Err(UNSAFE.into());
        }
        let marker = projects::open_regular_member(&self.root, Path::new(projects::PROJECT))
            .map_err(|_| UNSAFE)?
            .metadata()
            .map_err(|_| UNSAFE)?;
        if !same_object(&self.marker, &marker)
            || !projects::inspect_project(&self.root)
                .is_ok_and(|(path, info)| path == self.root && info.id == self.project)
        {
            return Err(UNSAFE.into());
        }
        let named_lock = self
            .member(LOCK, Access::Update)?
            .ok_or(UNSAFE)?
            .metadata()
            .map_err(|_| UNSAFE)?;
        if named_lock.len() != 0
            || !same_object(&named_lock, &self.lock.metadata().map_err(|_| UNSAFE)?)
        {
            return Err(UNSAFE.into());
        }
        if let Some(expected) = &self.state {
            match (expected, self.state_metadata()?) {
                (None, None) => (),
                (Some(before), Some(after)) if same_object(before, &after) => (),
                _ => return Err(UNSAFE.into()),
            }
        }
        Ok(())
    }

    pub(super) fn load(&mut self) -> R<Option<Record>> {
        self.recheck()?;
        let Some(file) = self.member(STATE, Access::Read)? else {
            self.state = Some(None);
            self.recheck()?;
            return Ok(None);
        };
        let stamp = file.metadata().map_err(|_| UNSAFE)?;
        let len = stamp.len();
        if !(1..=MAX_BYTES).contains(&len) {
            return Err(UNSAFE.into());
        }
        let mut raw = Vec::with_capacity(len as usize);
        file.take(len + 1)
            .read_to_end(&mut raw)
            .map_err(|_| UNSAFE)?;
        if raw.len() as u64 != len {
            return Err(UNSAFE.into());
        }
        let row: Record = serde_json::from_slice(&raw).map_err(|_| UNSAFE)?;
        if !row.valid() || row.offer.scope.project_id != self.project {
            return Err(UNSAFE.into());
        }
        self.state = Some(Some(stamp));
        self.recheck()?;
        Ok(Some(row))
    }

    pub(super) fn write(&mut self, row: &Record) -> R<()> {
        let replacing = self.state.as_ref().ok_or(UNSAFE)?.is_some();
        if !row.valid() || row.offer.scope.project_id != self.project {
            return Err(UNSAFE.into());
        }
        let raw = serde_json::to_vec(row).map_err(|_| UNSAFE)?;
        if raw.len() as u64 > MAX_BYTES {
            return Err(UNSAFE.into());
        }
        self.recheck()?;
        let temporary = format!(".viewer-capture-request-stage-{}", Uuid::new_v4());
        let mut file = self.member(&temporary, Access::Create)?.ok_or(UNSAFE)?;
        let result = (|| -> R<()> {
            file.write_all(&raw)
                .and_then(|()| file.sync_all())
                .map_err(|_| UNSAFE)?;
            drop(file);
            self.recheck()?;
            replace(&self.root, &self.anchor, &temporary, replacing).map_err(|_| UNSAFE)?;
            #[cfg(unix)]
            self.anchor.sync_all().map_err(|_| UNSAFE)?;
            self.state = Some(Some(self.state_metadata()?.ok_or(UNSAFE)?));
            self.recheck()
        })();
        // Only the internally generated temporary name, anchored to our root.
        remove_temporary(&self.root, &self.anchor, &temporary);
        result
    }
}

#[derive(Clone, Copy)]
enum Access {
    Read,
    Update,
    CreateLock,
    Create,
}

fn open_regular(root: &Path, anchor: &File, name: &str, access: Access) -> R<Option<File>> {
    match open_file(root, anchor, name, access) {
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && matches!(access, Access::Read | Access::Update) =>
        {
            Ok(None)
        }
        Err(_) => Err(UNSAFE.into()),
        Ok(file) => {
            let meta = file.metadata().map_err(|_| UNSAFE)?;
            if !projects::ordinary(&meta) || !meta.is_file() {
                return Err(UNSAFE.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
                    return Err(UNSAFE.into());
                }
            }
            Ok(Some(file))
        }
    }
}

#[cfg(unix)]
fn open_root(root: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)
}

#[cfg(windows)]
fn open_root(root: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Hold the exact ordinary root without FILE_SHARE_DELETE while working.
    OpenOptions::new()
        .read(true)
        .share_mode(3)
        .custom_flags(0x0220_0000)
        .open(root)
}

#[cfg(unix)]
fn same_directory(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(windows)]
fn same_directory(a: &Metadata, b: &Metadata) -> bool {
    same_object(a, b)
}

#[cfg(unix)]
fn open_file(_root: &Path, anchor: &File, name: &str, access: Access) -> io::Result<File> {
    use std::{
        ffi::CString,
        os::fd::{AsRawFd, FromRawFd},
    };
    let name = CString::new(name)?;
    let flags = match access {
        Access::Read => libc::O_RDONLY,
        Access::Update => libc::O_RDWR,
        Access::CreateLock => libc::O_RDWR | libc::O_CREAT,
        Access::Create => libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
    };
    let fd = unsafe {
        libc::openat(
            anchor.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600 as libc::mode_t,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(windows)]
fn open_file(root: &Path, _anchor: &File, name: &str, access: Access) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(!matches!(access, Access::Read))
        .create(matches!(access, Access::CreateLock))
        .create_new(matches!(access, Access::Create))
        .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(root.join(name))
}

#[cfg(unix)]
fn replace(_root: &Path, anchor: &File, source: &str, replacing: bool) -> io::Result<()> {
    use std::{ffi::CString, os::fd::AsRawFd};
    let src = CString::new(source)?;
    let dest = CString::new(STATE)?;
    let fd = anchor.as_raw_fd();
    if replacing {
        return if unsafe { libc::renameat(fd, src.as_ptr(), fd, dest.as_ptr()) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
    }
    #[cfg(target_os = "linux")]
    {
        return if unsafe {
            libc::renameat2(fd, src.as_ptr(), fd, dest.as_ptr(), libc::RENAME_NOREPLACE)
        } == 0
        {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        if unsafe { libc::linkat(fd, src.as_ptr(), fd, dest.as_ptr(), 0) } != 0
            || unsafe { libc::unlinkat(fd, src.as_ptr(), 0) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
fn replace(root: &Path, _anchor: &File, source: &str, replacing: bool) -> io::Result<()> {
    let src = root.join(source);
    if replacing {
        fs::rename(src, root.join(STATE))
    } else {
        fs::hard_link(&src, root.join(STATE))?;
        fs::remove_file(src)
    }
}

#[cfg(unix)]
fn remove_temporary(_root: &Path, anchor: &File, name: &str) {
    use std::{ffi::CString, os::fd::AsRawFd};
    if let Ok(name) = CString::new(name) {
        let _ = unsafe { libc::unlinkat(anchor.as_raw_fd(), name.as_ptr(), 0) };
    }
}

#[cfg(windows)]
fn remove_temporary(root: &Path, _anchor: &File, name: &str) {
    let _ = fs::remove_file(root.join(name));
}
