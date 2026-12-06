//! Stdio App Server adapter. Test probes never start a model turn.
use serde_json::{Value as Json, json};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const RPC_TIMEOUT: Duration = Duration::from_secs(25);
const TURN_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_FRAME: u64 = 2 * 1024 * 1024;
const MAX_INPUT: usize = 8 * 1024;
pub const MAX_REPLY: usize = 128 * 1024;

#[derive(Clone, Debug)]
pub enum Backend {
    Local(PathBuf),
    Offline(PathBuf),
}

impl Backend {
    pub fn offline(&self) -> bool {
        matches!(self, Self::Offline(_))
    }
    fn command(&self, directory: &Path) -> Result<Command, String> {
        let mut c = match self {
            Self::Local(bin) => {
                let mut c = Command::new(bin);
                c.args([
                    "-c",
                    "mcp_servers={}",
                    "-c",
                    "analytics.enabled=false",
                    "app-server",
                    "--stdio",
                ]);
                c
            }
            Self::Offline(fixture) => {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("Cannot locate offline test server: {e}"))?;
                let mut c = Command::new(exe);
                c.arg("--offline-codex-server").arg(fixture).env_clear();
                c
            }
        };
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c.current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(c)
    }
}

pub enum SessionEvent {
    Delta(String),
    FinalText(String),
}

struct Server {
    process: Child,
    input: BufWriter<ChildStdin>,
    rx: mpsc::Receiver<Result<Json, String>>,
    serial: u32,
    buffered: VecDeque<Json>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn launch(
        backend: &Backend,
        directory: &Path,
        private_home: Option<&Path>,
        mcp_override: Option<&str>,
    ) -> Result<Self, String> {
        let mut command = backend.command(directory)?;
        if let Some(config) = mcp_override {
            command.arg("-c").arg(config);
        }
        if let Some(home) = private_home {
            // This process cannot pick up the user's CLI profile, API keys, or proxy settings.
            command
                .env_clear()
                .env("CODEX_HOME", home)
                .env("HOME", home)
                .env("USERPROFILE", home);
            for k in ["PATH", "SystemRoot", "WINDIR", "TEMP", "TMP"] {
                if let Some(value) = std::env::var_os(k) {
                    command.env(k, value);
                }
            }
        }
        let mut process = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound && !backend.offline() {
                "Codex CLI was not found. Install it or select its native binary with --codex-bin."
                    .into()
            } else {
                format!("Cannot start Codex App Server: {e}")
            }
        })?;
        let input = BufWriter::new(process.stdin.take().expect("piped stdin"));
        let mut stdout = BufReader::new(process.stdout.take().expect("piped stdout"));
        let (tx, rx) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut stdout)
                    .take(MAX_FRAME + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => break,
                    Ok(_) if line.len() as u64 > MAX_FRAME => {
                        let _ = tx.send(Err("App Server sent an oversized message.".into()));
                        break;
                    }
                    Ok(_) => {
                        let result = serde_json::from_slice(&line)
                            .map_err(|_| "App Server sent invalid JSON.".into());
                        let errored = result.is_err();
                        if tx.send(result).is_err() || errored {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("Could not read App Server output: {e}")));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            process,
            input,
            rx,
            serial: 0,
            buffered: VecDeque::new(),
        })
    }

    fn send(&mut self, value: Json) -> Result<(), String> {
        serde_json::to_writer(&mut self.input, &value)
            .map_err(|e| format!("Cannot send App Server message: {e}"))?;
        self.input
            .write_all(b"\n")
            .and_then(|_| self.input.flush())
            .map_err(|e| format!("Cannot send App Server message: {e}"))
    }

    fn receive(&mut self, end: Instant, cancel: &AtomicBool) -> Result<Json, String> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err("Cancelled. Current model unchanged.".into());
            }
            let Some(left) = end.checked_duration_since(Instant::now()) else {
                return Err("Codex App Server timed out.".into());
            };
            match self.rx.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(x) => return x,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Codex App Server closed its connection.".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn refuse_server_request(&mut self, message: &Json) -> Result<bool, String> {
        let (Some(method), Some(id)) = (
            message.get("method").and_then(Json::as_str),
            message.get("id"),
        ) else {
            return Ok(false);
        };
        let decision = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({"decision":"decline"})
            }
            "item/permissions/requestApproval" => json!({"permissions":{},"scope":"turn"}),
            _ => {
                self.send(json!({"id":id,"error":{"code":-32601,"message":"Interactive tools and approvals are not enabled in AetherFlow."}}))?;
                return Ok(true);
            }
        };
        self.send(json!({"id":id,"result":decision}))?;
        Ok(true)
    }

    fn request(
        &mut self,
        method: &str,
        params: Json,
        wait: Duration,
        cancel: &AtomicBool,
    ) -> Result<Json, String> {
        self.serial += 1;
        let id = self.serial;
        self.send(json!({"id":id,"method":method,"params":params}))?;
        let until = Instant::now() + wait;
        loop {
            let frame = self.receive(until, cancel)?;
            if self.refuse_server_request(&frame)? {
                continue;
            }
            if frame["id"] == id {
                if let Some(e) = frame.get("error") {
                    return Err(format!(
                        "App Server rejected {method}: {}",
                        clean_text(e["message"].as_str().unwrap_or("unknown error"), 450)
                    ));
                }
                return frame
                    .get("result")
                    .cloned()
                    .ok_or_else(|| format!("App Server omitted result for {method}."));
            }
            if frame.get("method").is_some() {
                // Keep notifications that raced ahead of the request response.
                if self.buffered.len() >= 256 {
                    return Err("Too many unsolicited App Server events.".into());
                }
                self.buffered.push_back(frame);
            }
        }
    }

    fn start(&mut self, cancel: &AtomicBool) -> Result<Json, String> {
        let info=self.request("initialize",json!({
            "clientInfo":{"name":"aetherflow","title":"AetherFlow","version":env!("CARGO_PKG_VERSION")}
        }),RPC_TIMEOUT,cancel)?;
        self.send(json!({"method":"initialized"}))?;
        Ok(info)
    }

    fn signed_in(&mut self, cancel: &AtomicBool) -> Result<bool, String> {
        let status = self.request(
            "account/read",
            json!({"refreshToken":false}),
            RPC_TIMEOUT,
            cancel,
        )?;
        Ok(status.get("account").is_some_and(|v| !v.is_null()))
    }
}

