//! Stdio App Server adapter. Test probes never start a model turn.
use crate::{chat_history::Scope, projects, workspace::Revision};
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
                let exe = offline_executable()?;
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

fn offline_executable() -> Result<PathBuf, String> {
    #[cfg(test)]
    if let Some(path) = std::env::var_os("AETHERFLOW_QA_CODEX_APP") {
        return Ok(path.into());
    }
    std::env::current_exe().map_err(|e| format!("Cannot locate offline test server: {e}"))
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

/// A live, app-owned offline protocol session. No thread ID is taken from
/// user input, imported history, another profile, or the user's Codex files.
pub(crate) struct ReviewSession {
    server: Server,
    job: Job,
    binding: Scope,
    root: PathBuf,
    revision: Revision,
    fixture: PathBuf,
    thread_id: String,
    directory_stamp: fs::Metadata,
}

pub(crate) enum SubmitResult {
    Candidate(Job),
    ContinuedAvailable(ReviewSession),
}

impl ReviewSession {
    pub(crate) fn matches(&self, backend: &Backend, scope: &Scope, revision: &Revision) -> bool {
        matches!(backend, Backend::Offline(path) if path == &self.fixture)
            && self.binding.same_review(scope)
            && self.revision == *revision
    }

    fn verify_job(&self) -> Result<(), String> {
        let cwd = self.job.directory.path();
        let jobs = self.root.join("codex-jobs");
        if projects::directory(cwd)? != cwd
            || projects::directory(&jobs)? != jobs
            || cwd.parent() != Some(&jobs)
            || !crate::viewer_inspect::same_object(
                &self.directory_stamp,
                &fs::metadata(cwd).map_err(|e| e.to_string())?,
            )
            || projects::checked(cwd, Path::new("candidate.glb"))?.is_some()
        {
            return Err("The bound test job directory or output changed.".into());
        }
        let f = projects::open_regular_member(cwd, Path::new("input.glb"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        if len == 0
            || len > crate::glb::MAX_FILE
            || projects::stream(f, std::io::sink(), len)?.1 != self.revision.id()
        {
            return Err("The bound test model copy changed; no test turn was sent.".into());
        }
        Ok(())
    }
}

fn verify_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled. Current model unchanged.".into());
    }
    Ok(())
}

fn checked_prompt(prompt: &str) -> Result<(), String> {
    if prompt.trim().is_empty() || prompt.len() > MAX_INPUT {
        return Err("Enter a note of 1–8,192 bytes.".into());
    }
    Ok(())
}

fn job_cwd(directory: &Path) -> Result<&str, String> {
    let cwd = directory
        .to_str()
        .ok_or("Codex requires a Unicode job path.")?;
    #[cfg(windows)]
    let cwd = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
    Ok(cwd)
}

pub(crate) fn submit(
    backend: &Backend,
    scope: &Scope,
    root: &Path,
    current: &[u8],
    revision: &Revision,
    prompt: &str,
    resume: Option<ReviewSession>,
    cancel: Arc<AtomicBool>,
    mut event: impl FnMut(SessionEvent),
) -> Result<SubmitResult, String> {
    checked_prompt(prompt)?;
    verify_cancel(&cancel)?;
    scope.verify_current(root, revision)?;
    if !revision.verify_data(current) {
        return Err("Selected Current preview does not match the saved revision.".into());
    }
    if let Some(mut session) = resume {
        if !session.matches(backend, scope, revision) || session.root != root {
            return Err(
                "The offline thread is bound to another review. No new thread was started.".into(),
            );
        }
        session.verify_job()?;
        let cwd = job_cwd(session.job.directory.path())?;
        let info = session.server.request(
            "thread/resume",
            json!({"threadId": session.thread_id, "cwd":cwd,"excludeTurns":true}),
            RPC_TIMEOUT,
            &cancel,
        )?;
        if info["thread"]["id"] != session.thread_id || info["thread"]["cwd"] != cwd {
            return Err(
                "The test server returned a different thread or job folder. No follow-up was sent."
                    .into(),
            );
        }
        scope.verify_current(root, revision)?;
        session.verify_job()?;
        verify_cancel(&cancel)?;
        // This is a new, explicit note in the same server thread. The app
        // does not replay saved messages or automatically start a new thread.
        run_turn(
            &mut session.server,
            cwd,
            &session.thread_id,
            prompt,
            &cancel,
            &mut event,
        )?;
        scope.verify_current(root, revision)?;
        verify_cancel(&cancel)?;
        return finish_offline(session);
    }
    let jobs = root.join("codex-jobs");
    if !projects::checked(root, Path::new("codex-jobs"))?.is_some_and(|m| m.is_dir()) {
        match fs::create_dir(&jobs) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(format!("Cannot create review job: {e}")),
        }
    }
    if projects::directory(&jobs)? != jobs {
        return Err("Review job folder is not in the exact workspace.".into());
    }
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

    let cwd = job_cwd(directory.path())?;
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
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 128
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        .ok_or("App Server did not return a valid thread ID.")?
        .to_owned();
    if backend.offline() && thread["thread"]["cwd"] != cwd {
        return Err("Offline thread opened a different job folder.".into());
    }
    scope.verify_current(root, revision)?;
    verify_cancel(&cancel)?;
    run_turn(&mut server, cwd, &thread_id, prompt, &cancel, &mut event)?;
    verify_cancel(&cancel)?;
    scope.verify_current(root, revision)?;
    let directory_stamp = fs::metadata(directory.path()).map_err(|e| e.to_string())?;
    let job = Job { directory };
    match backend {
        Backend::Offline(fixture) => finish_offline(ReviewSession {
            server,
            job,
            binding: scope.clone(),
            root: root.into(),
            revision: revision.clone(),
            fixture: fixture.clone(),
            thread_id,
            directory_stamp,
        }),
        Backend::Local(_) => Ok(SubmitResult::Candidate(job)),
    }
}

