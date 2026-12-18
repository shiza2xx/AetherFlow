//! Windows native update transport. No login headers, implicit redirects or
//! background install. A packaged version and an explicit UI action are required.
use crate::native_update_manifest::{self as manifest, Verified};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use semver::Version;
use std::{ffi::c_void, io::{self, Read}, path::{Path, PathBuf}, ptr, sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};
use url::Url;

type Internet = *mut c_void;
const SECURE: u32 = 0x0080_0000;
const NO_PROXY: u32 = 1;
const DISABLE_FEATURE: u32 = 63;
const NO_COOKIES_REDIRECTS_AUTH: u32 = 1 | 2 | 4;
const STATUS_NUMBER: u32 = 19 | 0x2000_0000;
const LOCATION: u32 = 33;
const UPDATE_KEY_SPKI: &str = "MCowBQYDK2VwAyEAimuqKK4xjqfDDM6QdC48Ccqkv0P48R9NkQzPHV7hlxs=";
const ED25519_SPKI_HEADER: &[u8] = &[0x30,0x2a,0x30,0x05,0x06,0x03,0x2b,0x65,0x70,0x03,0x21,0x00];

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> Internet;
    fn WinHttpConnect(session: Internet, server: *const u16, port: u16, reserved: u32) -> Internet;
    fn WinHttpOpenRequest(connection: Internet, verb: *const u16, object: *const u16,
        version: *const u16, referer: *const u16, accept: *const *const u16, flags: u32) -> Internet;
    fn WinHttpSetTimeouts(handle: Internet, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
    fn WinHttpSetOption(handle: Internet, option: u32, buffer: *mut c_void, length: u32) -> i32;
    fn WinHttpSendRequest(handle: Internet, headers: *const u16, header_len: u32,
        optional: *mut c_void, optional_len: u32, total_len: u32, context: usize) -> i32;
    fn WinHttpReceiveResponse(handle: Internet, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(handle: Internet, level: u32, name: *const u16,
        buffer: *mut c_void, length: *mut u32, index: *mut u32) -> i32;
    fn WinHttpReadData(handle: Internet, buffer: *mut c_void, length: u32, received: *mut u32) -> i32;
    fn WinHttpCloseHandle(handle: Internet) -> i32;
}

struct Handle(Internet);

impl Handle {
    fn checked(raw: Internet) -> Result<Self, String> {
        if raw.is_null() { Err("Could not open the Windows HTTPS connection.".into()) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) { unsafe { WinHttpCloseHandle(self.0); } }
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
fn ok(value: i32, reason: &str) -> Result<(), String> {
    if value != 0 { Ok(()) } else { Err(reason.into()) }
}

struct Body<'a> {
    request: Handle,
    _connection: Handle,
    _session: Handle,
    deadline: Instant,
    cancel: &'a AtomicBool,
}
impl Read for Body<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Acquire) || Instant::now() > self.deadline {
            return Err(io::Error::other("Update cancelled or timed out"));
        }
        let mut read = 0;
        let length = buf.len().min(u32::MAX as usize) as u32;
        let result = unsafe { WinHttpReadData(self.request.0,buf.as_mut_ptr().cast(),length,&mut read) };
        if result == 0 { Err(io::Error::last_os_error()) } else { Ok(read as usize) }
    }
}