pub fn clean_text(s: &str, limit: usize) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if out.len() + ch.len_utf8() > limit {
            break;
        }
        if !ch.is_control() || matches!(ch, '\n' | '\t') {
            out.push(ch);
        }
    }
    out
}

/// Real App Server handshake and local account state only, in a clean HOME.
pub fn probe(backend: &Backend) -> Result<String, String> {
    let d = tempfile::Builder::new()
        .prefix("aetherflow-probe-")
        .tempdir()
        .map_err(|e| format!("Cannot create isolated probe: {e}"))?;
    let cancel = AtomicBool::new(false);
    let mut server = Server::launch(backend, d.path(), Some(d.path()), None)?;
    let initialized = server.start(&cancel)?;
    let signed_in = server.signed_in(&cancel)?;
    if backend.offline() {
        return Ok("Offline test server connected. No model request sent.".into());
    }
    if signed_in {
        return Err("The supposedly isolated test loaded credentials; no turn was started.".into());
    }
    let id = clean_text(
        initialized["userAgent"]
            .as_str()
            .unwrap_or("Codex App Server"),
        100,
    );
    Ok(format!(
        "Connected: {id}. Isolated profile is signed out. No model request sent."
    ))
}

pub struct Job {
    directory: tempfile::TempDir,
}

impl Job {
    pub fn safe_candidate(&self) -> Result<PathBuf, String> {
        let base = self.directory.path();
        let path = base.join("candidate.glb");
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "Turn finished without candidate.glb. Current model unchanged.".into()
            } else {
                format!("Could not inspect the candidate file: {e}")
            }
        })?;
        let safe = path
            .canonicalize()
            .map_err(|e| format!("Could not locate candidate: {e}"))?;
        if !meta.file_type().is_file()
            || meta.file_type().is_symlink()
            || safe.parent() != Some(base)
        {
            return Err("Candidate is not a regular file in the job directory.".into());
        }
        Ok(safe)
    }
}

