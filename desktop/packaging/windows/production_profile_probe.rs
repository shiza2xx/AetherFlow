//! Windows-only handle and profile checks, exercised on a disposable directory.
#![cfg(windows)]

use std::{
    ffi::{OsString, c_void},
    fs::{File, OpenOptions},
    io,
    mem::{MaybeUninit, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, RawHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};

type Ptr = *mut c_void;
const REPARSE: u32 = 0x400;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const READ_CONTROL_AND_ATTRIBUTES: u32 = 0x0002_0080;
const OWNER_AND_DACL: u32 = 0x0000_0005;
const DACL_PROTECTED: u16 = 0x1000;

#[repr(C)]
struct SecurityAttributes {
    size: u32,
    descriptor: Ptr,
    inherit_handle: i32,
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
struct FileId {
    volume: u64,
    id: [u8; 16],
}

#[repr(C)]
struct TokenUser {
    sid: Ptr,
    attributes: u32,
}

#[repr(C)]
struct Acl {
    revision: u8,
    reserved: u8,
    size: u16,
    ace_count: u16,
    reserved2: u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateDirectoryW(path: *const u16, attrs: *const SecurityAttributes) -> i32;
    fn GetCurrentProcess() -> RawHandle;
    fn CloseHandle(handle: RawHandle) -> i32;
    fn LocalFree(memory: Ptr) -> Ptr;
    fn GetFileInformationByHandleEx(handle: RawHandle, class: i32, info: Ptr, len: u32) -> i32;
    fn GetFinalPathNameByHandleW(handle: RawHandle, name: *mut u16, len: u32, flags: u32) -> u32;
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
    fn GetTokenInformation(
        token: RawHandle,
        class: i32,
        out: Ptr,
        len: u32,
        needed: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: Ptr, string: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        descriptor: *mut Ptr,
        size: *mut u32,
    ) -> i32;
    fn EqualSid(left: Ptr, right: Ptr) -> i32;
    fn GetSecurityInfo(
        handle: RawHandle,
        kind: i32,
        flags: u32,
        owner: *mut Ptr,
        group: *mut Ptr,
        dacl: *mut *const Acl,
        sacl: *mut Ptr,
        descriptor: *mut Ptr,
    ) -> u32;
    fn GetSecurityDescriptorOwner(descriptor: Ptr, owner: *mut Ptr, defaulted: *mut i32) -> i32;
    fn GetSecurityDescriptorDacl(
        descriptor: Ptr,
        present: *mut i32,
        acl: *mut *const Acl,
        defaulted: *mut i32,
    ) -> i32;
    fn GetSecurityDescriptorControl(descriptor: Ptr, control: *mut u16, revision: *mut u32) -> i32;
}
struct Local(Ptr);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}
struct Token(RawHandle);
impl Drop for Token {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn unsafe_folder() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Unsafe Windows Production folder",
    )
}
fn wide(value: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
    let mut words: Vec<_> = value.encode_wide().collect();
    if words.contains(&0) {
        return Err(unsafe_folder());
    }
    words.push(0);
    Ok(words)
}
fn descriptor() -> io::Result<Local> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), 8, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Token(token);
    let mut len = 0;
    unsafe { GetTokenInformation(token.0, 1, null_mut(), 0, &mut len) };
    if len < size_of::<TokenUser>() as u32 || len > 4096 {
        return Err(unsafe_folder());
    }
    let mut buffer = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    if unsafe { GetTokenInformation(token.0, 1, buffer.as_mut_ptr().cast(), len, &mut len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe { &*buffer.as_ptr().cast::<TokenUser>() }.sid;
    let mut sid_text = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _sid_guard = Local(sid_text.cast());
    let length = (0..192)
        .find(|i| unsafe { *sid_text.add(*i) == 0 })
        .ok_or_else(unsafe_folder)?;
    let sid = String::from_utf16(unsafe { std::slice::from_raw_parts(sid_text, length) })
        .map_err(|_| unsafe_folder())?;
    if !sid.starts_with("S-1-") || !sid[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err(unsafe_folder());
    }
    // Protected ACL, explicitly owned by the current user. Files and child folders
    // inherit only the same two grants. Never fix an existing foreign ACL in place.
    let sddl = format!("O:{sid}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{sid})");
    let sddl = wide(std::ffi::OsStr::new(&sddl))?;
    let mut d = Local(null_mut());
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut d.0, null_mut())
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(d)
}
fn matches_acl(handle: RawHandle) -> io::Result<()> {
    let want = descriptor()?;
    let mut want_owner = null_mut();
    let (mut want_acl, mut present, mut defaulted) = (null(), 0, 0);
    if unsafe { GetSecurityDescriptorOwner(want.0, &mut want_owner, &mut defaulted) } == 0
        || unsafe { GetSecurityDescriptorDacl(want.0, &mut present, &mut want_acl, &mut defaulted) }
            == 0
        || want_owner.is_null()
        || present == 0
        || want_acl.is_null()
    {
        return Err(unsafe_folder());
    }
    let mut got = Local(null_mut());
    let (mut owner, mut acl) = (null_mut(), null());
    let status = unsafe {
        GetSecurityInfo(
            handle,
            1,
            OWNER_AND_DACL,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut got.0,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let (mut control, mut revision) = (0, 0);
    if owner.is_null()
        || acl.is_null()
        || got.0.is_null()
        || unsafe { EqualSid(owner, want_owner) } == 0
        || unsafe { GetSecurityDescriptorControl(got.0, &mut control, &mut revision) } == 0
        || control & DACL_PROTECTED == 0
    {
        return Err(unsafe_folder());
    }
    let len = unsafe { (*want_acl).size as usize };
    if len < size_of::<Acl>()
        || len != unsafe { (*acl).size as usize }
        || unsafe { std::slice::from_raw_parts(acl.cast::<u8>(), len) }
            != unsafe { std::slice::from_raw_parts(want_acl.cast::<u8>(), len) }
    {
        return Err(unsafe_folder());
    }
    Ok(())
}
fn checked_path(path: &Path) -> io::Result<()> {
    use std::path::Component;
    if !path.is_absolute()
        || path.components().any(|part| match part {
            Component::CurDir | Component::ParentDir => true,
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                text.ends_with(['.', ' ']) || text.contains([':', '/'])
            }
            _ => false,
        })
    {
        return Err(unsafe_folder());
    }
    Ok(())
}

fn capture(path: &Path, private: bool) -> io::Result<FileId> {
    checked_path(path)?;
    let mut open = OpenOptions::new();
    open.read(true)
        .access_mode(if private {
            READ_CONTROL_AND_ATTRIBUTES
        } else {
            0x80
        })
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT);
    let file = open.open(path)?;
    file_id(path, &file, private)
}
fn file_id(path: &Path, file: &File, private: bool) -> io::Result<FileId> {
    let handle = file.as_raw_handle();
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & REPARSE != 0 {
        return Err(unsafe_folder());
    }
    let mut full = vec![0; 32768];
    let length =
        unsafe { GetFinalPathNameByHandleW(handle, full.as_mut_ptr(), full.len() as u32, 0) }
            as usize;
    if length == 0
        || length >= full.len()
        || PathBuf::from(OsString::from_wide(&full[..length])).as_os_str() != path.as_os_str()
    {
        return Err(unsafe_folder());
    }
    let mut id = MaybeUninit::<FileId>::uninit();
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            18,
            id.as_mut_ptr().cast(),
            size_of::<FileId>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if private {
        matches_acl(handle)?;
    }
    Ok(unsafe { id.assume_init() })
}
fn create_private(path: &Path) -> io::Result<()> {
    checked_path(path)?;
    let owned = descriptor()?;
    let name = wide(path.as_os_str())?;
    let attrs = SecurityAttributes {
        size: size_of::<SecurityAttributes>() as u32,
        descriptor: owned.0,
        inherit_handle: 0,
    };
    if unsafe { CreateDirectoryW(name.as_ptr(), &attrs) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[repr(C)]
struct FileStandardInfo {
    allocation_size: i64,
    end_of_file: i64,
    number_of_links: u32,
    delete_pending: u8,
    directory: u8,
}

fn executable_file_identity(file: &File) -> io::Result<(FileId, u64, u64, u64)> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & REPARSE != 0 {
        return Err(unsafe_folder());
    }
    let handle = file.as_raw_handle();
    let mut standard = MaybeUninit::<FileStandardInfo>::zeroed();
    let mut id = MaybeUninit::<FileId>::uninit();
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            1,
            standard.as_mut_ptr().cast(),
            size_of::<FileStandardInfo>() as u32,
        )
    } == 0
        || unsafe {
            GetFileInformationByHandleEx(
                handle,
                18,
                id.as_mut_ptr().cast(),
                size_of::<FileId>() as u32,
            )
        } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let standard = unsafe { standard.assume_init() };
    if standard.number_of_links != 1
        || standard.directory != 0
        || standard.delete_pending != 0
        || standard.end_of_file < 1
        || standard.end_of_file as u64 != meta.len()
    {
        return Err(unsafe_folder());
    }
    Ok((
        unsafe { id.assume_init() },
        meta.len(),
        meta.creation_time(),
        meta.last_write_time(),
    ))
}