fn finish_offline(session: ReviewSession) -> Result<SubmitResult, String> {
    if projects::checked(session.job.directory.path(), Path::new("candidate.glb"))?.is_some() {
        return Ok(SubmitResult::Candidate(session.job));
    }
    session.verify_job()?;
    Ok(SubmitResult::ContinuedAvailable(session))
}

fn run_turn(
    server: &mut Server,
    cwd: &str,
    thread_id: &str,
    prompt: &str,
    cancel: &AtomicBool,
    event: &mut impl FnMut(SessionEvent),
) -> Result<(), String> {
    verify_cancel(cancel)?;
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
                    return Ok(());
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
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cwd = job_cwd(&cwd)?;
    use sha2::{Digest, Sha256};
    let thread_id = format!("offline-{:x}", Sha256::digest(cwd.as_bytes()));
    let mut started = false;
    let mut resumed = false;
    let mut turn = 0u8;
    let mut resume_fault = "";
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
            "thread/start" if !started && request["params"]["cwd"] == cwd => {
                started = true;
                write(json!({"id":id,"result":{"thread":{"id":thread_id,"cwd":cwd}}}))?;
            }
            "thread/resume"
                if started
                    && turn > 0
                    && !resumed
                    && request["params"]["threadId"] == thread_id
                    && request["params"]["cwd"] == cwd
                    && request["params"]["excludeTurns"] == true =>
            {
                if resume_fault == "closed" {
                    write(
                        json!({"id":id,"error":{"code":-32000,"message":"Saved test thread is gone."}}),
                    )?;
                    continue;
                }
                resumed = true;
                let id_value = if resume_fault == "id" {
                    "different-thread"
                } else {
                    thread_id.as_str()
                };
                let cwd_value = if resume_fault == "cwd" {
                    "other-workspace"
                } else {
                    cwd
                };
                write(json!({"id":id,"result":{"thread":{"id":id_value,"cwd":cwd_value}}}))?;
            }
            "turn/start"
                if started
                    && (turn == 0 || resumed)
                    && request["params"]["threadId"] == thread_id
                    && request["params"]["cwd"] == cwd
                    && request["params"]["approvalPolicy"] == "never"
                    && request["params"]["sandboxPolicy"]["networkAccess"] == false
                    && request["params"]["sandboxPolicy"]["writableRoots"] == json!([cwd]) =>
            {
                let text = request["params"]["input"][0]["text"].as_str().unwrap_or("");
                if turn == 0 {
                    resume_fault = if text.ends_with("mock:wrong-thread mock:no-file") {
                        "id"
                    } else if text.ends_with("mock:wrong-cwd mock:no-file") {
                        "cwd"
                    } else if text.ends_with("mock:closed-thread mock:no-file") {
                        "closed"
                    } else {
                        ""
                    };
                }
                turn = turn.checked_add(1).ok_or("Offline turn limit.")?;
                let turn_id = format!("offline-turn-{turn}");
                write(json!({"id":id,"result":{"turn":{"id":turn_id,"status":"inProgress"}}}))?;
                if text.ends_with("mock:wait") {
                    continue;
                }
                let fail = text.ends_with("mock:fail");
                let no_file = text.ends_with("mock:no-file");
                let delta = |s: &str| json!({"method":"item/agentMessage/delta","params":{"threadId":thread_id,"turnId":turn_id,"itemId":"offline-reply","delta":s}});
                write(delta("Offline test. No model request was sent.\n\n"))?;
                if resumed {
                    write(delta("Continued the same offline thread.\n\n"))?;
                }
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
                    json!({"method":"turn/completed","params":{"threadId":thread_id,"turn":{"id":turn_id,"status":status,"error":error}}}),
                )?;
                resumed = false;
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
    #[test]
    #[ignore = "requires a built desktop binary and a local offline GLB fixture"]
    fn real_offline_codex_continuation_requires_exact_owned_scope_thread_job_and_revision() {
        use crate::workspace::{Review, Slot};
        let fake = PathBuf::from(std::env::var_os("AETHERFLOW_QA_CODEX_FIXTURE").unwrap());
        let backend = Backend::Offline(fake.clone());
        let temp = tempfile::tempdir().unwrap();
        let project_a = temp.path().join("project-a");
        let project_b = temp.path().join("project-b");
        let cards = [
            project_a.join("assets/asset-one"),
            project_a.join("assets/asset-two"),
            project_b.join("assets/asset-one"),
        ];
        let current_bytes = b"immutable fake Current";
        let ready = cards
            .iter()
            .map(|card| {
                fs::create_dir_all(card).unwrap();
                let (r, slot) = Review::default()
                    .stage(card, "source.glb", current_bytes)
                    .unwrap();
                assert!(slot == Slot::Current);
                r
            })
            .collect::<Vec<_>>();
        let current = ready[0].current.as_ref().unwrap();
        let scope = Scope::new(&project_a, &cards[0]).unwrap();
        let sibling = Scope::new(&project_a, &cards[1]).unwrap();
        let foreign = Scope::new(&project_b, &cards[2]).unwrap();
        let session = |note| {
            let r = submit(
                &backend,
                &scope,
                &cards[0],
                current_bytes,
                current,
                note,
                None,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap();
            let SubmitResult::ContinuedAvailable(s) = r else {
                panic!("Expected a reply-only test");
            };
            s
        };
        let one = session("first request mock:no-file");
        let id = one.thread_id.clone();
        let pid = one.server.process.id();
        let dir = one.job.directory.path().to_path_buf();
        let mut reply = String::new();
        let two = submit(
            &backend,
            &scope,
            &cards[0],
            current_bytes,
            current,
            "explicit second request mock:no-file",
            Some(one),
            Arc::new(AtomicBool::new(false)),
            |e| match e {
                SessionEvent::Delta(t) | SessionEvent::FinalText(t) => reply.push_str(&t),
            },
        )
        .unwrap();
        let SubmitResult::ContinuedAvailable(two) = two else {
            panic!("Expected text only");
        };
        assert_eq!(
            (
                two.thread_id.as_str(),
                two.server.process.id(),
                two.job.directory.path()
            ),
            (id.as_str(), pid, dir.as_path())
        );
        assert!(reply.contains("Continued the same offline thread"));
        let done = submit(
            &backend,
            &scope,
            &cards[0],
            current_bytes,
            current,
            "explicit fixture return",
            Some(two),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let SubmitResult::Candidate(job) = done else {
            panic!("Expected Candidate fixture");
        };
        assert_eq!(
            fs::read(job.safe_candidate().unwrap()).unwrap(),
            fs::read(&fake).unwrap()
        );
        assert_eq!(Review::open(&cards[0]).unwrap().candidate, None);

        for (setup, message) in [
            ("mock:wrong-thread mock:no-file", "different thread"),
            ("mock:wrong-cwd mock:no-file", "different thread"),
            (
                "mock:closed-thread mock:no-file",
                "Saved test thread is gone",
            ),
        ] {
            let bound = session(setup);
            let error = submit(
                &backend,
                &scope,
                &cards[0],
                current_bytes,
                current,
                "not sent",
                Some(bound),
                Arc::new(AtomicBool::new(false)),
                |_| panic!("Invalid resume sent a follow-up"),
            )
            .err()
            .unwrap();
            assert!(error.contains(message), "{error}");
        }
        let no_turn = |session, scope: &Scope, root: &Path, backend: &Backend, cancelled| {
            submit(
                backend,
                scope,
                root,
                current_bytes,
                current,
                "not sent",
                Some(session),
                Arc::new(AtomicBool::new(cancelled)),
                |_| panic!("Invalid scope reached a turn"),
            )
            .err()
            .unwrap()
        };
        let one = || session("scope test mock:no-file");
        for (target, path) in [(&sibling, &cards[1]), (&foreign, &cards[2])] {
            assert!(no_turn(one(), target, path, &backend, false).contains("another review"));
        }
        assert!(
            no_turn(
                one(),
                &scope,
                &cards[0],
                &Backend::Local(fake.clone()),
                false
            )
            .contains("another review")
        );
        assert!(no_turn(one(), &scope, &cards[0], &backend, true).contains("Cancelled"));
        let changed = one();
        fs::write(changed.job.directory.path().join("input.glb"), b"new data").unwrap();
        assert!(
            no_turn(changed, &scope, &cards[0], &backend, false).contains("model copy changed")
        );
        let occupied = one();
        let (r, _) = ready[0]
            .stage(&cards[0], "other.glb", b"different fixture")
            .unwrap();
        assert!(
            no_turn(occupied, &scope, &cards[0], &backend, false)
                .contains("Current or Candidate changed")
        );
        let r = r.keep(&cards[0]).unwrap();
        let stale = one();
        let (r, _) = r
            .stage(&cards[0], "other.glb", b"different fixture")
            .unwrap();
        let r = r.accept(&cards[0]).unwrap();
        let newer = r.current.as_ref().unwrap();
        let e = submit(
            &backend,
            &scope,
            &cards[0],
            b"different fixture",
            newer,
            "not sent",
            Some(stale),
            Arc::new(AtomicBool::new(false)),
            |_| panic!("Stale revision reached a turn"),
        )
        .err()
        .unwrap();
        assert!(e.contains("another review"));
        assert!(Review::open(&cards[0]).unwrap().candidate.is_none());
    }
}