pub fn submit(
    backend: &Backend,
    root: &Path,
    current: &[u8],
    revision: &crate::workspace::Revision,
    prompt: &str,
    cancel: Arc<AtomicBool>,
    mut event: impl FnMut(SessionEvent),
) -> Result<Job, String> {
    if prompt.trim().is_empty() || prompt.len() > MAX_INPUT {
        return Err("Enter a note of 1–8,192 bytes.".into());
    }
    let jobs = root.join("codex-jobs");
    fs::create_dir_all(&jobs).map_err(|e| format!("Cannot create review job: {e}"))?;
    let jobs = jobs
        .canonicalize()
        .map_err(|e| format!("Cannot locate job storage: {e}"))?;
    let directory = tempfile::Builder::new()
        .prefix("review-")
        .tempdir_in(&jobs)
        .map_err(|e| format!("Cannot open review job: {e}"))?;
    let mut copy = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(directory.path().join("input.glb"))
        .map_err(|e| format!("Cannot prepare a model copy: {e}"))?;
    copy.write_all(current)
        .map_err(|e| format!("Cannot prepare a model copy: {e}"))?;
    drop(copy);
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled. Current model unchanged.".into());
    }
    let config = if backend.offline() {
        None
    } else {
        let fields = crate::review_mcp::command_config(
            directory.path(),
            Some((revision.id(), &revision.name)),
        )?;
        Some(format!(
            "mcp_servers={{aetherflow_review={{{}}}}}",
            fields.lines().collect::<Vec<_>>().join(", ")
        ))
    };
    let mut server = Server::launch(backend, directory.path(), None, config.as_deref())?;
    server.start(&cancel)?;
    if !backend.offline() && !server.signed_in(&cancel)? {
        return Err("Codex CLI is not signed in. No model request was sent.".into());
    }

    let cwd = directory
        .path()
        .to_str()
        .ok_or("Codex requires a Unicode job path.")?;
    #[cfg(windows)]
    let cwd = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
    let thread = server.request(
        "thread/start",
        json!({
            "cwd":cwd,"approvalPolicy":"never","sandbox":"workspace-write","ephemeral":true
        }),
        RPC_TIMEOUT,
        &cancel,
    )?;
    let thread_id = thread["thread"]["id"]
        .as_str()
        .ok_or("App Server did not return a thread ID.")?;
    let text = format!(
        "AetherFlow model review. Work only in this job directory. input.glb is a disposable copy of the user's accepted model; leave it unchanged. Save the edited, self-contained result to candidate.glb in this directory. Do not use any other output location. If available, use the aetherflow_review MCP tools to inspect the revision, get the job paths, and validate the output before finishing. If you cannot complete the edit, say why and do not write candidate.glb.\n\nUser request:\n{}",
        prompt.trim()
    );
    let response=server.request("turn/start",json!({
        "threadId":thread_id,"cwd":cwd,"approvalPolicy":"never",
        "sandboxPolicy":{"type":"workspaceWrite","writableRoots":[cwd],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true},
        "input":[{"type":"text","text":text,"text_elements":[]}]
    }),RPC_TIMEOUT,&cancel)?;
    let turn_id = response["turn"]["id"]
        .as_str()
        .ok_or("App Server did not return a turn ID.")?;
    let deadline = Instant::now() + TURN_TIMEOUT;
    let mut streamed = 0;
    let mut item_id = String::new();
    loop {
        let record = match server
            .buffered
            .pop_front()
            .map(Ok)
            .unwrap_or_else(|| server.receive(deadline, &cancel))
        {
            Ok(record) => record,
            Err(e) => {
                // Interrupt a known turn; immediately close our child if interruption is unsupported.
                let short = AtomicBool::new(false);
                let _ = server.request(
                    "turn/interrupt",
                    json!({"threadId":thread_id,"turnId":turn_id}),
                    Duration::from_secs(2),
                    &short,
                );
                return Err(e);
            }
        };
        if cancel.load(Ordering::Acquire) {
            let short = AtomicBool::new(false);
            let _ = server.request(
                "turn/interrupt",
                json!({"threadId":thread_id,"turnId":turn_id}),
                Duration::from_secs(2),
                &short,
            );
            return Err("Cancelled. Current model unchanged.".into());
        }
        if server.refuse_server_request(&record)? {
            continue;
        }
        let p = &record["params"];
        if p["threadId"] != thread_id {
            continue;
        }
        match record["method"].as_str().unwrap_or_default() {
            "item/agentMessage/delta" if p["turnId"] == turn_id => {
                if let Some(next) = p["itemId"].as_str()
                    && item_id != next
                {
                    if !item_id.is_empty() && streamed + 2 < MAX_REPLY {
                        streamed += 2;
                        event(SessionEvent::Delta("\n\n".into()));
                    }
                    item_id = clean_text(next, 200);
                }
                let s = clean_text(
                    p["delta"].as_str().unwrap_or(""),
                    MAX_REPLY.saturating_sub(streamed),
                );
                if !s.is_empty() {
                    streamed += s.len();
                    event(SessionEvent::Delta(s));
                }
            }
            "item/completed"
                if p["turnId"] == turn_id
                    && p["item"]["type"] == "agentMessage"
                    && streamed == 0 =>
            {
                let text = clean_text(p["item"]["text"].as_str().unwrap_or(""), MAX_REPLY);
                if !text.is_empty() {
                    streamed = text.len();
                    event(SessionEvent::FinalText(text));
                }
            }
            "turn/completed" if p["turn"]["id"] == turn_id => {
                let status = p["turn"]["status"].as_str().unwrap_or("unknown");
                if status == "completed" {
                    drop(server);
                    return Ok(Job { directory });
                }
                let details = clean_text(p["turn"]["error"]["message"].as_str().unwrap_or(""), 450);
                return Err(format!("Codex turn {status}. {details}").trim().to_owned());
            }
            _ => {}
        }
    }
}