fn get<'a>(start: &Url, duration: Duration, cancel: &'a AtomicBool) -> Result<Option<Body<'a>>, String> {
    let deadline = Instant::now() + duration;
    let mut current = start.clone();
    for hops in 0..=manifest::MAX_REDIRECTS {
        if cancel.load(Ordering::Acquire) || Instant::now() > deadline {
            return Err("Update cancelled or timed out.".into());
        }
        let agent = wide("AetherFlow Native");
        let host = wide(current.host_str().ok_or("Release URL has no host.")?);
        let target = wide(&current[url::Position::BeforePath..url::Position::AfterQuery]);
        let session = Handle::checked(unsafe { WinHttpOpen(agent.as_ptr(),NO_PROXY,ptr::null(),ptr::null(),0) })?;
        ok(unsafe { WinHttpSetTimeouts(session.0,10000,15000,15000,15000) }, "Cannot set update timeouts.")?;
        let connection = Handle::checked(unsafe { WinHttpConnect(session.0,host.as_ptr(),443,0) })?;
        let method = wide("GET");
        let request = Handle::checked(unsafe {
            WinHttpOpenRequest(connection.0,method.as_ptr(),target.as_ptr(),ptr::null(),ptr::null(),ptr::null(),SECURE)
        })?;
        let mut disabled: u32 = NO_COOKIES_REDIRECTS_AUTH;
        ok(unsafe { WinHttpSetOption(request.0,DISABLE_FEATURE,(&mut disabled as *mut u32).cast(),4) },
            "Cannot disable update cookies, authentication or implicit redirects.")?;
        ok(unsafe { WinHttpSendRequest(request.0,ptr::null(),0,ptr::null_mut(),0,0,0) }, "Could not contact the update server.")?;
        ok(unsafe { WinHttpReceiveResponse(request.0,ptr::null_mut()) }, "Could not receive the update response.")?;
        let mut status: u32 = 0;
        let mut size = 4;
        ok(unsafe { WinHttpQueryHeaders(request.0,STATUS_NUMBER,ptr::null(),(&mut status as *mut u32).cast(),&mut size,ptr::null_mut()) },
            "Could not read the update response status.")?;
        match status {
            200 => return Ok(Some(Body { request, _connection: connection, _session: session, deadline, cancel })),
            404 => return Ok(None),
            301 | 302 | 303 | 307 | 308 => {
                let mut buffer = vec![0u16;16385];
                let mut length = (buffer.len()*2) as u32;
                ok(unsafe { WinHttpQueryHeaders(request.0,LOCATION,ptr::null(),buffer.as_mut_ptr().cast(),&mut length,ptr::null_mut()) },
                    "Missing or oversized update redirect.")?;
                if !length.is_multiple_of(2) || length as usize >= buffer.len()*2 {
                    return Err("Malformed update redirect.".into());
                }
                let trim = &buffer[..length as usize/2];
                let url = String::from_utf16(trim).map_err(|_| "Malformed update redirect.")?;
                current = manifest::trusted_release_redirect(start,&current,url.trim_end_matches('\0'),hops)?;
            }
            _ => return Err(format!("Update server returned HTTP {status}.")),
        }
    }
    Err("Too many update redirects.".into())
}

fn key() -> Result<[u8;32], String> {
    let bytes = STANDARD.decode(UPDATE_KEY_SPKI).map_err(|_| "Invalid native release key.")?;
    let raw = bytes.strip_prefix(ED25519_SPKI_HEADER).ok_or("Invalid native release key.")?;
    raw.try_into().map_err(|_| "Invalid native release key.".into())
}

pub(crate) fn installed_version() -> Option<Version> {
    Version::parse(option_env!("AETHERFLOW_NATIVE_INSTALLED_VERSION")?).ok()
}

pub(crate) fn check(cancel: &AtomicBool) -> Result<Option<Verified>, String> {
    let installed = installed_version().ok_or("This development build does not use the Windows update feed.")?;
    let feed = manifest::exact_release_url(manifest::FEED)?;
    let Some(source) = get(&feed,Duration::from_secs(60),cancel)? else { return Ok(None); };
    let mut bytes = Vec::new();
    source.take(8193).read_to_end(&mut bytes).map_err(|_| "Could not read the update manifest.")?;
    manifest::verify_manifest(&bytes,&installed,&key()?).map_err(str::to_owned)
}

pub(crate) fn download(update: &Verified, dir: &Path, cancel: &AtomicBool) -> Result<(), String> {
    if update.recheck_staged(dir).is_ok() { return Ok(()); }
    let start = update.asset_url()?;
    let body = get(&start,Duration::from_secs(900),cancel)?.ok_or("The signed setup file is not available.")?;
    update.stage_payload(dir,body)
}

pub(crate) fn stage_root() -> Result<PathBuf, String> {
    let proposed = crate::workspace::default_root().and_then(|dir| dir.parent().map(|p|p.to_owned()))
        .ok_or("Could not locate app-owned data.")?;
    std::fs::create_dir_all(&proposed).map_err(|e| e.to_string())?;
    let root = crate::projects::directory(&proposed)?;
    let name = Path::new("native-update-staging");
    match crate::projects::checked(&root,name)? {
        None => std::fs::create_dir(root.join(name)).map_err(|e| e.to_string())?,
        Some(meta) if meta.is_dir() => (),
        Some(_) => return Err("Update staging is not a directory.".into()),
    }
    crate::projects::directory(&root.join(name))
}

/// The UI may call this only after explicit confirmation in the
/// workspace-free maintenance window. Never kills another app or self-updates
/// silently. Inno Setup handles its own interactive confirmation.
pub(crate) fn launch(update: &Verified, stage: &Path) -> Result<(), String> {
    let installed = installed_version().ok_or("This build cannot install updates.")?;
    if update.version <= installed { return Err("The verified update is not newer.".into()); }
    let running = std::env::current_exe().map_err(|e| e.to_string())?;
    let app_dir = crate::projects::directory(running.parent().ok_or("Missing installation folder.")?)?;
    if running.file_name().and_then(|n|n.to_str()) != Some("aetherflow-desktop.exe")
        || !crate::projects::checked(&app_dir,Path::new("unins000.exe"))?.is_some_and(|m| m.is_file())
    {
        return Err("Apply updates only from the installed AetherFlow Native app.".into());
    }
    launch_verified(update,stage,&app_dir).map(|_|())
}

