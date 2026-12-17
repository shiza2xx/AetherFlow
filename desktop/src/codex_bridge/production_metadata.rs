//! Purpose-limited Character session metadata. No turn, login, workspace
//! import, transcript hydration, or arbitrary RPC method is exposed here.
use super::*;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const STOCK_VERSION: &str = "0.172.0-alpha.2";
const STOCK_BINARY: &str = "b8c20a7af7f4608bd02dea61981fa42de10e49101ae19bfa9bff1ed6bc400ec0";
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

fn executable_identity(path: &Path, metadata: &fs::Metadata) -> Result<String, String> {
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
    #[cfg(not(unix))]
    {
        let _ = (path, metadata);
        Err("Stable Codex executable identity is not supported on this platform yet.".into())
    }
}

impl Thread {
    pub(crate) fn valid(&self) -> bool {
        self.id.get_version_num() == 7
            && self.created_at > 0
            && crate::characters::valid_digest(&self.tree_sha256)
    }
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

    /// Only a test-specific process has proved no-turn empty allocation
    /// across cold restart. Signed-out stock schema/transport doesn't prove it.
    pub(crate) fn can_create(&self) -> bool {
        #[cfg(test)]
        if self.fixture {
            return true;
        }
        false
    }

    pub(crate) fn can_check(&self) -> bool {
        // Stock's isolated transport proved only signed-out metadata. An
        // account userId and indexed account filter do not prove a workspace.
        self.can_create()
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
        let (_, sha) = projects::stream(file, std::io::sink(), before.len())
            .map_err(|_| "The Codex executable changed during verification.")?;
        let after = open()?
            .metadata()
            .map_err(|_| "Cannot verify the Codex executable.")?;
        if !crate::viewer_inspect::same_object(&before, &after) {
            return Err("The Codex executable changed during verification.".into());
        }
        if !self.can_create() && sha != STOCK_BINARY {
            return Err(
                "This selected Codex build has no verified production session protocol.".into(),
            );
        }
        Ok(Pin {
            executable_sha256: sha,
            executable_identity: executable_identity(executable, &after)?,
            version: STOCK_VERSION.into(),
            schema: if self.can_create() {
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
        let meta = projects::open_regular_member(parent, Path::new(name))
            .and_then(|f| f.metadata().map_err(|e| e.to_string()))
            .map_err(|_| "The selected Codex executable changed.")?;
        if executable_identity(path, &meta)? != pin.executable_identity {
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
    ) -> Result<Session, String> {
        if &self.pin()? != pin || cancel.load(Ordering::Acquire) {
            return Err(
                "The selected Codex executable changed or the metadata check was cancelled.".into(),
            );
        }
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
            .env("HOME", profile)
            .env("USERPROFILE", profile)
            .env("CODEX_HOME", profile)
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env("NO_PROXY", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        // No env credential, arbitrary caller arguments, or legacy profile import.
        let mut server = Server::pipe(command, self.can_create())
            .map_err(|_| "Cannot open this exact Codex metadata transport.")?;
        let info = server
            .start(cancel)
            .map_err(|_| "Codex did not complete the metadata handshake.")?;
        let version = info["userAgent"]
            .as_str()
            .filter(|ua| ua.len() <= 512)
            .and_then(|ua| ua.split_whitespace().next())
            .and_then(|ua| ua.split_once('/'));
        if version.is_none_or(|(_, v)| v != pin.version.as_str())
            || info["codexHome"]
                .as_str()
                .is_none_or(|path| std::ffi::OsStr::new(path) != profile.as_os_str())
        {
            return Err("Codex did not attest the pinned version and private profile.".into());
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
        if !self.can_create() {
            return Err(
                "This Codex profile has not proved an empty production session survives restart."
                    .into(),
            );
        }
        let mut child = self.connect(pin, work, profile, cancel)?;
        let account = child.account(cancel)?;
        let info = child.server.request(
            "thread/start",
            json!({"cwd":work,"ephemeral":false,"sandbox":"read-only","approvalPolicy":"never"}),
            RPC_TIMEOUT,
            cancel,
        ).map_err(|_| "Codex did not create an empty production thread.")?;
        let (thread, _) = parse_thread(&info["thread"], pin, work, None)?;
        if info["cwd"]
            .as_str()
            .is_none_or(|cwd| std::ffi::OsStr::new(cwd) != work.as_os_str())
        {
            return Err("Codex returned a different production directory.".into());
        }
        drop(child);
        // A distinct process must prove exact durable metadata before the
        // application saves an app-owned header. We never send a first turn.
        let idle = self.check(pin, work, profile, &account, &thread, cancel)
            .map_err(|_| "The empty Codex session did not survive reopening with the same owner. Nothing was bound.")?;
        Ok((account, thread, idle))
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
        if !self.can_check() {
            return Err(
                "This Codex build cannot yet attest the bound production profile and workspace."
                    .into(),
            );
        }
        let mut child = self.connect(pin, work, profile, cancel)?;
        child.verify_exact_idle(pin,work,account,thread,cancel)
    }

    /// Offline-only contract for the next production-chat gate. Uses the
    /// same pinned process for exact read, resume, and one explicit read-only
    /// note. The normal adapter is still incapable of launching this path.
    #[cfg(test)]
    pub(crate) fn send_fixture_note(
        &self, pin:&Pin,work:&Path,profile:&Path,account:&str,thread:&Thread,
        text:&str,cancel:&AtomicBool,before_dispatch:impl FnOnce()->Result<(),String>,
    )->Result<String,String> {
        if !self.fixture {return Err("Real production chat is not yet verified.".into());}
        checked_prompt(text)?;
        verify_cancel(cancel)?;
        let mut child=self.connect(pin,work,profile,cancel)?;
        if child.verify_exact_idle(pin,work,account,thread,cancel)?!=Idle::Verified {
            return Err("The exact production thread is not verified idle.".into());
        }
        let resumed=child.server.request("thread/resume",json!({
            "threadId":thread.id,"cwd":work,"excludeTurns":true,
            "sandbox":"read-only","approvalPolicy":"never",
        }),RPC_TIMEOUT,cancel)?;
        if parse_thread(&resumed["thread"],pin,work,Some(thread))?.1!=Idle::Verified
            || child.account(cancel)?!=account {
            return Err("Production thread ownership or idle state changed during resume.".into());
        }
        before_dispatch()?;
        let mut reply=String::new();
        receive_typed_turn(&mut child.server,&thread.id.to_string(),json!({
            "threadId":thread.id,"cwd":work,"approvalPolicy":"never",
            "sandboxPolicy":{"type":"readOnly","networkAccess":false},
            "input":[{"type":"text","text":text.trim(),"text_elements":[]}]
        }),cancel,&mut |e| match e {
            SessionEvent::Delta(t)=>reply.push_str(&t),
            SessionEvent::FinalText(t)=>reply=t,
        })?;
        verify_cancel(cancel)?;
        if child.account(cancel)?!=account {
            return Err("The selected production account changed while handling the note.".into());
        }
        Ok(reply)
    }
}

struct Session {
    server: Server,
}

impl Session {
    fn verify_exact_idle(
        &mut self,pin:&Pin,work:&Path,account:&str,thread:&Thread,cancel:&AtomicBool,
    )->Result<Idle,String> {
        if self.account(cancel)? != account {
            return Err("The saved production session belongs to another Codex account.".into());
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
        let (_, indexed) = parse_thread(&rows[0], pin, work, Some(thread))?;
        let found = self
            .server
            .request(
                "thread/read",
                json!({"threadId":thread.id,"includeTurns":false}),
                RPC_TIMEOUT,
                cancel,
            )
            .map_err(|_| "Codex could not read the exact saved production session.")?;
        let (_, live) = parse_thread(&found["thread"], pin, work, Some(thread))?;
        if self.account(cancel)? != account {
            return Err("The selected Codex account changed during the metadata check.".into());
        }
        Ok(if indexed == Idle::Verified && live == Idle::Verified {
            Idle::Verified
        } else {
            Idle::Unconfirmed
        })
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
            .map_err(|_| "The private Codex profile could not attest its account.")?;
        if value["account"]["type"] != "chatgpt" {
            return Err(
                "The private Codex profile does not attest a signed-in ChatGPT account.".into(),
            );
        }
        let user = value["userId"]
            .as_str()
            .filter(|v| opaque(v))
            .ok_or("This Codex profile does not expose a stable account identity.")?;
        Ok(digest(b"AetherFlow production account v1\0", user))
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
            .is_none_or(|cwd| std::ffi::OsStr::new(cwd) != work.as_os_str())
        || value["ephemeral"] != false
        || value["source"] != "appServer"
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