/// A protocol double. It only copies the supplied test fixture; it has no model or network code.
pub fn offline_server(fixture: &Path) -> Result<(), String> {
    let fixture = fixture
        .canonicalize()
        .map_err(|e| format!("Offline fixture unavailable: {e}"))?;
    let (reader, mut writer) = (
        std::io::stdin().lock(),
        BufWriter::new(std::io::stdout().lock()),
    );
    let mut write = |v: Json| -> Result<(), String> {
        serde_json::to_writer(&mut writer, &v).map_err(|e| e.to_string())?;
        writer
            .write_all(b"\n")
            .and_then(|_| writer.flush())
            .map_err(|e| e.to_string())
    };
    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        let request: Json = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let id = &request["id"];
        match request["method"].as_str().unwrap_or_default() {
            "initialize" => {
                write(json!({"id":id,"result":{"userAgent":"AetherFlow offline protocol test"}}))?
            }
            "initialized" => {}
            "account/read" => {
                write(json!({"id":id,"result":{"account":null,"requiresOpenaiAuth":true}}))?
            }
            "thread/start" => write(json!({"id":id,"result":{"thread":{"id":"offline-thread"}}}))?,
            "turn/start" => {
                let text = request["params"]["input"][0]["text"].as_str().unwrap_or("");
                write(
                    json!({"id":id,"result":{"turn":{"id":"offline-turn","status":"inProgress"}}}),
                )?;
                if text.ends_with("mock:wait") {
                    continue;
                }
                let fail = text.ends_with("mock:fail");
                let no_file = text.ends_with("mock:no-file");
                let delta = |s: &str| json!({"method":"item/agentMessage/delta","params":{"threadId":"offline-thread","turnId":"offline-turn","itemId":"offline-reply","delta":s}});
                write(delta("Offline test. No model request was sent.\n\n"))?;
                std::thread::sleep(Duration::from_millis(260));
                if !fail && !no_file {
                    if !Path::new("input.glb").is_file() {
                        return Err("Offline input model copy was not created.".into());
                    }
                    let mut input = File::open(&fixture).map_err(|e| e.to_string())?;
                    let mut out = fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open("candidate.glb")
                        .map_err(|e| e.to_string())?;
                    std::io::copy(&mut input, &mut out).map_err(|e| e.to_string())?;
                    out.sync_all().map_err(|e| e.to_string())?;
                    write(delta("Returned the prepared GLB fixture for review."))?;
                }
                let status = if fail { "failed" } else { "completed" };
                let error = if fail {
                    json!({"message":"Simulated failure."})
                } else {
                    Json::Null
                };
                write(
                    json!({"method":"turn/completed","params":{"threadId":"offline-thread","turn":{"id":"offline-turn","status":status,"error":error}}}),
                )?;
            }
            "turn/interrupt" => write(json!({"id":id,"result":{}}))?,
            _ => write(
                json!({"id":id,"error":{"code":-32601,"message":"Not implemented by offline test server."}}),
            )?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sanitizes_stream_without_splitting_utf8() {
        assert_eq!(clean_text("ab\u{001b}🙂xy", 6), "ab🙂");
    }
    #[test]
    fn candidate_must_be_named_inside_job() {
        let dir = tempfile::tempdir().unwrap();
        let j = Job { directory: dir };
        assert!(j.safe_candidate().is_err());
        let candidate = j.directory.path().join("candidate.glb");
        fs::create_dir(&candidate).unwrap();
        assert!(j.safe_candidate().is_err());
        fs::remove_dir(&candidate).unwrap();
        fs::write(&candidate, b"preview").unwrap();
        assert_eq!(
            j.safe_candidate().unwrap(),
            candidate.canonicalize().unwrap()
        );
    }
    #[cfg(unix)]
    #[test]
    fn refuses_symlink_candidate() {
        let j = Job {
            directory: tempfile::tempdir().unwrap(),
        };
        let target = j.directory.path().join("same.glb");
        fs::write(&target, b"abc").unwrap();
        std::os::unix::fs::symlink(target, j.directory.path().join("candidate.glb")).unwrap();
        assert!(j.safe_candidate().is_err());
    }
}
