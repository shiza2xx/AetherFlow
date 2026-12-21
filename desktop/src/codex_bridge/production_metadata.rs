//! Character-scoped App Server integration. No implicit turns, login,
//! profile import, transcript hydration, or arbitrary RPC methods.
use super::*;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[cfg(not(windows))]
const STOCK_VERSION: &str = "0.172.0-alpha.2";
#[cfg(windows)]
const STOCK_VERSION: &str = "0.173.0";
#[cfg(not(windows))]
const STOCK_BINARY: &str = "b8c20a7af7f4608bd02dea61981fa42de10e49101ae19bfa9bff1ed6bc400ec0";
#[cfg(windows)]
const STOCK_BINARY: &str = "ca2ad541683b3743e62bc3fb8b4d226bb4b88b555314e902a9851b45dd5fcaf7";
const SCHEMA: &str = "032bc2b0976e845c9ed2f309b3e1ff6fe248d86f2657cecd237d4a5f96ed3950";
const MAX_BINARY: u64 = 512 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Adapter {
    executable: PathBuf,
    #[cfg(test)]
    fixture: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pin {
    pub(crate) executable_sha256: String,
    pub(crate) executable_identity: String,
    pub(crate) version: String,
    pub(crate) schema: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Thread {
    pub(crate) id: Uuid,
    pub(crate) tree_sha256: String,
    pub(crate) created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Idle {
    Verified,
    Unconfirmed,
}

fn opaque(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:.".contains(&c))
}

fn digest(domain: &[u8], value: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(value.as_bytes());
    format!("{:x}", hash.finalize())
}

fn executable_identity(path: &Path, file: &fs::File) -> Result<String, String> {
    let metadata = file.metadata().map_err(|_| "Cannot verify the Codex executable.")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow production CLI identity v1\0");
        hash.update(path.as_os_str().as_encoded_bytes());
        for value in [metadata.dev(), metadata.ino(), metadata.len()] {
            hash.update(value.to_le_bytes());
        }
        for value in [
            metadata.ctime(),
            metadata.ctime_nsec(),
            metadata.mtime(),
            metadata.mtime_nsec(),
        ] {
            hash.update(value.to_le_bytes());
        }
        Ok(format!("{:x}", hash.finalize()))
    }
    #[cfg(windows)]
    {
        use std::{ffi::c_void, mem::{size_of, MaybeUninit}, os::windows::{ffi::OsStrExt, fs::MetadataExt, io::{AsRawHandle, RawHandle}}};
        #[repr(C)]
        struct FileId { volume: u64, id: [u8; 16] }
        #[repr(C)]
        struct StandardInfo { allocation: i64, length: i64, links: u32, delete_pending: u8, directory: u8 }
        #[link(name="kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandleEx(handle: RawHandle, class: i32, info: *mut c_void, len: u32) -> i32;
        }
        let err = "Cannot verify the exact Windows Codex executable.";
        if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 { return Err(err.into()); }
        let mut standard = MaybeUninit::<StandardInfo>::zeroed();
        let mut identity = MaybeUninit::<FileId>::uninit();
        let handle = file.as_raw_handle();
        if unsafe { GetFileInformationByHandleEx(handle, 1, standard.as_mut_ptr().cast(), size_of::<StandardInfo>() as u32) } == 0
            || unsafe { GetFileInformationByHandleEx(handle, 18, identity.as_mut_ptr().cast(), size_of::<FileId>() as u32) } == 0
        { return Err(err.into()); }
        let standard = unsafe { standard.assume_init() };
        let identity = unsafe { identity.assume_init() };
        if standard.links != 1 || standard.delete_pending != 0 || standard.directory != 0
            || standard.length < 1 || standard.length as u64 != metadata.len()
        { return Err(err.into()); }
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow Windows production CLI identity v1\0");
        for unit in path.as_os_str().encode_wide() { hash.update(unit.to_le_bytes()); }
        hash.update(identity.volume.to_le_bytes());
        hash.update(identity.id);
        for value in [metadata.len(), metadata.creation_time(), metadata.last_write_time()] {
            hash.update(value.to_le_bytes());
        }
        Ok(format!("{:x}", hash.finalize()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, metadata);
        Err("Stable Codex executable identity is not supported on this platform yet.".into())
    }
}

#[cfg(windows)]
fn lock_cli_launch(path: &Path, pin: &Pin) -> Result<(Vec<fs::File>, fs::File), String> {
    use std::os::windows::fs::OpenOptionsExt;
    let changed = "The selected Codex executable changed.";
    let parent = path.parent().ok_or(changed)?;
    let name = path.file_name().ok_or(changed)?;
    let mut chain: Vec<_> = parent.ancestors()
        .filter(|dir| dir.has_root() && dir.file_name().is_some()).collect();
    chain.reverse();
    let mut guards = Vec::new();
    for dir in chain {
        let guard = fs::OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE; no directory rename
            .custom_flags(0x0220_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            .open(dir).map_err(|_| changed)?;
        let meta = guard.metadata().map_err(|_| changed)?;
        if !projects::ordinary(&meta) || !meta.is_dir() {
            return Err(changed.into());
        }
        guards.push(guard);
    }
    let canonical = projects::directory(parent).map_err(|_| changed)?;
    if canonical.as_os_str() != parent.as_os_str() {
        return Err(changed.into());
    }
    let file = projects::lock_windows_executable(parent, Path::new(name)).map_err(|_| changed)?;
    if executable_identity(path, &file)? != pin.executable_identity {
        return Err(changed.into());
    }
    Ok((guards, file))
}

/// Windows may report a DOS spelling for the same canonical verbatim drive
/// path. Admit only those two spellings, not junctions, short names or suffixes.
fn exact_cli_directory(report: &str, expected: &Path) -> bool {
    #[cfg(windows)]
    {
        let Some(expected_text) = expected.to_str() else { return false; };
        let dos = expected_text.strip_prefix(r"\\?\").filter(|p| {
            let b = p.as_bytes();
            b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
        });
        (report == expected_text || dos == Some(report))
            && projects::directory(Path::new(report))
                .is_ok_and(|dir| dir.as_os_str() == expected.as_os_str())
    }
    #[cfg(not(windows))]
    {
        std::ffi::OsStr::new(report) == expected.as_os_str()
    }
}

impl Thread {
    pub(crate) fn valid(&self) -> bool {
        self.id.get_version_num() == 7
            && self.created_at > 0
            && crate::characters::valid_digest(&self.tree_sha256)
    }
}

pub(crate) struct NoteCompletion {
    pub(crate) reply:String,
    pub(crate) turn_id:String,
    pub(crate) final_text:Option<String>,
}

impl Adapter {
    pub(crate) fn selected(backend: &Backend) -> Option<Self> {
        match backend {
            Backend::Local(path) if path.is_absolute() => Some(Self {
                executable: path.clone(),
                #[cfg(test)]
                fixture: false,
            }),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(executable: PathBuf) -> Self {
        Self {
            executable,
            fixture: true,
        }
    }

    pub(crate) fn is_fixture(&self) -> bool {
        #[cfg(test)]
        { return self.fixture; }
        #[cfg(not(test))]
        false
    }

    /// Windows support is available only in the opt-in preview build.
    /// This inexpensive UI hint never verifies an executable or a profile.
    pub(crate) fn supported_platform(&self) -> bool {
        self.is_fixture() || cfg!(all(target_os = "linux", target_arch = "x86_64"))
            || cfg!(all(windows, target_arch = "x86_64", feature = "windows-codex-preview"))
    }

    pub(crate) fn pin(&self) -> Result<Pin, String> {
        let executable = &self.executable;
        let name = executable
            .file_name()
            .ok_or("Select a certified native Codex executable.")?;
        let parent = executable
            .parent()
            .ok_or("Select a certified native Codex executable.")?;
        let root =
            projects::directory(parent).map_err(|_| "Cannot verify the Codex executable.")?;
        if root.join(name).as_os_str() != executable.as_os_str() {
            return Err("Select the canonical native Codex executable, not an alias.".into());
        }
        let open = || {
            projects::open_regular_member(&root, Path::new(name))
                .map_err(|_| "Cannot verify the Codex executable.".to_owned())
        };
        let file = open()?;
        let before = file
            .metadata()
            .map_err(|_| "Cannot verify the Codex executable.")?;
        if !(1..=MAX_BINARY).contains(&before.len()) {
            return Err("The Codex executable exceeds the verification limit.".into());
        }
        let first_identity = executable_identity(executable, &file)?;
        let (_, sha) = projects::stream(file, std::io::sink(), before.len())
            .map_err(|_| "The Codex executable changed during verification.")?;
        let reopened = open()?;
        let after = reopened.metadata()
            .map_err(|_| "Cannot verify the Codex executable.")?;
        let exact_identity = executable_identity(executable, &reopened)?;
        if first_identity != exact_identity || !crate::viewer_inspect::same_object(&before, &after) {
            return Err("The Codex executable changed during verification.".into());
        }
        if !self.is_fixture() && sha != STOCK_BINARY {
            return Err(
                "This selected Codex build has no verified production session protocol.".into(),
            );
        }
        Ok(Pin {
            executable_sha256: sha,
            executable_identity: exact_identity,
            version: STOCK_VERSION.into(),
            schema: if self.is_fixture() {
                format!("test-{SCHEMA}")
            } else {
                SCHEMA.into()
            },
        })
    }

    pub(crate) fn still_pinned(&self, pin: &Pin) -> Result<(), String> {
        let path = &self.executable;
        let parent = path
            .parent()
            .ok_or("Cannot verify the selected Codex executable.")?;
        let name = path
            .file_name()
            .ok_or("Cannot verify the selected Codex executable.")?;
        if projects::directory(parent)
            .map_err(|_| "The selected Codex executable changed.")?
            .as_os_str()
            != parent.as_os_str()
        {
            return Err("The selected Codex executable changed.".into());
        }
        let file = projects::open_regular_member(parent, Path::new(name))
            .map_err(|_| "The selected Codex executable changed.")?;
        if executable_identity(path, &file)? != pin.executable_identity {
            return Err("The selected Codex executable changed.".into());
        }
        Ok(())
    }

    fn connect(
        &self,
        pin: &Pin,
        work: &Path,
        profile: &Path,
        cancel: &AtomicBool,
        send: bool,
    ) -> Result<Session, String> {
        #[cfg(windows)]
        let launch_guard = lock_cli_launch(&self.executable, pin)?;
        if &self.pin()? != pin || cancel.load(Ordering::Acquire) {
            return Err(
                "The selected Codex executable changed or the metadata check was cancelled.".into(),
            );
        }
        let home = if profile.file_name().is_some_and(|name| name == ".codex") {
            profile.parent().ok_or("The ordinary Codex home has no user directory.")?
        } else {
            // Synthetic test peer, not reachable by the native store.
            profile
        };
        let mut command = Command::new(&self.executable);
        command
            .args([
                "-c",
                "mcp_servers={}",
                "-c",
                "analytics.enabled=false",
                "app-server",
                "--listen",
                "stdio://",
            ])
            .current_dir(work)
            .env_clear()
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("CODEX_HOME", profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if !send || self.is_fixture() {
            for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
                command.env(key, "http://127.0.0.1:9");
            }
            command.env("NO_PROXY", "");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        // No env credential, arbitrary caller arguments, or legacy profile import.
        let mut server = Server::pipe(command, self.is_fixture())
            .map_err(|_| "Cannot open this exact Codex metadata transport.")?;
        #[cfg(windows)]
        drop(launch_guard);
        let info = server
            .start(cancel)
            .map_err(|_| "Codex did not complete the metadata handshake.")?;
        let version = info["userAgent"]
            .as_str()
            .filter(|ua| ua.len() <= 512)
            .and_then(|ua| ua.split_whitespace().next())
            .and_then(|ua| ua.split_once('/'));
        if version.is_none_or(|(_, v)| v != pin.version.as_str()) {
            return Err("Codex did not attest the pinned CLI version.".into());
        }
        if info["codexHome"].as_str().is_none_or(|p| !exact_cli_directory(p, profile)) {
            return Err("Codex did not attest the selected CLI home.".into());
        }
        Ok(Session { server })
    }

    pub(crate) fn create(
        &self,
        pin: &Pin,
        work: &Path,
        profile: &Path,
        cancel: &AtomicBool,
    ) -> Result<(String, Thread, Idle), String> {
        let mut child = self.connect(pin, work, profile, cancel, false)?;
        let account = child.account(cancel)?;
        let info = child.server.request(
            "thread/start",
            json!({"cwd":work,"ephemeral":false,"sandbox":"read-only","approvalPolicy":"never"}),
            RPC_TIMEOUT,
            cancel,
        ).map_err(|_| "Codex did not create an empty production thread.")?;
        let (thread, _) = parse_thread(&info["thread"], pin, work, None)?;
        verify_read_only_scope(&info, work)?;
        if child.account(cancel)? != account {
            return Err("The Codex account or workspace changed during thread creation.".into());
        }
        child.server.finish_stdio(cancel)?;
        drop(child);
        // A distinct process must prove exact durable metadata before the
        // application saves an app-owned header. We never send a first turn.
        let mut cold = self.connect(pin, work, profile, cancel, false)?;
        let (durable,idle) = cold.verify_idle_metadata(pin,work,&account,&thread,true,cancel)
            .map_err(|_| "The empty Codex session did not survive reopening with the same owner. Nothing was bound.")?;
        Ok((account, durable, idle))
    }

    pub(crate) fn check(
        &self,
        pin: &Pin,
        work: &Path,
        profile: &Path,
        account: &str,
        thread: &Thread,
        cancel: &AtomicBool,
    ) -> Result<Idle, String> {
        let mut child = self.connect(pin, work, profile, cancel, false)?;
        child.verify_exact_idle(pin,work,account,thread,cancel)
    }

    /// Provider re-proof for the exact thread recorded by an immutable fresh
    /// first-send attempt. No resume or turn, and no proposed replacement ID.
    pub(crate) fn check_first_attempt(
        &self,pin:&Pin,work:&Path,profile:&Path,account:&str,
        provisional:&Thread,cancel:&AtomicBool,
    )->Result<(Thread,Idle),String> {
        let mut child=self.connect(pin,work,profile,cancel,false)?;
        child.verify_idle_metadata(pin,work,account,provisional,true,cancel)
    }

    /// Start and send in one process; an empty thread is not yet a binding.
    /// The caller must commit a no-overwrite attempt receipt in its held
    /// owner lease. The callback runs after verification but before the only
    /// model dispatch; neither this method nor the caller should retry after
    /// the receipt is written.
    #[allow(dead_code)]
    pub(crate) fn send_first_note(
        &self, pin: &Pin, work: &Path, profile: &Path, text: &str,
        cancel: &AtomicBool,
        reserve_attempt: impl FnOnce(&str, &Thread) -> Result<(), String>,
    ) -> Result<FirstNote, String> {
        checked_prompt(text)?;
        verify_cancel(cancel)?;
        let mut child = self.connect(pin, work, profile, cancel, true)?;
        let account = child.account(cancel)?;
        let started = child.server.request(
            "thread/start",
            json!({"cwd":work,"ephemeral":false,"sandbox":"read-only","approvalPolicy":"never"}),
            RPC_TIMEOUT, cancel,
        ).map_err(|_| "Codex could not prepare a new production chat. Nothing was sent.")?;
        verify_read_only_scope(&started, work)?;
        let (thread, idle) = parse_thread(&started["thread"], pin, work, None)?;
        if idle != Idle::Verified || child.account(cancel)? != account {
            return Err("The production account or new thread changed. Nothing was sent.".into());
        }
        verify_cancel(cancel)?;
        reserve_attempt(&account, &thread)?;

        let mut reply = String::new();
        let completion = receive_typed_turn(&mut child.server, &thread.id.to_string(), json!({
            "threadId":thread.id,"cwd":work,"approvalPolicy":"never",
            "sandboxPolicy":{"type":"readOnly","networkAccess":false},
            "input":[{"type":"text","text":text.trim(),"text_elements":[]}]
        }), cancel, &mut |event| match event {
            SessionEvent::Delta(text) => reply.push_str(&text),
            SessionEvent::FinalText(text) => reply = text,
        });
        let Ok(completion) = completion else {
            return Ok(FirstNote::Unconfirmed { thread });
        };
        if child.account(cancel).ok().as_deref() != Some(account.as_str()) || reply.trim().is_empty() {
            return Ok(FirstNote::Unconfirmed { thread });
        }
        let closed_cleanly = child.server.finish_stdio(cancel).is_ok();
        drop(child);
        let membership = if closed_cleanly {
            self.check_first_attempt(pin,work,profile,&account,&thread,cancel).ok()
        } else {
            None
        };
        Ok(FirstNote::Completed {
            thread,
            reply: NoteCompletion { reply, turn_id: completion.id, final_text: completion.final_text },
            membership,
        })
    }

    /// Reopen only a previously attested thread. An unloaded thread is
    /// eligible for resume, but only the exact live idle response allows a turn.
    pub(crate) fn send_note(
        &self, pin:&Pin,work:&Path,profile:&Path,account:&str,thread:&Thread,
        text:&str,artwork:&[PathBuf],cancel:&AtomicBool,before_dispatch:impl FnOnce()->Result<(),String>,
    )->Result<NoteCompletion,String> {
        checked_prompt(text)?;
        // A Color request can include the 40 owned originals plus one checked anchor.
        if artwork.len()>41 {return Err("Too many verified images for one production request.".into());}
        let mut input=vec![json!({"type":"text","text":text.trim(),"text_elements":[]})];
        for path in artwork {
            let member=path.strip_prefix(work).map_err(|_|"Artwork is outside the saved production work folder.")?;
            let shown=path.to_str().ok_or("Codex requires a Unicode Source artwork path.")?;
            projects::open_regular_member(work,member)
                .map_err(|_|"A verified Source image is missing or unsafe.")?;
            input.push(json!({"type":"localImage","path":shown}));
        }
        verify_cancel(cancel)?;
        let mut child=self.connect(pin,work,profile,cancel,true)?;
        child.verify_exact_idle(pin,work,account,thread,cancel)?;
        let resumed=child.server.request("thread/resume",json!({
            "threadId":thread.id,"cwd":work,"excludeTurns":true,
            "sandbox":"read-only","approvalPolicy":"never",
        }),RPC_TIMEOUT,cancel)
            .map_err(|_| "Codex refused to resume this exact thread. No message was sent.")?;
        verify_read_only_scope(&resumed, work)?;
        if parse_thread(&resumed["thread"],pin,work,Some(thread))?.1!=Idle::Verified
            || child.account(cancel)?!=account {
            return Err("Production thread ownership or idle state changed during resume.".into());
        }
        before_dispatch()?;
        let mut reply=String::new();
        let completion=receive_typed_turn(&mut child.server,&thread.id.to_string(),json!({
            "threadId":thread.id,"cwd":work,"approvalPolicy":"never",
            "sandboxPolicy":{"type":"readOnly","networkAccess":false},
            "input":input
        }),cancel,&mut |e| match e {
            SessionEvent::Delta(t)=>reply.push_str(&t),
            SessionEvent::FinalText(t)=>reply=t,
        })?;
        verify_cancel(cancel)?;
        if child.account(cancel)?!=account {
            return Err("The selected production account changed while handling the note.".into());
        }
        child.server.finish_stdio(cancel)?;
        if reply.trim().is_empty() {
            return Err("Codex finished without a text reply.".into());
        }
        Ok(NoteCompletion {reply,turn_id:completion.id,final_text:completion.final_text})
    }
}

/// No implicit retry: only an error outside this enum means no turn dispatch
/// was attempted. Until the UI has a durable receipt and explicit Send, this
/// private adapter path has no production caller.
#[allow(dead_code)]
pub(crate) enum FirstNote {
    Unconfirmed { thread: Thread },
    Completed { thread: Thread, reply: NoteCompletion, membership: Option<(Thread,Idle)> },
}

struct Session {
    server: Server,
}

impl Session {
    fn verify_exact_idle(
        &mut self,pin:&Pin,work:&Path,account:&str,thread:&Thread,cancel:&AtomicBool,
    )->Result<Idle,String> {
        self.verify_idle_metadata(pin,work,account,thread,false,cancel).map(|(_,idle)|idle)
    }
    // Only a fresh create has a provisional timestamp. After matching the
    // exact ID and tree, require persistent index and read to agree exactly.
    fn verify_idle_metadata(
        &mut self,pin:&Pin,work:&Path,account:&str,thread:&Thread,
        fresh_create:bool,cancel:&AtomicBool,
    )->Result<(Thread,Idle),String> {
        if self.account(cancel)? != account {
            return Err("The saved production session belongs to another Codex account or workspace.".into());
        }
        let listed = self
            .server
            .request(
                "thread/list",
                json!({"includedThreadIds":[thread.id],"cwd":work,"limit":1,"archived":false,
                "currentAccountOnly":true,"useStateDbOnly":true}),
                RPC_TIMEOUT,
                cancel,
            )
            .map_err(|_| "Codex could not prove exact unarchived session membership.")?;
        let rows = listed["data"].as_array().filter(|rows| rows.len() == 1)
            .ok_or("The exact saved production session is missing, archived, or not visible to this account.")?;
        if !listed["nextCursor"].is_null() {
            return Err("Codex returned ambiguous saved production session metadata.".into());
        }
        let (durable,indexed) = parse_thread(&rows[0],pin,work,if fresh_create {None} else {Some(thread)})?;
        if durable.id != thread.id || durable.tree_sha256 != thread.tree_sha256 {
            return Err("The durable production thread does not match this exact new thread.".into());
        }
        let found = self
            .server
            .request(
                "thread/read",
                json!({"threadId":thread.id,"includeTurns":false}),
                RPC_TIMEOUT,
                cancel,
            )
            .map_err(|_| "Codex could not read the exact saved production session.")?;
        let (_, live) = parse_thread(&found["thread"], pin, work, Some(&durable))?;
        if self.account(cancel)? != account {
            return Err("The selected Codex account changed during the metadata check.".into());
        }
        Ok((durable,if indexed == Idle::Verified && live == Idle::Verified {
            Idle::Verified
        } else {
            Idle::Unconfirmed
        }))
    }
    fn account(&mut self, cancel: &AtomicBool) -> Result<String, String> {
        let value = self
            .server
            .request(
                "account/read",
                json!({"refreshToken":false}),
                RPC_TIMEOUT,
                cancel,
            )
            .map_err(|_| "The Codex CLI could not attest its account.")?;
        if value["account"]["type"] != "chatgpt" {
            return Err(
                "Sign in using your ordinary Codex CLI first. No model request was sent.".into(),
            );
        }
        let user = value["userId"]
            .as_str()
            .filter(|v| opaque(v))
            .ok_or("This Codex profile does not expose a stable account identity.")?;
        // The workspace display name is optional and not a stable identity.
        // Fail closed on a protocol/build that cannot attest actual routing.
        let routing = &value["workspaceRouting"];
        let workspace = routing["chatgptAccountId"]
            .as_str()
            .filter(|v| opaque(v))
            .ok_or("This Codex profile does not expose a stable workspace identity.")?;
        let origin = routing["backendOrigin"]
            .as_str()
            .filter(|v| v.len() <= 256 && (v == &"https://chatgpt.com"
                || v.starts_with("https://chatgpt.com/")))
            .ok_or("This Codex profile does not attest OpenAI workspace routing.")?;
        let policy = routing["accountRoutingOverride"]
            .as_str()
            .filter(|v| matches!(*v, "NO_CONSTRAINT" | "us" | "us_cr"))
            .ok_or("This Codex profile does not attest its workspace routing policy.")?;
        Ok(digest(b"AetherFlow production account and workspace v2\0",
                  &serde_json::to_string(&(user, workspace, origin, policy))
                      .map_err(|_| "Cannot fingerprint the Codex workspace.")?))
    }
}

fn verify_read_only_scope(value: &Json, work: &Path) -> Result<(), String> {
    let sandbox = &value["sandbox"];
    if value["cwd"].as_str().is_none_or(|p| !exact_cli_directory(p, work))
        || value["approvalPolicy"] != "never"
        || value["modelProvider"] != "openai"
        || sandbox["type"] != "readOnly"
        || !matches!(sandbox.get("networkAccess"), None | Some(Json::Bool(false)))
    {
        return Err("Codex did not attest the exact read-only production scope.".into());
    }
    Ok(())
}

// The exact native Windows CLI identifies App Server starts as vscode.
// This is not an ownership proof: the caller still checks account, exact
// thread/session ID, work folder and unarchived membership before dispatch.
fn verified_thread_source(source: Option<&str>, pin: &Pin) -> bool {
    if cfg!(windows) && pin.schema == SCHEMA && pin.executable_sha256 == STOCK_BINARY
        && pin.version == STOCK_VERSION
    {
        source == Some("vscode")
    } else {
        source == Some("appServer")
    }
}

fn parse_thread(
    value: &Json,
    pin: &Pin,
    work: &Path,
    exact: Option<&Thread>,
) -> Result<(Thread, Idle), String> {
    let mismatch = "Codex returned a different or unverified production thread.";
    let text = value["id"].as_str().ok_or(mismatch)?;
    let id = Uuid::parse_str(text).map_err(|_| mismatch)?;
    let tree = value["sessionId"]
        .as_str()
        .filter(|v| opaque(v))
        .ok_or(mismatch)?;
    let thread = Thread {
        id,
        tree_sha256: digest(b"AetherFlow production session tree v1\0", tree),
        created_at: value["createdAt"].as_i64().ok_or(mismatch)?,
    };
    if id.to_string() != text
        || !thread.valid()
        || exact.is_some_and(|saved| saved != &thread)
        || value["cwd"]
            .as_str()
            .is_none_or(|cwd| !exact_cli_directory(cwd, work))
        || value["ephemeral"] != false
        || !verified_thread_source(value["source"].as_str(), pin)
        || value["cliVersion"] != pin.version
        || value["modelProvider"] != "openai"
        || value["turns"]
            .as_array()
            .is_none_or(|turns| !turns.is_empty())
    {
        return Err(mismatch.into());
    }
    let idle = match value["status"]["type"].as_str() {
        Some("idle") => Idle::Verified,
        Some("notLoaded") => Idle::Unconfirmed,
        Some("active") => {
            return Err(
                "The saved production session is already active. It was not reopened.".into(),
            );
        }
        _ => return Err("Codex could not attest the saved thread's state.".into()),
    };
    Ok((thread, idle))
}


#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    #[ignore = "requires the exact official Windows CLI and a disposable user directory"]
    fn exact_windows_cli_metadata_uses_ordinary_empty_home() {
        let executable = fs::canonicalize(std::env::var_os("AETHERFLOW_STOCK_CODEX").unwrap()).unwrap();
        let native = Adapter::selected(&Backend::Local(executable.clone())).unwrap();
        assert_eq!(native.supported_platform(), cfg!(feature = "windows-codex-preview"));
        let pin = native.pin().unwrap();
        let guard = lock_cli_launch(&executable, &pin).unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&executable).is_err());
        drop(guard);
        let t = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(t.path()).unwrap();
        let profile = home.join(".codex");
        fs::create_dir(&profile).unwrap();
        let canonical = profile.to_str().unwrap();
        assert!(exact_cli_directory(canonical, &profile));
        let dos = canonical.strip_prefix(r"\\?\").unwrap();
        assert!(exact_cli_directory(dos, &profile));
        let wrong = home.join("wrong").join(".codex");
        fs::create_dir_all(&wrong).unwrap();
        assert!(!exact_cli_directory(wrong.to_str().unwrap(), &profile));
        assert!(!exact_cli_directory(&format!("{dos}\\\\..\\\\.codex"), &profile));
        let work = home.join("project");
        fs::create_dir(&work).unwrap();
        let cfg = profile.join("config.toml");
        let original = b"# fixture; leave unchanged\n";
        fs::write(&cfg, original).unwrap();

        let cancel = AtomicBool::new(false);
        let mut session = native.connect(&pin, &work, &profile, &cancel, false).unwrap();
        let error = session.account(&cancel).unwrap_err();
        assert!(error.contains("Sign in using your ordinary Codex CLI first"), "{error}");
        session.server.finish_stdio(&cancel).unwrap();
        assert_eq!(fs::read(cfg).unwrap(), original);
        assert!(!profile.join("auth.json").exists());
        assert!(!profile.join("sessions").exists());
        assert!(!work.join(".codex").exists());
    }

    /// Transport QA only: start an empty ephemeral thread with no login and
    /// no turn, in a disposable work folder. The product still gates thread
    /// creation on a verified account and Windows remains disabled.
    #[test]
    #[ignore = "requires stock Windows CLI; no login or model turn"]
    fn exact_windows_cli_attests_empty_read_only_thread() {
        let exe = fs::canonicalize(std::env::var_os("AETHERFLOW_STOCK_CODEX").unwrap()).unwrap();
        let native = Adapter::selected(&Backend::Local(exe)).unwrap();
        let pin = native.pin().unwrap();
        let t = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(t.path()).unwrap();
        let work = home.join("character work");
        let profile = home.join(".codex");
        fs::create_dir(&work).unwrap();
        fs::create_dir(&profile).unwrap();
        let cancel = AtomicBool::new(false);
        let mut session = native.connect(&pin, &work, &profile, &cancel, false).unwrap();
        let response = session.server.request(
            "thread/start",
            json!({"cwd":work,"ephemeral":true,"sandbox":"read-only","approvalPolicy":"never"}),
            RPC_TIMEOUT, &cancel,
        ).unwrap();
        verify_read_only_scope(&response, &work).unwrap();
        let thread = &response["thread"];
        assert_eq!(thread["ephemeral"], true);
        assert!(thread["turns"].as_array().is_some_and(|turns| turns.is_empty()));
        assert!(thread["cwd"].as_str().is_some_and(|p| exact_cli_directory(p, &work)));
        session.server.finish_stdio(&cancel).unwrap();
        assert!(!profile.join("auth.json").exists());
        assert!(!profile.join("sessions").exists());
    }

    /// Probe durable exact-thread metadata on the real transport without
    /// pretending a signed-out CLI can pass the product's account check.
    #[test]
    #[ignore = "requires stock Windows CLI; only metadata in a disposable home"]
    fn exact_windows_cli_can_cold_open_the_same_empty_saved_thread() {
        let exe = fs::canonicalize(std::env::var_os("AETHERFLOW_STOCK_CODEX").unwrap()).unwrap();
        let native = Adapter::selected(&Backend::Local(exe)).unwrap();
        let pin = native.pin().unwrap();
        let t = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(t.path()).unwrap();
        let work = home.join("character work");
        let profile = home.join(".codex");
        fs::create_dir(&work).unwrap();
        fs::create_dir(&profile).unwrap();
        let cancel = AtomicBool::new(false);
        let mut first = native.connect(&pin, &work, &profile, &cancel, false).unwrap();
        let metadata = first.server.request(
            "thread/start",
            json!({"cwd":work,"ephemeral":false,"sandbox":"read-only","approvalPolicy":"never"}),
            RPC_TIMEOUT, &cancel,
        ).unwrap();
        verify_read_only_scope(&metadata, &work).unwrap();
        let wire = &metadata["thread"];
        let id = Uuid::parse_str(wire["id"].as_str().expect("thread id")).unwrap();
        // Disposable CLI response only. Report which proof fields differ
        // without dumping paths, identifiers, session content or config.
        eprintln!(
            "windows durable start: uuid_version={} session_id={} created_at_positive={} cwd={} ephemeral={} source={} cli_version={} provider={} no_turns={} status={}",
            id.get_version_num(), wire["sessionId"].as_str().is_some_and(opaque),
            wire["createdAt"].as_i64().is_some_and(|x| x > 0),
            wire["cwd"].as_str().is_some_and(|p| exact_cli_directory(p, &work)),
            wire["ephemeral"], wire["source"], wire["cliVersion"], wire["modelProvider"],
            wire["turns"].as_array().is_some_and(|x| x.is_empty()), wire["status"]["type"],
        );
        let initial = parse_thread(wire, &pin, &work, None);
        // Official metadata RPC; see if an explicitly named test session
        // survives a clean restart before any model input. No adoption by name.
        let named = first.server.request(
            "thread/name/set",
            json!({"threadId":id,"name":"AetherFlow disposable metadata QA"}),
            RPC_TIMEOUT, &cancel,
        );
        let live_read = first.server.request(
            "thread/read", json!({"threadId":id,"includeTurns":false}), RPC_TIMEOUT, &cancel,
        );
        eprintln!("windows durable explicit name: set={} live_read={}",
            named.is_ok(), live_read.is_ok());
        first.server.finish_stdio(&cancel).unwrap();
        drop(first);

        let mut cold = native.connect(&pin, &work, &profile, &cancel, false).unwrap();
        for (state_only, account_only, scoped_cwd) in [
            (true, true, true),
            (false, true, true),
            (true, false, true),
            (false, false, true),
            (false, false, false),
        ] {
            // Diagnostics only: this disposable profile has no account. Never
            // relax the production account or exact work-folder checks.
            let mut query = json!({
                "includedThreadIds":[id], "limit":1, "archived":false,
                "currentAccountOnly":account_only, "useStateDbOnly":state_only
            });
            if scoped_cwd {
                query["cwd"] = json!(work);
            }
            let listed = cold.server.request("thread/list", query, RPC_TIMEOUT, &cancel);
            let rows = listed.as_ref().ok().and_then(|v| v["data"].as_array());
            let exact = rows.is_some_and(|entries| {
                entries.len() == 1 && entries[0]["id"] == wire["id"]
                    && entries[0]["cwd"].as_str().is_some_and(|p| exact_cli_directory(p, &work))
            });
            eprintln!(
                "windows durable list: state_only={state_only} account_only={account_only} scoped_cwd={scoped_cwd} rows={:?} exact={exact}",
                rows.map(Vec::len)
            );
        }
        let received = cold.server.request(
            "thread/read", json!({"threadId":id,"includeTurns":false}), RPC_TIMEOUT, &cancel,
        ).unwrap();
        let resumed = cold.server.request(
            "thread/resume",
            json!({"threadId":id,"cwd":work,"excludeTurns":true,
                   "sandbox":"read-only","approvalPolicy":"never"}),
            RPC_TIMEOUT, &cancel,
        ).unwrap();
        // Fresh thread/start metadata is provisional: the app server can stamp it before
        // creating the persistent rollout. Compare createdAt exactly across the two durable
        // RPCs after restart, but require all identity fields to match thread/start.
        let timestamp = |result: &serde_json::Value| result["thread"]["createdAt"].as_i64();
        let start_time = wire["createdAt"].as_i64();
        let delta = |left: Option<i64>, right: Option<i64>| left?.checked_sub(right?);
        eprintln!(
            "windows durable timestamp: read_minus_start={:?} resume_minus_start={:?} resume_minus_read={:?} live_read_minus_start={:?}",
            delta(timestamp(&received), start_time),
            delta(timestamp(&resumed), start_time),
            delta(timestamp(&resumed), timestamp(&received)),
            delta(live_read.as_ref().ok().and_then(timestamp), start_time),
        );
        for (method, found) in [("thread/read", &received["thread"]), ("thread/resume", &resumed["thread"])] {
            for field in ["id", "sessionId", "source", "cliVersion", "modelProvider"] {
                assert_eq!(found[field], wire[field], "Cold {method} changed {field}");
            }
            assert!(found["cwd"].as_str().is_some_and(|p| exact_cli_directory(p, &work)));
            assert_eq!(found["ephemeral"], false);
            assert!(found["turns"].as_array().is_some_and(Vec::is_empty));
        }
        assert!(wire["sessionId"].as_str().is_some_and(opaque));
        assert!(wire["createdAt"].as_i64().is_some_and(|x| x > 0));
        assert_eq!(id.get_version_num(), 7);
        assert!(matches!(wire["source"].as_str(), Some("vscode" | "appServer")));
        assert!(named.is_ok() && live_read.is_ok());
        verify_read_only_scope(&resumed, &work).unwrap();
        initial.expect("Verified start using the certified Windows source");
        let (thread, _) = parse_thread(&received["thread"], &pin, &work, None).unwrap();
        assert_eq!(resumed["thread"]["createdAt"], received["thread"]["createdAt"],
            "Cold resume changed the durable creation timestamp");
        assert_eq!(
            parse_thread(&resumed["thread"], &pin, &work, Some(&thread)).unwrap().1,
            Idle::Verified
        );
        let mut wrong_source = resumed["thread"].clone();
        wrong_source["source"] = json!("cli");
        assert!(parse_thread(&wrong_source, &pin, &work, Some(&thread)).is_err());
        let mut wrong_thread = thread.clone();
        wrong_thread.created_at += 1;
        assert!(parse_thread(&resumed["thread"], &pin, &work, Some(&wrong_thread)).is_err());
        eprintln!("windows durable restart: exact_read=true exact_resume=true and both pass the production parser");
        cold.server.finish_stdio(&cancel).unwrap();
        assert!(native.send_first_note(
            &pin, &work, &profile, "This disposable profile is signed out.",
            &cancel, |_, _| panic!("A signed-out process must not reserve a send"),
        ).err().is_some_and(|error| error.contains("Sign in using your ordinary Codex CLI")));
        assert!(!profile.join("auth.json").exists());
    }
}
