//! Three narrowly scoped MCP tools over local stdio. No network listener or file path parameters.
use crate::{
    glb,
    workspace::{Review, Slot, stored_selection},
};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_FRAME: u64 = 64 * 1024;
const MAX_MODEL: u64 = 384 * 1024 * 1024;
const METHODS: &[(&str, &str, &str)] = &[
    (
        "review_selection",
        "Inspect selected revision",
        "Read the selected model name, SHA-256 and role. Does not read the file contents.",
    ),
    (
        "review_checkout",
        "Get a model copy",
        "Copy the selected GLB into a private exchange folder. Returns only the two paths in that exchange.",
    ),
    (
        "review_stage_candidate",
        "Return a candidate",
        "Validate the exchange's candidate.glb. Only a checkout from the current revision can stage a candidate. Never accepts or overwrites Current.",
    ),
];

enum Scope {
    Workspace(PathBuf),
    Job {
        directory: PathBuf,
        name: String,
        digest: String,
    },
}

struct Checkout {
    _lifetime: Option<tempfile::TempDir>,
    directory: PathBuf,
    name: String,
    digest: String,
    role: Slot,
}

impl Checkout {
    fn payload(&self) -> Json {
        json!({
            "name":self.name,"sha256":self.digest,"role":self.role.label(),
            "input_path":self.directory.join("input.glb"),"output_path":self.directory.join("candidate.glb"),
            "can_stage":self.role==Slot::Current,
        })
    }
}

struct Service {
    scope: Scope,
    checkout: Option<Checkout>,
}

impl Service {
    fn active(&self) -> Result<Option<(Slot, String, String)>, String> {
        match &self.scope {
            Scope::Workspace(root) => {
                let state = Review::open(root)?;
                Ok(stored_selection(root, &state)
                    .map(|(slot, r)| (slot, r.name.clone(), r.id().to_owned())))
            }
            Scope::Job { name, digest, .. } => {
                Ok(Some((Slot::Current, name.clone(), digest.clone())))
            }
        }
    }

    fn selection(&self) -> Result<Json, String> {
        let active = self.active()?;
        let pending = match &self.scope {
            Scope::Workspace(root) => Review::open(root)?.candidate.is_some(),
            Scope::Job { .. } => false, // This endpoint cannot see or change the workspace index.
        };
        let selection = active
            .map(|(role, name, digest)| json!({"role":role.label(),"name":name,"sha256":digest}));
        Ok(
            json!({"selection":selection,"candidate_pending":pending,"scope":if matches!(self.scope,Scope::Job{..}){"job"}else{"workspace"}}),
        )
    }