fn executable_witness(root: &Path) -> io::Result<()> {
    let original = root.join("selected.exe");
    let twin = root.join("hardlink.exe");
    let held = root.join("renamed.exe");
    std::fs::write(&original, b"same executable bytes")?;
    let fingerprint =
        |path: &Path| -> io::Result<_> { executable_file_identity(&File::open(path)?) };
    let first = fingerprint(&original)?;
    assert_eq!(fingerprint(&original)?, first);
    std::fs::hard_link(&original, &twin)?;
    assert!(fingerprint(&original).is_err());
    assert!(fingerprint(&twin).is_err());
    std::fs::remove_file(&twin)?;
    std::fs::rename(&original, &held)?;
    assert_eq!(fingerprint(&held)?, first);
    std::fs::write(&original, b"same executable bytes")?;
    assert_ne!(fingerprint(&original)?.0, first.0);
    println!("Executable identity rejects hard links and detects a same-byte replacement.");
    Ok(())
}

fn main() -> io::Result<()> {
    let provided = std::env::args_os().nth(1).ok_or_else(unsafe_folder)?;
    let root = std::fs::canonicalize(provided)?;
    let regular = root.join("normal directory");
    let private = root.join("private directory");
    let renamed = root.join("renamed directory");
    std::fs::create_dir(&regular)?;
    assert!(capture(&regular, false).is_ok());
    assert!(
        capture(&regular, true).is_err(),
        "Default inherited DACL was accepted."
    );
    create_private(&private)?;
    let first = capture(&private, true)?;
    assert_eq!(first, capture(&private, true)?);
    assert!(
        create_private(&private).is_err(),
        "Existing folder was overwritten."
    );
    std::fs::rename(&private, &renamed)?;
    assert_eq!(first, capture(&renamed, true)?);
    create_private(&private)?;
    assert_ne!(first, capture(&private, true)?);
    // PathBuf::push normalizes parents on verbatim Windows paths.
    // Append raw code units so the negative control really contains an alias.
    let mut raw_alias = root.as_os_str().to_owned();
    raw_alias.push(r"\normal directory\..\private directory");
    let alias = PathBuf::from(raw_alias);
    assert!(
        alias
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    );
    assert_ne!(alias.as_os_str(), private.as_os_str());
    assert!(
        capture(&alias, true).is_err(),
        "Parent traversal was accepted."
    );
    executable_witness(&root)?;
    println!(
        "Windows protected owner ACL, exact final path, and same-name replacement checks passed."
    );
    Ok(())
}
