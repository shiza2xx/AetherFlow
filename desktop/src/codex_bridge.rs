//! Stdio App Server adapter. Test probes never start a model turn.
use crate::codex_test_binding::{self as test_binding, Binding};
use crate::{chat_history::Scope, projects, workspace::Revision};
pub(crate) mod production_metadata;
use serde::{Deserialize, Serialize};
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
    input: Option<BufWriter<ChildStdin>>,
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
        Self::pipe(command, backend.offline())
    }

    fn pipe(mut command: Command, offline: bool) -> Result<Self, String> {
        let mut process = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound && !offline {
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
            input: Some(input),
            rx,
            serial: 0,
            buffered: VecDeque::new(),
        })
    }

    fn send(&mut self, value: Json) -> Result<(), String> {
        let input = self.input.as_mut().ok_or("App Server stdin is closed.")?;
        serde_json::to_writer(&mut *input, &value)
            .map_err(|e| format!("Cannot send App Server message: {e}"))?;
        input.write_all(b"\n")
            .and_then(|_| input.flush())
            .map_err(|e| format!("Cannot send App Server message: {e}"))
    }

    /// Let the owned stdio process finish writing local state before the next
    /// process tries to read it. Drop still kills a child that fails to exit.
    fn finish_stdio(&mut self, cancel: &AtomicBool) -> Result<(), String> {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            verify_cancel(cancel)?;
            match self.process.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) | Err(_) => return Err("Codex did not close its private session cleanly.".into()),
                Ok(None) if Instant::now() >= deadline =>
                    return Err("Codex did not finish saving its private session in time.".into()),
                Ok(None) => (),
            }
            // Drain the capped channel while waiting so the reader cannot
            // block process exit on a late notification.
            match self.rx.recv_timeout(Duration::from_millis(25)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(25)),
                _ => (),
            }
        }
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
    directory: JobDirectory,
}

enum JobDirectory {
    Temporary(tempfile::TempDir),
    Saved(PathBuf),
}

impl JobDirectory {
    fn path(&self) -> &Path {
        match self {
            Self::Temporary(d) => d.path(),
            Self::Saved(path) => path,
        }
    }

    fn keep(&mut self) {
        if let Self::Temporary(d) = self {
            d.disable_cleanup(true);
        }
    }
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
    directory_identity: String,
    stored: Option<Binding>,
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

    pub(crate) fn persist_test_binding(&mut self, cancel: &AtomicBool) -> Result<(), String> {
        verify_cancel(cancel)?;
        let _lock = projects::lease(&self.root, test_binding::LOCK)?;
        self.binding.verify_current(&self.root, &self.revision)?;
        self.verify_job()?;
        self.verify_saved_is_current()?;
        let profile = test_binding::profile(&self.fixture)?;
        let cwd = self.job.directory.path();
        verify_offline_profile(&mut self.server, &profile, cancel)?;
        let meta = self.server.request(
            "thread/read",
            json!({"threadId":self.thread_id,"includeTurns":false}),
            RPC_TIMEOUT,
            cancel,
        )?;
        verify_thread_reply(&meta, &self.thread_id, job_cwd(cwd)?)?;
        let saved = Binding::created(&self.binding, &self.revision, profile, cwd, &self.thread_id)?;
        verify_cancel(cancel)?;
        self.verify_job()?;
        saved.save(&self.root)?;
        self.stored = Some(saved);
        self.job.directory.keep();
        Ok(())
    }

    fn verify_bound_profile(&mut self, cancel: &AtomicBool) -> Result<(), String> {
        let profile = test_binding::profile(&self.fixture)?;
        if self.stored.as_ref().is_some_and(|s| s.profile() != profile) {
            return Err("The test fixture profile changed; no follow-up was sent.".into());
        }
        verify_offline_profile(&mut self.server, &profile, cancel)
    }