fn launch_verified(update: &Verified, stage: &Path, app_dir: &Path) -> Result<std::process::Child,String> {
    use std::os::windows::{fs::OpenOptionsExt, process::CommandExt};
    let stage = crate::projects::directory(stage)?;
    // Do not allow rename of a parent or write/delete sharing on the
    // verified installer between checksum validation and process creation.
    let mut chain: Vec<_> = stage.ancestors().filter(|p| p.has_root() && p.file_name().is_some()).collect();
    chain.reverse();
    let mut parents = Vec::new();
    for dir in chain {
        let open = std::fs::OpenOptions::new().access_mode(0x80).share_mode(3)
            .custom_flags(0x0220_0000).open(dir).map_err(|_| "Cannot hold the update staging directory.")?;
        let info = open.metadata().map_err(|_| "Cannot verify the update staging directory.")?;
        if !crate::projects::ordinary(&info) || !info.is_dir() {
            return Err("The update staging directory changed.".into());
        }
        parents.push(open);
    }
    if crate::projects::directory(&stage)? != stage {
        return Err("The update staging directory changed.".into());
    }
    let name = Path::new(&update.name);
    let file = crate::projects::lock_windows_executable(&stage,name)?;
    update.verify_payload(&file)?;
    let display = app_dir.to_str().ok_or("Installation folder is not a Unicode path.")?;
    let local = display.strip_prefix(r"\\?\").unwrap_or(display);
    let path = local.as_bytes();
    if !(path.len()>3 && path[0].is_ascii_alphabetic() && path[1]==b':' && path[2]==b'\\') {
        return Err("Apply updates only in a local Windows drive folder.".into());
    }
    let child = std::process::Command::new(stage.join(name)).current_dir(app_dir)
        .arg(format!("/DIR={local}"))
        .args(["/NOCLOSEAPPLICATIONS","/NORESTART"])
        .creation_flags(0x0800_0000)
        .spawn().map_err(|_| "Could not start the verified installer.")?;
    drop((file,parents));
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "makes a read-only HTTPS request to the official AetherFlow Native GitHub feed"]
    fn windows_update_feed_can_be_checked_without_downloading_or_launching_an_installer() {
        let cancel=AtomicBool::new(false);
        let start=manifest::exact_release_url(manifest::FEED).unwrap();
        match get(&start,Duration::from_secs(45),&cancel).unwrap() {
            None => eprintln!("Native GitHub feed is reachable, but no native manifest is published."),
            Some(body) => {
                let mut bytes=Vec::new();
                body.take(8193).read_to_end(&mut bytes).unwrap();
                manifest::verify_manifest(&bytes,&Version::parse("0.1.5").unwrap(),&key().unwrap()).unwrap();
                eprintln!("Native GitHub feed returned a signed manifest. No installer downloaded.");
            }
        }
    }

    #[test]
    #[ignore = "requires a harmless fixture executable built in Windows CI"]
    fn windows_verified_installer_handoff_never_launches_changed_bytes() {
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_NATIVE_INSTALLER_FIXTURE").unwrap());
        let mut payload = std::fs::read(fixture).unwrap();
        payload.resize(payload.len().max(256*1024),0);
        let offer = manifest::test_offer(&payload);
        let tmp = tempfile::tempdir().unwrap();
        let stage = tmp.path().join("staging");
        let app = tmp.path().join("app with space");
        std::fs::create_dir(&stage).unwrap();
        std::fs::create_dir(&app).unwrap();
        let marker = app.join("installer-ran.txt");
        offer.stage_payload(&stage,payload.as_slice()).unwrap();
        let staged = stage.join(&offer.name);
        payload[128] ^= 1;
        std::fs::write(&staged,&payload).unwrap();
        assert!(launch_verified(&offer,&stage,&app).is_err());
        assert!(!marker.exists());
        payload[128] ^= 1;
        std::fs::write(staged,&payload).unwrap();
        let mut child=launch_verified(&offer,&stage,&app).unwrap();
        let deadline=Instant::now()+Duration::from_secs(8);
        loop {
            if let Some(status)=child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now()>deadline {
                child.kill().unwrap();
                panic!("Harmless fixture did not exit");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let text=std::fs::read_to_string(marker).unwrap();
        assert!(text.lines().any(|line|line.starts_with("/DIR=") && line.ends_with("app with space")));
        assert!(text.lines().any(|line|line=="/NORESTART"));
        assert!(text.lines().any(|line|line=="/NOCLOSEAPPLICATIONS"));
    }
}