    fn checkout(&mut self) -> Result<Json, String> {
        if let Some(c) = &self.checkout {
            return Ok(c.payload());
        }
        let (role, name, digest) = self
            .active()?
            .ok_or("Select a saved GLB in the workspace first.")?;
        let checkout = match &self.scope {
            Scope::Job { directory, .. } => {
                let file = open_inside(directory, "input.glb")?;
                if digest_file(file)? != digest {
                    return Err("Job input no longer matches the original model.".into());
                }
                Checkout {
                    _lifetime: None,
                    directory: directory.clone(),
                    role,
                    name,
                    digest,
                }
            }
            Scope::Workspace(root) => {
                let objects = child_dir(root, "objects", false)?;
                let saved_name = format!("{digest}.glb");
                let mut source = BufReader::new(open_inside(&objects, &saved_name)?);
                let exchanges = child_dir(root, "mcp-exchanges", true)?;
                let lease = tempfile::Builder::new()
                    .prefix("exchange-")
                    .tempdir_in(exchanges)
                    .map_err(|e| format!("Cannot start review exchange: {e}"))?;
                let directory = lease.path().to_owned();
                let mut dest = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(directory.join("input.glb"))
                    .map_err(|e| format!("Cannot write GLB copy: {e}"))?;
                let mut hasher = Sha256::new();
                let mut total = 0_u64;
                let mut buffer = vec![0; 128 * 1024];
                loop {
                    let n = source
                        .read(&mut buffer)
                        .map_err(|e| format!("Cannot read stored GLB: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    total += n as u64;
                    if total > MAX_MODEL {
                        return Err("GLB exceeds the review size limit.".into());
                    }
                    dest.write_all(&buffer[..n])
                        .map_err(|e| format!("Cannot write GLB copy: {e}"))?;
                    hasher.update(&buffer[..n]);
                }
                if format!("{:x}", hasher.finalize()) != digest {
                    return Err("Stored GLB does not match the saved revision.".into());
                }
                dest.sync_all()
                    .map_err(|e| format!("Cannot flush GLB copy: {e}"))?;
                Checkout {
                    _lifetime: Some(lease),
                    directory,
                    role,
                    name,
                    digest,
                }
            }
        };
        let payload = checkout.payload();
        self.checkout = Some(checkout);
        Ok(payload)
    }

    fn stage(&self) -> Result<Json, String> {
        let c = self
            .checkout
            .as_ref()
            .ok_or("Call review_checkout first.")?;
        if c.role != Slot::Current {
            return Err("Only a checkout of Current can stage a candidate.".into());
        }
        let state = match &self.scope {
            Scope::Workspace(root) => {
                let state = Review::open(root)?;
                if state.current.as_ref().is_none_or(|r| r.id() != c.digest) {
                    return Err("Current changed since checkout. Start a new MCP session.".into());
                }
                if state.candidate.is_some() {
                    return Err("A candidate already exists. Review it in AetherFlow first.".into());
                }
                Some((root, state))
            }
            Scope::Job { .. } => None,
        };
        let file = open_inside(&c.directory, "candidate.glb")?;
        let candidate = glb::load_stream(c.directory.join("candidate.glb"), file, None)
            .map_err(|e| format!("Candidate GLB rejected: {e}"))?;
        let digest = format!("{:x}", Sha256::digest(&*candidate.bytes));
        if digest == c.digest {
            return Err("The GLB is identical to Current.".into());
        }
        if let Some((root, state)) = state {
            // stage compares the manifest under the same lock used by GUI edits.
            let (new, slot) = state.stage(root, "MCP-Candidate.glb", &candidate.bytes)?;
            if slot != Slot::Candidate {
                return Err("Could not stage a candidate.".into());
            }
            let saved = new.candidate.ok_or("Saved candidate is missing.")?;
            Ok(
                json!({"status":"candidate_staged","name":saved.name,"sha256":saved.id(),"current_unchanged":true}),
            )
        } else {
            // An integrated Codex job cannot change review roles. The parent
            // imports and validates again after the turn completes successfully.
            Ok(json!({"status":"validated_for_review","sha256":digest,"current_unchanged":true}))
        }
    }
}

fn digest_file(file: File) -> Result<String, String> {
    let mut digest = Sha256::new();
    let n = std::io::copy(&mut BufReader::new(file).take(MAX_MODEL + 1), &mut digest)
        .map_err(|e| format!("Cannot check GLB identity: {e}"))?;
    if n > MAX_MODEL {
        return Err("GLB exceeds the review size limit.".into());
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn child_dir(root: &Path, name: &str, create: bool) -> Result<PathBuf, String> {
    let path = root.join(name);
    if create {
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Cannot create review directory: {e}")),
        }
    }
    let attrs =
        fs::symlink_metadata(&path).map_err(|e| format!("Cannot access review directory: {e}"))?;
    if !attrs.is_dir()
        || attrs.file_type().is_symlink()
        || path.canonicalize().ok().as_deref() != Some(&path)
    {
        return Err("Review directory is not a real child of the registered workspace.".into());
    }
    Ok(path)
}

fn open_inside(directory: &Path, name: &str) -> Result<File, String> {
    // Callers supply fixed names or a digest computed/validated by our index.
    let path = directory.join(name);
    if path.parent() != Some(directory) {
        return Err("Invalid review filename.".into());
    }
    let attrs = fs::symlink_metadata(&path).map_err(|e| format!("Cannot open {name}: {e}"))?;
    if !attrs.is_file()
        || attrs.file_type().is_symlink()
        || path.canonicalize().ok().as_deref() != Some(&path)
    {
        return Err(format!(
            "{name} must be a regular file in this review exchange."
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Don't follow a symlink substituted after metadata; don't block on a FIFO.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options
        .open(&path)
        .map_err(|e| format!("Cannot read {name}: {e}"))?;
    let attrs = file
        .metadata()
        .map_err(|e| format!("Cannot inspect {name}: {e}"))?;
    if !attrs.is_file() || attrs.file_type().is_symlink() || attrs.len() > MAX_MODEL {
        return Err(format!("{name} is not a regular GLB under 384 MiB."));
    }
    Ok(file)
}

fn tools_list() -> Json {
    let tools:Vec<_>=METHODS.iter().map(|&(name,title,description)|json!({
        "name":name,"title":title,"description":description,
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "annotations":{"readOnlyHint":name=="review_selection","destructiveHint":false,"openWorldHint":false}
    })).collect();
    json!({"tools":tools})
}

fn reply(id: &Json, body: Json) -> Json {
    json!({"jsonrpc":"2.0","id":id,"result":body})
}
fn error(id: &Json, code: i32, message: &str) -> Json {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn run<R: BufRead, W: Write>(
    mut service: Service,
    mut reader: R,
    mut writer: W,
) -> Result<(), String> {
    let mut announced = false;
    let mut ready = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = (&mut reader)
            .take(MAX_FRAME + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 > MAX_FRAME {
            return Err("MCP request exceeds 64 KiB.".into());
        }
        let frame = serde_json::from_slice::<Json>(&line);
        let id = frame
            .as_ref()
            .ok()
            .and_then(|r| r.get("id"))
            .filter(|v| v.is_number() || v.is_string())
            .cloned()
            .unwrap_or(Json::Null);
        let handled = match frame {
            Err(_) => error(&id, -32700, "Invalid JSON."),
            Ok(ref r)
                if r["jsonrpc"] != "2.0"
                    || !r["method"].is_string()
                    || (r.get("id").is_some() && id.is_null()) =>
            {
                error(&id, -32600, "Invalid JSON-RPC request.")
            }
            Ok(r) if r.get("id").is_none() => {
                if announced && r["method"] == "notifications/initialized" {
                    ready = true;
                }
                continue;
            }
            Ok(r) => match r["method"].as_str().unwrap_or_default() {
                "initialize" if !announced => {
                    let Some(requested) = r["params"]["protocolVersion"].as_str() else {
                        send(
                            &mut writer,
                            &error(&id, -32602, "protocolVersion is required."),
                        )?;
                        continue;
                    };
                    announced = true;
                    let version = PROTOCOLS
                        .iter()
                        .copied()
                        .find(|v| *v == requested)
                        .unwrap_or(PROTOCOLS[0]);
                    reply(
                        &id,
                        json!({
                            "protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},
                            "serverInfo":{"name":"aetherflow-review","version":env!("CARGO_PKG_VERSION")},
                            "instructions":"Call review_selection, then review_checkout. Work only on that copy; place the edited self-contained GLB at output_path and call review_stage_candidate. Only the user can accept it in AetherFlow."
                        }),
                    )
                }
                "ping" => reply(&id, json!({})),
                _ if !ready => error(&id, -32002, "Initialize the MCP session first."),
                "tools/list" => reply(&id, tools_list()),
                "tools/call" => {
                    let p = &r["params"];
                    if p.get("arguments")
                        .is_some_and(|a| !a.as_object().is_some_and(|o| o.is_empty()))
                    {
                        error(
                            &id,
                            -32602,
                            "Review tools do not take arguments or external paths.",
                        )
                    } else {
                        let result = match p["name"].as_str().unwrap_or_default() {
                            "review_selection" => service.selection(),
                            "review_checkout" => service.checkout(),
                            "review_stage_candidate" => service.stage(),
                            _ => {
                                send(&mut writer, &error(&id, -32602, "Unknown review tool."))?;
                                continue;
                            }
                        };
                        reply(
                            &id,
                            match result {
                                Ok(value) => {
                                    json!({"content":[{"type":"text","text":value.to_string()}],"isError":false})
                                }
                                Err(e) => {
                                    json!({"content":[{"type":"text","text":e}],"isError":true})
                                }
                            },
                        )
                    }
                }
                _ => error(&id, -32601, "Unsupported MCP method."),
            },
        };
        send(&mut writer, &handled)?;
    }
}

fn send(w: &mut impl Write, body: &Json) -> Result<(), String> {
    serde_json::to_writer(&mut *w, body).map_err(|e| e.to_string())?;
    w.write_all(b"\n")
        .and_then(|_| w.flush())
        .map_err(|e| e.to_string())
}

fn pipe(scope: Scope) -> Result<(), String> {
    run(
        Service {
            scope,
            checkout: None,
        },
        std::io::stdin().lock(),
        BufWriter::new(std::io::stdout().lock()),
    )
}

pub fn serve_workspace(root: &Path) -> Result<(), String> {
    if !root.is_absolute() {
        return Err("Pass an absolute workspace directory.".into());
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("Cannot locate workspace: {e}"))?;
    if !root.is_dir() {
        return Err("Workspace is not a directory.".into());
    }
    pipe(Scope::Workspace(root))
}

pub fn serve_job(directory: &Path, digest: String, name: String) -> Result<(), String> {
    if !directory.is_absolute()
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err("Invalid MCP job arguments.".into());
    }
    let directory = directory
        .canonicalize()
        .map_err(|e| format!("Cannot locate review job: {e}"))?;
    pipe(Scope::Job {
        directory,
        digest,
        name,
    })
}

pub fn command_config(directory: &Path, job: Option<(&str, &str)>) -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = directory.to_str().ok_or("MCP requires a Unicode path.")?;
    #[cfg(windows)]
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let args = match job {
        Some((digest, name)) => vec!["--review-mcp-job", path, digest, name],
        None => vec!["--review-mcp", path],
    };
    let command = executable
        .to_str()
        .ok_or("MCP requires a Unicode executable path.")?;
    #[cfg(windows)]
    let command = command.strip_prefix(r"\\?\").unwrap_or(command);
    Ok(format!(
        "command = {}\nargs = {}\nstartup_timeout_sec = 20\ntool_timeout_sec = 120",
        json!(command),
        json!(args)
    ))
}

pub fn titles() -> impl Iterator<Item = (&'static str, &'static str)> {
    METHODS.iter().map(|(name, _, info)| (*name, *info))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn server_does_not_expose_accept_or_arbitrary_paths() {
        let d = tempfile::tempdir().unwrap();
        let mut out = Vec::new();
        run(Service{scope:Scope::Workspace(d.path().to_owned()),checkout:None},br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"review_stage_candidate","arguments":{"path":"/tmp/elsewhere.glb"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"review_accept"}}
"#.as_slice(),&mut out).unwrap();
        let lines: Vec<Json> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 3);
        assert_eq!(lines[2]["error"]["code"], -32602);
        assert_eq!(lines[3]["error"]["code"], -32602);
    }
    #[cfg(unix)]
    #[test]
    fn no_symlink_output() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere.glb");
        fs::write(&target, b"not accessed").unwrap();
        std::os::unix::fs::symlink(target, dir.path().join("candidate.glb")).unwrap();
        assert!(open_inside(dir.path(), "candidate.glb").is_err());
    }
}