    fn verify_saved_is_current(&self) -> Result<(), String> {
        if let Some(expected) = &self.stored
            && &Binding::load(&self.root)? != expected
        {
            return Err(
                "Another test thread was saved for this review. No follow-up was sent.".into(),
            );
        }
        Ok(())
    }

    fn verify_job(&self) -> Result<(), String> {
        self.verify_job_files(false)
    }

    fn verify_job_files(&self, allow_candidate: bool) -> Result<(), String> {
        let cwd = self.job.directory.path();
        let jobs = self.root.join("codex-jobs");
        if projects::directory(cwd)? != cwd
            || projects::directory(&jobs)? != jobs
            || cwd.parent() != Some(&jobs)
            || test_binding::directory_identity(cwd)? != self.directory_identity
            || (!allow_candidate && projects::checked(cwd, Path::new("candidate.glb"))?.is_some())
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

pub(crate) fn has_saved_test_binding(backend: &Backend, root: &Path) -> bool {
    backend.offline() && test_binding::present(root)
}

fn verify_offline_profile(
    server: &mut Server,
    profile: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let v = server.request(
        "account/read",
        json!({"refreshToken":false}),
        RPC_TIMEOUT,
        cancel,
    )?;
    if v.get("account") != Some(&Json::Null) || v["offlineProfile"] != profile {
        return Err(
            "The offline test server returned a different account or profile. No turn was sent."
                .into(),
        );
    }
    Ok(())
}

fn verify_thread_reply(reply: &Json, id: &str, cwd: &str) -> Result<(), String> {
    if reply["thread"]["id"] != id || reply["thread"]["cwd"] != cwd {
        return Err(
            "The test server returned a different thread or job folder. No follow-up was sent."
                .into(),
        );
    }
    Ok(())
}

/// A short-lived authorizing pin from a successful no-turn check. The
/// server has been closed; the next action must verify everything again.
#[derive(Debug)]
pub(crate) struct VerifiedTestBinding(Binding);

impl VerifiedTestBinding {
    pub(crate) fn matches(&self, backend: &Backend, scope: &Scope, revision: &Revision) -> bool {
        backend.offline() && self.0.matches_review(scope, revision)
    }
}

/// Explicit, no-turn preflight. It only opens the app-owned mock transport;
/// neither its success nor reopening the desktop submits a note.
pub(crate) fn check_saved_test_binding(
    backend: &Backend,
    scope: &Scope,
    root: &Path,
    revision: &Revision,
    cancel: &AtomicBool,
) -> Result<VerifiedTestBinding, String> {
    let _lock = projects::lease(root, test_binding::LOCK)?;
    reopen_saved_test(backend, scope, root, revision, None, cancel)
        .map(|(_, pin, _)| VerifiedTestBinding(pin))
}

// Caller holds this review's binding lease through the check or the whole turn.
fn reopen_saved_test(
    backend: &Backend,
    scope: &Scope,
    root: &Path,
    revision: &Revision,
    expected: Option<&Binding>,
    cancel: &AtomicBool,
) -> Result<(Server, Binding, PathBuf), String> {
    let Backend::Offline(fixture) = backend else {
        return Err("Saved test bindings are not real Codex account sessions.".into());
    };
    verify_cancel(cancel)?;
    let pin = Binding::load(root)?;
    if expected.is_some_and(|expected| expected != &pin) {
        return Err("The saved test thread changed. Check it again before sending.".into());
    }
    let profile = test_binding::profile(fixture)?;
    let cwd = pin.verify(scope, root, revision, &profile)?;
    let cwd_text = job_cwd(&cwd)?;
    let mut server = Server::launch(backend, &cwd, None, None)?;
    server.start(cancel)?;
    verify_offline_profile(&mut server, pin.profile(), cancel)?;
    let reply = server.request(
        "thread/read",
        json!({"threadId":pin.thread_id,"includeTurns":false}),
        RPC_TIMEOUT,
        cancel,
    )?;
    verify_thread_reply(&reply, &pin.thread_id, cwd_text)?;
    if Binding::load(root)? != pin || pin.verify(scope, root, revision, &profile)? != cwd {
        return Err("Saved test binding changed during verification.".into());
    }
    verify_cancel(cancel)?;
    let reply = server.request(
        "thread/resume",
        json!({"threadId":pin.thread_id,"cwd":cwd_text,"excludeTurns":true}),
        RPC_TIMEOUT,
        cancel,
    )?;
    verify_thread_reply(&reply, &pin.thread_id, cwd_text)?;
    verify_cancel(cancel)?;
    if Binding::load(root)? != pin
        || pin.verify(scope, root, revision, &test_binding::profile(fixture)?)? != cwd
    {
        return Err("Saved test binding changed during verification.".into());
    }
    Ok((server, pin, cwd))
}

pub(crate) fn submit_saved_test(
    backend: &Backend,
    scope: &Scope,
    root: &Path,
    current: &[u8],
    revision: &Revision,
    prompt: &str,
    verified: VerifiedTestBinding,
    cancel: Arc<AtomicBool>,
    mut event: impl FnMut(SessionEvent),
) -> Result<SubmitResult, String> {
    checked_prompt(prompt)?;
    verify_cancel(&cancel)?;
    let Backend::Offline(fixture) = backend else {
        return Err("Saved test bindings are not real Codex account sessions.".into());
    };
    if !revision.verify_data(current) {
        return Err("Selected Current preview does not match the saved revision.".into());
    }
    let _lock = projects::lease(root, test_binding::LOCK)?;
    let (mut server, pin, cwd) =
        reopen_saved_test(backend, scope, root, revision, Some(&verified.0), &cancel)?;
    let directory_identity = test_binding::directory_identity(&cwd)?;
    run_turn(
        &mut server,
        job_cwd(&cwd)?,
        &pin.thread_id,
        prompt,
        &cancel,
        &mut event,
    )?;
    verify_cancel(&cancel)?;
    scope.verify_current(root, revision)?;
    if Binding::load(root)? != pin || test_binding::profile(fixture)? != pin.profile() {
        return Err("Saved test thread changed while running. Nothing was staged.".into());
    }
    let session = ReviewSession {
        server,
        job: Job {
            directory: JobDirectory::Saved(cwd),
        },
        binding: scope.clone(),
        root: root.into(),
        revision: revision.clone(),
        fixture: fixture.clone(),
        thread_id: pin.thread_id.clone(),
        directory_identity,
        stored: Some(pin),
    };
    finish_offline(session)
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
        let _lock = projects::lease(root, test_binding::LOCK)?;
        session.verify_saved_is_current()?;
        session.verify_job()?;
        session.verify_bound_profile(&cancel)?;
        let cwd = job_cwd(session.job.directory.path())?;
        let info = session.server.request(
            "thread/resume",
            json!({"threadId": session.thread_id, "cwd":cwd,"excludeTurns":true}),
            RPC_TIMEOUT,
            &cancel,
        )?;
        verify_thread_reply(&info, &session.thread_id, cwd)?;
        scope.verify_current(root, revision)?;
        session.verify_saved_is_current()?;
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
        session.verify_bound_profile(&cancel)?;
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
    if backend.offline() {
        test_binding::check_job_budget(&jobs)?;
    }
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
    let directory_identity = test_binding::directory_identity(directory.path())?;
    let job = Job {
        directory: JobDirectory::Temporary(directory),
    };
    match backend {
        Backend::Offline(fixture) => finish_offline(ReviewSession {
            server,
            job,
            binding: scope.clone(),
            root: root.into(),
            revision: revision.clone(),
            fixture: fixture.clone(),
            thread_id,
            directory_identity,
            stored: None,
        }),
        Backend::Local(_) => Ok(SubmitResult::Candidate(job)),
    }
}

fn finish_offline(session: ReviewSession) -> Result<SubmitResult, String> {
    session.verify_job_files(true)?;
    if projects::checked(session.job.directory.path(), Path::new("candidate.glb"))?.is_some() {
        let cwd = session.job.directory.path();
        let file = projects::open_regular_member(cwd, Path::new("candidate.glb"))?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let (_, expected) = test_binding::fixture_digest(&session.fixture)?;
        if len == 0
            || len > crate::glb::MAX_FILE
            || projects::stream(file, std::io::sink(), len)?.1 != expected
        {
            return Err("Returned test GLB does not match the selected fixture.".into());
        }
        return Ok(SubmitResult::Candidate(session.job));
    }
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
    receive_typed_turn(server,thread_id,json!({
        "threadId":thread_id,"cwd":cwd,"approvalPolicy":"never",
        "sandboxPolicy":{"type":"workspaceWrite","writableRoots":[cwd],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true},
        "input":[{"type":"text","text":text,"text_elements":[]}]
    }),cancel,event).map(|_| ())
}

struct CompletedTurn {
    id: String,
    final_text: Option<String>,
}

fn receive_typed_turn(
    server:&mut Server,
    thread_id:&str,
    request:Json,
    cancel:&AtomicBool,
    event:&mut impl FnMut(SessionEvent),
)->Result<CompletedTurn,String> {
    verify_cancel(cancel)?;
    let response=server.request("turn/start",request,RPC_TIMEOUT,cancel)?;
    let turn_id = response["turn"]["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 160 && id.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_:.".contains(&c)))
        .ok_or("App Server did not return a valid turn ID.")?;
    let deadline = Instant::now() + TURN_TIMEOUT;
    let mut streamed = 0;
    let mut item_id = String::new();
    let mut final_text = None;
    let mut final_count = 0u8;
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
                    && p["item"]["type"] == "agentMessage" =>
            {
                let raw=p["item"]["text"].as_str().unwrap_or("");
                if p["item"]["phase"]=="final_answer" {
                    final_count=final_count.saturating_add(1);
                    final_text=(final_count==1 && raw.len()<=MAX_REPLY
                        && p["item"]["id"].as_str().is_some_and(|id|!id.is_empty() && id.len()<=160))
                        .then(|| raw.to_owned());
                }
                if streamed==0 {
                    let text=clean_text(raw,MAX_REPLY);
                    if !text.is_empty() {
                        streamed=text.len();
                        event(SessionEvent::FinalText(text));
                    }
                }
            }
            "turn/completed" if p["turn"]["id"] == turn_id => {
                let status = p["turn"]["status"].as_str().unwrap_or("unknown");
                if status == "completed" {
                    return Ok(CompletedTurn{id:turn_id.into(),final_text});
                }
                let details = clean_text(p["turn"]["error"]["message"].as_str().unwrap_or(""), 450);
                return Err(format!("Codex turn {status}. {details}").trim().to_owned());
            }
            _ => {}
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflineReceipt {
    id: String,
    folder_sha256: String,
    profile: String,
    fault: String,
    #[serde(default = "first_offline_turn")]
    turn: u32,
}

fn first_offline_turn() -> u32 {
    1
}

fn offline_receipt(cwd: &Path, id: &str, profile: &str) -> Result<OfflineReceipt, String> {
    let r: OfflineReceipt = test_binding::bounded_json(cwd, test_binding::SERVER_RECORD)?;
    if !(1..=1024).contains(&r.turn)
        || r.id != id
        || r.profile != profile
        || r.folder_sha256 != test_binding::sha(job_cwd(cwd)?.as_bytes())
    {
        return Err("The test thread belongs to another job or profile.".into());
    }
    Ok(r)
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
    let job_root = std::env::current_dir().map_err(|e| e.to_string())?;
    let cwd = job_cwd(&job_root)?;
    let profile = test_binding::profile(&fixture)?;
    use sha2::{Digest, Sha256};
    let thread_id = format!("offline-{:x}", Sha256::digest(cwd.as_bytes()));
    let mut started = false;
    let mut resumed = false;
    let mut account_checked = false;
    let mut thread_read = false;
    let mut turn = 0u32;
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
                let foreign = !started
                    && offline_receipt(&job_root, &thread_id, &profile)
                        .is_ok_and(|r| r.fault == "account");
                account_checked = !foreign && request["params"]["refreshToken"] == false;
                let account = if foreign {
                    json!({"type":"test-other-account"})
                } else {
                    Json::Null
                };
                write(
                    json!({"id":id,"result":{"account":account,"requiresOpenaiAuth":true,"offlineProfile":profile}}),
                )?
            }
            "thread/start"
                if !started
                    && request["params"]["cwd"] == cwd
                    && projects::checked(&job_root, Path::new(test_binding::SERVER_RECORD))?
                        .is_none() =>
            {
                started = true;
                write(json!({"id":id,"result":{"thread":{"id":thread_id,"cwd":cwd}}}))?;
            }
            "thread/read"
                if request["params"]["threadId"] == thread_id
                    && request["params"]["includeTurns"] == false =>
            {
                if offline_receipt(&job_root, &thread_id, &profile).is_err() {
                    write(
                        json!({"id":id,"error":{"code":-32000,"message":"Saved test thread is gone."}}),
                    )?;
                    continue;
                }
                thread_read = true;
                write(json!({"id":id,"result":{"thread":{"id":thread_id,"cwd":cwd}}}))?;
            }
            "thread/resume"
                if !resumed
                    && (started || (account_checked && thread_read))
                    && request["params"]["threadId"] == thread_id
                    && request["params"]["cwd"] == cwd
                    && request["params"]["excludeTurns"] == true =>
            {
                let stored = match offline_receipt(&job_root, &thread_id, &profile) {
                    Ok(r) => r,
                    Err(_) => {
                        write(
                            json!({"id":id,"error":{"code":-32000,"message":"Saved test thread is gone."}}),
                        )?;
                        continue;
                    }
                };
                let fault = stored.fault.as_str();
                if fault == "closed" {
                    write(
                        json!({"id":id,"error":{"code":-32000,"message":"Saved test thread is gone."}}),
                    )?;
                    continue;
                }
                resumed = fault.is_empty();
                turn = stored.turn;
                let id_value = if fault == "id" {
                    "different-thread"
                } else {
                    thread_id.as_str()
                };
                let cwd_value = if fault == "cwd" {
                    "other-workspace"
                } else {
                    cwd
                };
                write(json!({"id":id,"result":{"thread":{"id":id_value,"cwd":cwd_value}}}))?;
            }
            "turn/start"
                if ((started && turn == 0) || resumed)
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
                    } else if text.ends_with("mock:wrong-account mock:no-file") {
                        "account"
                    } else {
                        ""
                    };
                }
                turn = turn
                    .checked_add(1)
                    .filter(|n| *n <= 1024)
                    .ok_or("Offline turn limit.")?;
                if resumed {
                    let mut r = offline_receipt(&job_root, &thread_id, &profile)?;
                    if r.turn + 1 != turn {
                        return Err("Offline thread turn sequence changed.".into());
                    }
                    r.turn = turn;
                    projects::write_json(&job_root, test_binding::SERVER_RECORD, &r, false)?;
                }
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
                if text.ends_with("mock:wait-after-reply") {
                    resumed = false;
                    continue;
                }
                if resumed && text.ends_with("mock:stale-completion mock:no-file") {
                    let old = format!("offline-turn-{}", turn - 1);
                    write(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":thread_id,"turnId":old,"itemId":"stale","delta":"OLD TURN MUST NOT APPEAR"}}),
                    )?;
                    write(
                        json!({"method":"turn/completed","params":{"threadId":thread_id,"turn":{"id":old,"status":"completed"}}}),
                    )?;
                    write(delta("New follow-up finished.\n\n"))?;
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
                if turn == 1 && no_file && !fail {
                    let receipt = OfflineReceipt {
                        id: thread_id.clone(),
                        folder_sha256: test_binding::sha(cwd.as_bytes()),
                        profile: profile.clone(),
                        fault: resume_fault.into(),
                        turn,
                    };
                    projects::write_json(&job_root, test_binding::SERVER_RECORD, &receipt, true)?;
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
        let j = Job {
            directory: JobDirectory::Temporary(dir),
        };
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
            directory: JobDirectory::Temporary(tempfile::tempdir().unwrap()),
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

    #[test]
    #[ignore = "requires built desktop and local offline GLB fixture"]
    fn real_saved_codex_binding_preflight_restores_only_verified_test_thread_without_turn() {
        use crate::workspace::Review;
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_CODEX_FIXTURE").unwrap());
        let backend = Backend::Offline(fixture.clone());
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Exact review root").unwrap();
        let sibling = project.root.join("characters/character-AABBCC");
        fs::create_dir_all(&sibling).unwrap();
        let raw = b"immutable test Current";
        let (r, _) = Review::default()
            .stage(&project.root, "base.glb", raw)
            .unwrap();
        let current = r.current.as_ref().unwrap();
        Review::default().stage(&sibling, "base.glb", raw).unwrap();
        let current_scope = Scope::new(&project.root, &project.root).unwrap();
        let sibling_scope = Scope::new(&project.root, &sibling).unwrap();
        let root = &project.root;
        let cancel = AtomicBool::new(false);
        let binding_path = root.join("codex-test-binding.json");
        let save = |modifier: &str| {
            let note = format!("fixture {modifier} mock:no-file");
            let result = submit(
                &backend,
                &current_scope,
                root,
                raw,
                current,
                &note,
                None,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap();
            let SubmitResult::ContinuedAvailable(mut session) = result else {
                panic!("Expected app-owned test thread");
            };
            session.persist_test_binding(&cancel).unwrap();
            let cwd = session.job.directory.path().to_path_buf();
            drop(session); // closes the original App Server; the check must launch another
            assert!(cwd.is_dir());
            cwd
        };
        let cwd = save("ordinary");
        let expected = fs::read(&binding_path).unwrap();
        let receipt = cwd.join(test_binding::SERVER_RECORD);
        let receipt_before = fs::read(&receipt).unwrap();
        let review_before = fs::read(root.join("review.json")).unwrap();
        let shell_before = fs::read(cwd.join("input.glb")).unwrap();
        for _ in 0..2 {
            check_saved_test_binding(&backend, &current_scope, root, current, &cancel).unwrap();
            assert_eq!(fs::read(&binding_path).unwrap(), expected);
            assert_eq!(fs::read(&receipt).unwrap(), receipt_before);
            assert_eq!(fs::read(root.join("review.json")).unwrap(), review_before);
            assert_eq!(fs::read(cwd.join("input.glb")).unwrap(), shell_before);
            assert!(!cwd.join("candidate.glb").exists());
        }
        let other_profile = temp.path().join("moved-fixture.glb");
        fs::copy(&fixture, &other_profile).unwrap();
        assert!(
            check_saved_test_binding(
                &Backend::Offline(other_profile),
                &current_scope,
                root,
                current,
                &cancel
            )
            .unwrap_err()
            .contains("profile")
        );
        assert!(
            check_saved_test_binding(
                &Backend::Local(fixture),
                &current_scope,
                root,
                current,
                &cancel
            )
            .unwrap_err()
            .contains("not real")
        );
        fs::write(sibling.join("codex-test-binding.json"), &expected).unwrap();
        assert!(
            check_saved_test_binding(&backend, &sibling_scope, &sibling, current, &cancel)
                .unwrap_err()
                .contains("another review")
        );
        fs::write(&binding_path, b"{").unwrap();
        assert!(
            check_saved_test_binding(&backend, &current_scope, root, current, &cancel).is_err()
        );
        assert_eq!(fs::read(&binding_path).unwrap(), b"{");
        fs::write(&binding_path, &expected).unwrap();
        fs::write(cwd.join("input.glb"), b"mutated").unwrap();
        assert!(
            check_saved_test_binding(&backend, &current_scope, root, current, &cancel)
                .unwrap_err()
                .contains("model copy changed")
        );
        fs::write(cwd.join("input.glb"), &shell_before).unwrap();
        let moved = temp.path().join("old-job");
        fs::rename(&cwd, &moved).unwrap();
        fs::create_dir(&cwd).unwrap();
        fs::copy(moved.join("input.glb"), cwd.join("input.glb")).unwrap();
        fs::copy(moved.join(test_binding::SERVER_RECORD), &receipt).unwrap();
        assert!(
            check_saved_test_binding(&backend, &current_scope, root, current, &cancel)
                .unwrap_err()
                .contains("directory or output changed")
        );
        for (marker, reason) in [
            ("mock:wrong-thread", "different thread"),
            ("mock:wrong-cwd", "different thread"),
            ("mock:closed-thread", "thread is gone"),
            ("mock:wrong-account", "different account or profile"),
        ] {
            let job = save(marker);
            let e = check_saved_test_binding(&backend, &current_scope, root, current, &cancel)
                .unwrap_err();
            assert!(e.contains(reason), "{marker}: {e}");
            assert!(!job.join("candidate.glb").exists());
            assert_eq!(fs::read(root.join("review.json")).unwrap(), review_before);
        }
        let _good = save("final");
        let backup = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&backup).unwrap();
        assert!(!restored.root.join("codex-test-binding.json").exists());
        assert!(!restored.root.join("codex-jobs").exists());
        let (stage, _) = r.stage(root, "other.glb", b"other Current").unwrap();
        assert!(
            check_saved_test_binding(&backend, &current_scope, root, current, &cancel)
                .unwrap_err()
                .contains("Current or Candidate changed")
        );
        let next = stage.accept(root).unwrap();
        assert!(
            check_saved_test_binding(
                &backend,
                &current_scope,
                root,
                next.current.as_ref().unwrap(),
                &cancel
            )
            .unwrap_err()
            .contains("another review, revision")
        );
        assert!(
            check_saved_test_binding(
                &backend,
                &current_scope,
                root,
                next.current.as_ref().unwrap(),
                &AtomicBool::new(true)
            )
            .unwrap_err()
            .contains("Cancelled")
        );
    }

    #[test]
    #[ignore = "requires built desktop and local offline GLB fixture"]
    fn real_offline_saved_followup_reopens_only_exact_thread_and_new_turn() {
        use crate::workspace::Review;
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_CODEX_FIXTURE").unwrap());
        let backend = Backend::Offline(fixture.clone());
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Restored Review").unwrap();
        let root = &project.root;
        let raw = b"immutable fake Current";
        let (r, _) = Review::default().stage(root, "current.glb", raw).unwrap();
        let current = r.current.as_ref().unwrap();
        let scope = Scope::new(root, root).unwrap();
        let cancel = AtomicBool::new(false);
        let new_cancel = || Arc::new(AtomicBool::new(false));
        let check = || check_saved_test_binding(&backend, &scope, root, current, &cancel).unwrap();
        let save = || {
            let r = submit(
                &backend,
                &scope,
                root,
                raw,
                current,
                "original note mock:no-file",
                None,
                new_cancel(),
                |_| {},
            )
            .unwrap();
            let SubmitResult::ContinuedAvailable(mut session) = r else {
                panic!("Expected saved test");
            };
            session.persist_test_binding(&cancel).unwrap();
            let job = session.job.directory.path().to_path_buf();
            drop(session);
            job
        };
        let obsolete = save();
        let original_pin = check();
        let job = save();
        assert_ne!(obsolete, job);
        let e = submit_saved_test(
            &backend,
            &scope,
            root,
            raw,
            current,
            "stale follow-up",
            original_pin,
            new_cancel(),
            |_| panic!("Stale pin started a turn"),
        )
        .err()
        .unwrap();
        assert!(e.contains("thread changed"), "{e}");
        let receipt = || {
            test_binding::bounded_json::<OfflineReceipt>(&job, test_binding::SERVER_RECORD).unwrap()
        };
        let opened = check();
        let before = receipt();
        assert_eq!(before.turn, 1);
        let flags = new_cancel();
        let e = submit_saved_test(
            &backend,
            &scope,
            root,
            raw,
            current,
            "cancel now mock:wait-after-reply",
            opened,
            flags.clone(),
            |_| flags.store(true, Ordering::Release),
        )
        .err()
        .unwrap();
        assert_eq!(e, "Cancelled. Current model unchanged.");
        assert_eq!(receipt().turn, 2);
        assert!(!job.join("candidate.glb").exists());

        let valid = check();
        let mut reply = String::new();
        let r = submit_saved_test(
            &backend,
            &scope,
            root,
            raw,
            current,
            "new follow-up mock:stale-completion mock:no-file",
            valid,
            new_cancel(),
            |x| match x {
                SessionEvent::Delta(s) | SessionEvent::FinalText(s) => reply.push_str(&s),
            },
        )
        .unwrap();
        let SubmitResult::ContinuedAvailable(mut session) = r else {
            panic!("No Candidate expected");
        };
        assert_eq!(session.job.directory.path(), job);
        assert_eq!(session.thread_id, before.id);
        assert_eq!(receipt().turn, 3);
        assert!(reply.contains("Continued the same offline thread"));
        assert!(reply.contains("New follow-up finished"));
        assert!(!reply.contains("OLD TURN"));
        session.persist_test_binding(&cancel).unwrap();
        drop(session);

        let valid = check();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(job.join("input.glb"))
            .unwrap();
        file.write_all(b"wrong").unwrap();
        drop(file);
        let e = submit_saved_test(
            &backend,
            &scope,
            root,
            raw,
            current,
            "should not run",
            valid,
            new_cancel(),
            |_| panic!("Tampered input started a turn"),
        )
        .err()
        .unwrap();
        assert!(e.contains("copy changed"), "{e}");
        fs::write(job.join("input.glb"), raw).unwrap();

        let valid = check();
        let mut changed = receipt();
        changed.fault = "account".into();
        projects::write_json(&job, test_binding::SERVER_RECORD, &changed, false).unwrap();
        let e = submit_saved_test(
            &backend,
            &scope,
            root,
            raw,
            current,
            "should not run",
            valid,
            new_cancel(),
            |_| panic!("Changed profile started a turn"),
        )
        .err()
        .unwrap();
        assert!(e.contains("different account"), "{e}");
        changed.fault.clear();
        projects::write_json(&job, test_binding::SERVER_RECORD, &changed, false).unwrap();

        let valid = check();
        let r = submit_saved_test(
            &backend,
            &scope,
            root,
            raw,
            current,
            "explicit fixture Candidate",
            valid,
            new_cancel(),
            |_| {},
        )
        .unwrap();
        let SubmitResult::Candidate(candidate) = r else {
            panic!("Expected exact candidate file");
        };
        assert_eq!(candidate.directory.path(), job);
        assert_eq!(
            fs::read(candidate.safe_candidate().unwrap()).unwrap(),
            fs::read(&fixture).unwrap()
        );
        assert_eq!(receipt().turn, 4);
        assert_eq!(Review::open(root).unwrap().current.as_ref(), Some(current));
        assert!(Review::open(root).unwrap().candidate.is_none());
        assert!(
            check_saved_test_binding(&backend, &scope, root, current, &cancel)
                .unwrap_err()
                .contains("output changed")
        );
    }
}
