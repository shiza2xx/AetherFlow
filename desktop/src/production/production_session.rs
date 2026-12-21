//! App-private, owner-bound Character session headers. Project backup and
//! disposable Model Review data do not own or restore these bindings.
use super::*;
use crate::{
    characters,
    codex_bridge::production_metadata::{Adapter, FirstNote, Idle, NoteCompletion, Pin, Thread},
    projects,
};
use std::sync::atomic::{AtomicBool, Ordering};
mod source_context;
mod source_context_skills;
mod source_drafts;
#[cfg(windows)]
mod windows_profile;
pub(crate) use source_drafts::DraftKey;


const STORE: &str = "production-sessions";
const HEADER: &str = "header.json";
const LOCK: &str = ".owner.lock";
const CALLER_ACK: &str = "mcp-caller-context-ack.json";
const FIRST_ATTEMPT: &str = "first-attempt.json";
const MAX_HEADER: u64 = 8 * 1024;
const MAX_SOURCE_PART: u64 = 32 * 1024 * 1024;
const MAX_SOURCE_TOTAL: u64 = 256 * 1024 * 1024;
const CHANGED: &str = "The character or its production sources changed. Reopen the route.";
const UNSAFE: &str = "The private production session storage changed or is unsafe.";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) root: PathBuf,
    pub(crate) project: String,
    pub(crate) card: String,
    pub(crate) revision: u64,
    pub(crate) sources: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct BindingStatusRequest {
    project_id:String,
    character_id:String,
    expected_revision:u64,
    expected_source_sha256s:Vec<String>,
}

pub(crate) fn binding_status_mcp(root:&Path,project:&str,req:BindingStatusRequest)->R<serde_json::Value>{
    binding_status(root,project,req,Store::native().as_ref())
}

fn binding_status(root:&Path,project:&str,req:BindingStatusRequest,store:Option<&Store>)->R<serde_json::Value>{
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if req.expected_source_sha256s.len()>40 || !req.expected_source_sha256s.iter().all(|h|valid_digest(h)) {
        return Err("Use the exact current Character reference SHA-256 list.".into());
    }
    let owner=Owner{root:root.into(),project:project.into(),card:req.character_id,
        revision:req.expected_revision,sources:req.expected_source_sha256s};
    let proof=owner.live()?;
    let (state,origin)=match store {
        Some(store)=>store.local_binding(&proof)?,
        None=>("metadata-store-unavailable",None),
    };
    proof.recheck()?;
    let first_pending = state == "first-send-pending-not-verified-with-provider";
    let recovery = (first_pending && origin == Some(true)).then_some("verify-first-send-in-app");
    Ok(serde_json::json!({"projectId":project,"characterId":owner.card,"workflowRevision":owner.revision,
        "status":state,"originMatchesCurrentRoute":origin,"firstSendPending":first_pending,
        "nativeRecoveryAction":recovery,
        "backendThreadVerified":false,"accountVerified":false,"runningStateKnown":false,
        "opensProvider":false,"mutatesProject":false,"repairsBinding":false}))
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum SourceContextKind {
    #[default]
    SourceNote,
    ReferencePlan,
    DepthPrompt,
    ColorPrompt,
    TexturePrompt,
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct CallerContextAck {
    request_sha256: String,
    skill_closure_sha256s: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct CallerContextReceipt {
    format: u8,
    binding: String,
    revision: u64,
    kind: SourceContextKind,
    slot: Option<String>,
    group: Option<String>,
    request_sha256: String,
    skill_closure_sha256s: std::collections::BTreeMap<String, String>,
}
impl CallerContextReceipt {
    fn valid(&self) -> bool {
        self.format == 1 && valid_digest(&self.binding) && valid_digest(&self.request_sha256)
            && self.slot.as_ref().is_none_or(|s| s.len() <= 120)
            && self.group.as_ref().is_none_or(|s| s.len() <= 128)
            && self.skill_closure_sha256s.len() <= 24
            && self.skill_closure_sha256s.iter().all(|(k,v)| !k.is_empty() && k.len() <= 128 && valid_digest(v))
    }
}

enum ViewContext {
    Color(super::manual_view_prompts::ColorTurnContext),
    Depth(super::manual_view_prompts::DepthTurnContext),
    Texture(super::manual_view_prompts::TextureTurnContext),
}

/// Nothing here creates a session, starts a turn, or trusts a caller to acknowledge it.
pub(crate) fn source_context_status_mcp(
    root: &Path, project: &str, req: BindingStatusRequest, kind: SourceContextKind,
    slot: Option<&str>, group: Option<&str>,
) -> R<serde_json::Value> {
    source_context_status(root, project, req, kind, slot, group, Store::native().as_ref())
}


pub(crate) fn acknowledge_source_context_mcp(
    root: &Path, project: &str, req: BindingStatusRequest, kind: SourceContextKind,
    slot: Option<&str>, group: Option<&str>, ack: CallerContextAck,
) -> R<serde_json::Value> {
    source_context_access(root, project, req, kind, slot, group, Store::native().as_ref(), Some(&ack))
}

fn source_context_status(
    root: &Path, project: &str, req: BindingStatusRequest, kind: SourceContextKind,
    slot_id: Option<&str>, group_id: Option<&str>, store: Option<&Store>,
) -> R<serde_json::Value> {
    source_context_access(root, project, req, kind, slot_id, group_id, store, None)
}

fn source_context_access(
    root: &Path, project: &str, req: BindingStatusRequest, kind: SourceContextKind,
    slot_id: Option<&str>, group_id: Option<&str>, store: Option<&Store>,
    caller: Option<&CallerContextAck>,
) -> R<serde_json::Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.expected_source_sha256s.is_empty() || req.expected_source_sha256s.len() > 40
        || !req.expected_source_sha256s.iter().all(|sha| valid_digest(sha))
    {
        return Err("Use the exact current Character Source artwork SHA-256 list.".into());
    }
    let owner = Owner {
        root: root.into(), project: project.into(), card: req.character_id,
        revision: req.expected_revision, sources: req.expected_source_sha256s,
    };
    let proof = owner.live()?;
    let view = match (kind, slot_id, group_id) {
        (SourceContextKind::TexturePrompt, Some(id), Some(group)) => {
            let slot = super::slot_for(id).filter(|s| matches!(s, Slot::Texture(..)))
                .ok_or("Use one exact front or back texture-reference slot ID.")?;
            Some(ViewContext::Texture(super::manual_view_prompts::ViewPromptScope {
                root: owner.root.clone(),
                project: owner.project.clone(),
                card: owner.card.clone(),
                revision: owner.revision,
                source: owner.sources.clone(),
                texture_group: Some(group.to_owned()),
            }.texture_turn_context(slot)?))
        }
        (SourceContextKind::TexturePrompt, _, _) =>
            return Err("Supply one exact texture-reference slot ID and group ID.".into()),
        (_, _, Some(_)) => return Err("A group ID is only accepted for texture prompt context.".into()),
        (SourceContextKind::ColorPrompt | SourceContextKind::DepthPrompt, Some(id), None) => {
            let depth = matches!(kind, SourceContextKind::DepthPrompt);
            let slot = super::slot_for(id)
                .filter(|s| matches!(s, Slot::View(_, _, depth_slot) if *depth_slot == depth))
                .ok_or("Use one exact Color or Depth slot ID matching contextKind.")?;
            let scope = super::manual_view_prompts::ViewPromptScope {
                root: owner.root.clone(),
                project: owner.project.clone(),
                card: owner.card.clone(),
                revision: owner.revision,
                source: owner.sources.clone(),
                texture_group: None,
            };
            Some(if depth { ViewContext::Depth(scope.depth_turn_context(slot)?) }
                 else { ViewContext::Color(scope.color_turn_context(slot)?) })
        }
        (SourceContextKind::ColorPrompt | SourceContextKind::DepthPrompt, None, None) =>
            return Err("Supply one exact Color or Depth slot ID.".into()),
        (_, Some(_), None) => return Err("A slot ID is only accepted for prompt context.".into()),
        (_, None, None) => {
            if Route::read_owned_review_route(root, &owner.card)?.completed != 0 {
                return Err("This saved context is available only on the current Source step.".into());
            }
            None
        }
    };
    let recheck = || -> R<()> {
        match &view {
            Some(ViewContext::Depth(depth)) => depth.recheck()?,
            Some(ViewContext::Color(color)) => color.recheck()?,
            Some(ViewContext::Texture(texture)) => texture.recheck()?,
            None => {}
        }
        proof.recheck()
    };
    let (state, snapshot, acknowledgment, caller_ack, receipt_written) = match store {
        Some(store) => store.local_source_context(&proof, kind, view.as_ref(),
            slot_id, group_id, caller, &recheck)?,
        None if caller.is_some() => return Err("No saved local session context is available to acknowledge.".into()),
        None => ("metadata-store-unavailable", None, false, false, false),
    };
    if !receipt_written { recheck()?; }
    let request = snapshot.as_ref().map(|s| serde_json::json!({
        "requestSha256":s.request_sha(),"skillClosureSha256s":s.skill_hashes(),
        "expectedArtworkSha256s":owner.sources,
    }));
    Ok(serde_json::json!({
        "projectId":project,"characterId":owner.card,"workflowRevision":owner.revision,
        "stage":match &view {
            Some(ViewContext::Texture(_)) => "texture-references",
            Some(_) => "views",
            None => "source",
        },"slotId":slot_id,"groupId":group_id,
        "contextKind":kind,"status":state,"context":request,
        "acknowledgmentVerified":acknowledgment,"callerAcknowledgmentRecorded":caller_ack,
        "callerReceiptWritten":receipt_written,"startsCodex":false,"mutatesProject":false,
    }))
}

#[derive(Clone)]
pub(crate) struct Store {
    data: PathBuf,
    #[cfg(test)]
    test_home: Option<PathBuf>,
    #[cfg(test)]
    test_private_profile: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: u8,
    owner: String,
    work: String,
    profile: String,
    origin: String,
    adapter: Pin,
    account: String,
    thread: Thread,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FirstAttempt {
    identity: Header,
    note_sha256: String,
}

#[allow(dead_code)]
pub(crate) enum FirstSend {
    Bound(NoteCompletion),
    Unlinked(Option<NoteCompletion>),
}

pub(crate) enum Saved {
    Missing,
    Present,
    FirstSendPending,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intent {
    Start,
    Check,
}

struct Proof {
    owner: Owner,
    key: String,
    card_directory: String,
    route_present: bool,
    reads: projects::DeliveryReads,
}

pub(crate) struct Checked {
    proof: Proof,
    slot: PathBuf,
    work: PathBuf,
    profile: PathBuf,
    profile_is_app_owned: bool,
    previous: Option<Header>,
    exact: Header,
    idle: Idle,
    adapter: Adapter,
    _lease: File,
}

#[derive(Debug)]
pub(crate) struct SourceReply {
    pub(crate) text:String,
    pub(crate) acknowledged:bool,
    pub(crate) reference_plan:Option<R<DraftKey>>,
}

fn compare_path(path: &Path) -> R<()> {
    if projects::directory(path).map_err(|_| UNSAFE)?.as_os_str() != path.as_os_str() {
        return Err(UNSAFE.into());
    }
    Ok(())
}

fn seal_path(path: &Path, private: bool) -> R<String> {
    compare_path(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::symlink_metadata(path).map_err(|_| UNSAFE)?;
        if private && (m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0) {
            return Err(UNSAFE.into());
        }
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow production directory v1\0");
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update(m.dev().to_le_bytes());
        hash.update(m.ino().to_le_bytes());
        Ok(format!("{:x}", hash.finalize()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let id = windows_profile::capture(path, private).map_err(|_| UNSAFE)?;
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow Windows production directory v1\0");
        for unit in path.as_os_str().encode_wide() {
            hash.update(unit.to_le_bytes());
        }
        hash.update(id.volume.to_le_bytes());
        hash.update(id.id);
        Ok(format!("{:x}", hash.finalize()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = private;
        Err(
            "Stable private production folder identity is not supported on this platform yet."
                .into(),
        )
    }
}

fn private_dir(parent: &Path, part: &str, create: bool) -> R<Option<PathBuf>> {
    let path = parent.join(part);
    if projects::checked(parent, Path::new(part))
        .map_err(|_| UNSAFE)?
        .is_none()
    {
        if !create {
            return Ok(None);
        }
        compare_path(parent)?;
        #[cfg(windows)]
        let created = windows_profile::create_private(&path);
        #[cfg(not(windows))]
        let created = {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&path)
        };
        match created {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            _ => return Err(UNSAFE.into()),
        }
    }
    seal_path(&path, true)?;
    Ok(Some(path))
}

impl Owner {
    fn key(&self) -> R<String> {
        if !projects::valid_id(&self.project) || !characters::valid_id(&self.card) {
            return Err(CHANGED.into());
        }
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow character production owner v1\0");
        hash.update(seal_path(&self.root, false)?.as_bytes());
        hash.update(self.project.as_bytes());
        hash.update(self.card.as_bytes());
        Ok(format!("{:x}", hash.finalize()))
    }

    fn relative(&self) -> PathBuf {
        Path::new("characters").join(&self.card)
    }

    fn live(&self) -> R<Proof> {
        let key = self.key()?;
        let relative = self.relative();
        let folder = self.root.join(&relative);
        let card_directory = seal_path(&folder, false)?;
        let route_file = relative.join(INDEX);
        let (route_present, reads) = projects::capture_project_reads(&self.root, || {
            let (root, info) = projects::inspect_project(&self.root).map_err(|_| CHANGED)?;
            if root != self.root || info.id != self.project {
                return Err(CHANGED.into());
            }
            let catalog = projects::open_regular_member(&self.root, Path::new(characters::INDEX))
                .and_then(characters::Catalog::from_stream).map_err(|_| CHANGED)?;
            let card = catalog.get(&self.card).ok_or(CHANGED)?;
            if !card.references.iter().map(|r| r.digest()).eq(self.sources.iter().map(String::as_str)) {
                return Err(CHANGED.into());
            }
            let present = projects::checked(&self.root, &route_file).map_err(|_| CHANGED)?.is_some();
            let route = if present {
                projects::open_regular_member(&self.root, &route_file)
                    .and_then(Route::from_stream).map_err(|_| CHANGED)?
            } else { Route::default() };
            if route.revision != self.revision {
                return Err(CHANGED.into());
            }
            route.check_source(&self.sources).map_err(|_| CHANGED)?;
            let mut total = 0u64;
            for reference in &card.references {
                let file = reference.source(&folder);
                let member = file.strip_prefix(&self.root).map_err(|_| CHANGED)?;
                let src = projects::open_regular_member(&self.root, member).map_err(|_| CHANGED)?;
                let len = src.metadata().map_err(|_| CHANGED)?.len();
                total = total.checked_add(len).ok_or(CHANGED)?;
                if !(1..=MAX_SOURCE_PART).contains(&len) || total > MAX_SOURCE_TOTAL {
                    return Err("Saved character references exceed the production session verification budget.".into());
                }
                if projects::stream(src, io::sink(), len).map_err(|_| CHANGED)?.1 != reference.digest() {
                    return Err(CHANGED.into());
                }
            }
            Ok(present)
        }).map_err(|error| if error.starts_with("Saved character references") { error } else { CHANGED.into() })?;
        let proof = Proof {
            owner: self.clone(),
            key,
            card_directory,
            route_present,
            reads,
        };
        proof.recheck()?;
        Ok(proof)
    }
}

impl Proof {
    fn recheck(&self) -> R<()> {
        let folder = self.owner.relative();
        if self.owner.key().map_err(|_| CHANGED)? != self.key
            || seal_path(&self.owner.root.join(&folder), false).map_err(|_| CHANGED)?
                != self.card_directory
            || projects::checked(&self.owner.root, &folder.join(INDEX))
                .map_err(|_| CHANGED)?
                .is_some()
                != self.route_present
        {
            return Err(CHANGED.into());
        }
        self.reads
            .recheck(&self.owner.root)
            .map_err(|_| CHANGED.into())
    }

    fn origin(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow production initial source receipt v1\0");
        hash.update(self.key.as_bytes());
        hash.update(self.owner.revision.to_le_bytes());
        for sha in &self.owner.sources {
            hash.update(sha.as_bytes());
        }
        format!("{:x}", hash.finalize())
    }
}

fn read_session_file<T: serde::de::DeserializeOwned>(slot: &Path, name: &str) -> R<Option<T>> {
    if projects::checked(slot, Path::new(name)).map_err(|_| UNSAFE)?.is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    projects::open_regular_member(slot, Path::new(name)).map_err(|_| UNSAFE)?
        .take(MAX_HEADER + 1).read_to_end(&mut bytes).map_err(|_| UNSAFE)?;
    if bytes.len() as u64 > MAX_HEADER {
        return Err(UNSAFE.into());
    }
    Ok(Some(serde_json::from_slice(&bytes).map_err(|_| UNSAFE)?))
}

impl Header {
    fn valid(&self) -> bool {
        self.format == 1 && self.thread.valid() && [
            &self.owner, &self.work, &self.profile, &self.origin, &self.account,
            &self.adapter.executable_sha256, &self.adapter.executable_identity,
        ].into_iter().all(|sha| valid_digest(sha))
    }

    fn read(slot: &Path) -> R<Option<Self>> {
        let header: Option<Self> = read_session_file(slot, HEADER)?;
        if header.as_ref().is_some_and(|h| !h.valid()) { return Err(UNSAFE.into()); }
        Ok(header)
    }
}

impl FirstAttempt {
    fn read(slot: &Path) -> R<Option<Self>> {
        let receipt: Option<Self> = read_session_file(slot, FIRST_ATTEMPT)?;
        if receipt.as_ref().is_some_and(|r| !r.identity.valid() || !valid_digest(&r.note_sha256)) {
            return Err(UNSAFE.into());
        }
        Ok(receipt)
    }
}

fn normal_codex_home(user: &Path) -> R<PathBuf> {
    let user = projects::directory(user).map_err(|_| UNSAFE)?;
    let profile = user.join(".codex");
    let meta = fs::symlink_metadata(&profile).map_err(|_| {
        "The ordinary Codex .codex folder is unavailable. Connect your account using your regular CLI first."
    })?;
    if !projects::ordinary(&meta) || !meta.is_dir() {
        return Err(UNSAFE.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(UNSAFE.into());
        }
    }
    seal_path(&profile, false)?;
    Ok(profile)
}

impl Store {
    pub(crate) fn native() -> Option<Self> {
        crate::workspace::default_root()
            .and_then(|p| p.parent().map(|p| Self {
                data: p.to_owned(),
                #[cfg(test)]
                test_home: None,
                #[cfg(test)]
                test_private_profile: false,
            }))
    }

    #[cfg(test)]
    pub(crate) fn fixture(data: PathBuf) -> Self {
        Self { data, test_home: None, test_private_profile: true }
    }

    /// The app does not create, import, inspect, or reset account credentials.
    /// Only Codex reads its standard account/configuration in this existing folder.
    fn cli_home(&self, _slot: &Path, _create: bool) -> R<(PathBuf, bool)> {
        #[cfg(test)]
        {
            if self.test_private_profile {
                let profile = private_dir(_slot, "profile", _create)?.ok_or(UNSAFE)?;
                return Ok((profile, true));
            }
            if let Some(user) = &self.test_home {
                return Ok((normal_codex_home(user)?, false));
            }
        }
        let env_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let user = std::env::var_os(env_key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Cannot locate your ordinary Codex home directory.")?;
        Ok((normal_codex_home(&user)?, false))
    }

    fn slot(&self, owner: &Owner, create: bool) -> R<Option<PathBuf>> {
        if !projects::valid_id(&owner.project) || !characters::valid_id(&owner.card) {
            return Err(CHANGED.into());
        }
        match fs::symlink_metadata(&self.data) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(_) => return Err(UNSAFE.into()),
            Ok(_) => (),
        }
        #[cfg(windows)]
        let data = projects::directory(&self.data).map_err(|_| UNSAFE)?;
        #[cfg(not(windows))]
        let data = self.data.clone();
        compare_path(&data)?;
        if projects::reserved_storage(&data) {
            return Err(UNSAFE.into());
        }
        let Some(store) = private_dir(&data, STORE, create)? else {
            return Ok(None);
        };
        let Some(project) = private_dir(&store, &owner.project, create)? else {
            return Ok(None);
        };
        private_dir(&project, &owner.card, create)
    }

    /// Opening/reopening this header reads app-owned metadata only. It
    /// never starts a subprocess, makes a slot directory, or checks a login.
    pub(crate) fn saved(&self, owner: &Owner) -> R<Saved> {
        let Some(slot) = self.slot(owner, false)? else {
            return Ok(Saved::Missing);
        };
        match Header::read(&slot)? {
            None if FirstAttempt::read(&slot)?.is_some() => Ok(Saved::FirstSendPending),
            None => Ok(Saved::Missing),
            Some(header) if header.owner == owner.key()? => Ok(Saved::Present),
            Some(_) => {
                Err("The saved production session belongs to another project or character.".into())
            }
        }
    }

    fn local_binding(&self,proof:&Proof)->R<(&'static str,Option<bool>)>{
        let Some(slot)=self.slot(&proof.owner,false)? else {return Ok(("no-saved-binding",None));};
        let identity=seal_path(&slot,true)?;
        let saved=Header::read(&slot)?;
        let pending=if saved.is_none() { FirstAttempt::read(&slot)? } else { None };
        let Some(header)=saved.as_ref().or_else(||pending.as_ref().map(|attempt|&attempt.identity))
            else { return Ok(("no-saved-binding",None)); };
        if header.owner!=proof.key {
            return Err("The saved production session belongs to another project or character.".into());
        }
        let work=private_dir(&slot,"work",false)?.ok_or(UNSAFE)?;
        let (profile,app_owned)=self.cli_home(&slot,false)?;
        if seal_path(&work,true)?!=header.work || seal_path(&profile,app_owned)?!=header.profile
            || seal_path(&slot,true)?!=identity || Header::read(&slot)?.as_ref()!=saved.as_ref()
            || (pending.is_some() && FirstAttempt::read(&slot)?.as_ref()!=pending.as_ref()) {
            return Err(UNSAFE.into());
        }
        let state=if pending.is_some() { "first-send-pending-not-verified-with-provider" }
            else { "saved-binding-not-verified-with-provider" };
        Ok((state,Some(header.origin==proof.origin())))
    }

    fn local_source_context(
        &self, proof: &Proof, kind: SourceContextKind,
        view: Option<&ViewContext>, slot_id: Option<&str>, group_id: Option<&str>,
        caller: Option<&CallerContextAck>, recheck: &dyn Fn() -> R<()>,
    ) -> R<(&'static str, Option<source_context::Snapshot>, bool, bool, bool)>
    {
        let Some(slot) = self.slot(&proof.owner, false)? else {
            if caller.is_some() { return Err("No saved local session context is available to acknowledge.".into()); }
            return Ok(("no-saved-binding", None, false, false, false));
        };
        let key = seal_path(&slot, true)?;
        // Same lease as the native provider adapter, but no provider call.
        let _lease = if caller.is_some() {
            Some(projects::lease(&slot, LOCK).map_err(|_| "This production session is busy.")?)
        } else { None };
        let Some(header) = Header::read(&slot)? else {
            if caller.is_some() { return Err("No saved local session context is available to acknowledge.".into()); }
            return Ok(("no-saved-binding", None, false, false, false));
        };
        if header.owner != proof.key {
            return Err("The saved production session belongs to another project or character.".into());
        }
        let work = private_dir(&slot, "work", false)?.ok_or(UNSAFE)?;
        if seal_path(&work, true)? != header.work {
            return Err(UNSAFE.into());
        }
        let snapshot = match view {
            Some(ViewContext::Depth(depth)) => source_context::reopen_depth_context(proof, &header, &work, depth)?,
            Some(ViewContext::Color(color)) => source_context::reopen_color_context(proof, &header, &work, color)?,
            Some(ViewContext::Texture(texture)) => source_context::reopen_texture_context(proof, &header, &work, texture)?,
            None => source_context::reopen_source_context(proof, &header, &work, kind)?,
        };
        let acknowledgment = match (&snapshot, view) {
            (Some(snapshot), None) => snapshot.saved_ack_matches(proof, &slot, &header, source_context::AckScope::Source)?,
            (Some(snapshot), Some(ViewContext::Color(_))) => snapshot.saved_ack_matches(proof, &slot, &header, source_context::AckScope::Color)?,
            (Some(snapshot), Some(ViewContext::Depth(_))) => snapshot.saved_ack_matches(proof, &slot, &header, source_context::AckScope::Depth)?,
            (Some(snapshot), Some(ViewContext::Texture(_))) => snapshot.saved_ack_matches(proof, &slot, &header, source_context::AckScope::Texture)?,
            _ => false,
        };
        if seal_path(&work, true)? != header.work || seal_path(&slot, true)? != key
            || Header::read(&slot)?.as_ref() != Some(&header)
        {
            return Err(UNSAFE.into());
        }
        recheck()?;
        let Some(pack) = &snapshot else {
            if caller.is_some() { return Err("No exact saved context is available to acknowledge.".into()); }
            return Ok(("not-prepared", snapshot, acknowledgment, false, false));
        };
        let receipt = CallerContextReceipt {
            format: 1,
            binding: format!("{:x}", Sha256::digest(serde_json::to_vec(&header).map_err(|_| UNSAFE)?)),
            revision: proof.owner.revision,
            kind, slot:slot_id.map(str::to_owned), group:group_id.map(str::to_owned),
            request_sha256:pack.request_sha().to_owned(),
            skill_closure_sha256s:pack.skill_hashes().clone(),
        };
        let read = || -> R<Option<CallerContextReceipt>> {
            let old: Option<CallerContextReceipt> = read_session_file(&slot, CALLER_ACK)?;
            if old.as_ref().is_some_and(|old| !old.valid()) { return Err(UNSAFE.into()); }
            Ok(old)
        };
        let mut written = false;
        let mut recorded = read().ok().flatten().as_ref() == Some(&receipt);
        if let Some(caller) = caller {
            if !receipt.valid() || caller.request_sha256 != receipt.request_sha256
                || caller.skill_closure_sha256s != receipt.skill_closure_sha256s
            {
                return Err("The caller acknowledgment does not match the exact saved request and skill hashes.".into());
            }
            let previous = read().map_err(|_| "The saved caller acknowledgment is damaged.")?;
            recheck()?;
            if seal_path(&slot, true)? != key || seal_path(&work, true)? != header.work
                || Header::read(&slot)?.as_ref() != Some(&header)
            { return Err(UNSAFE.into()); }
            if previous.as_ref() != Some(&receipt) {
                projects::write_json(&slot, CALLER_ACK, &receipt, previous.is_none())
                    .map_err(|_| "Could not save the caller acknowledgment.")?;
                written = true;
            }
            recorded = true;
        }
        Ok(("verified-saved-context", snapshot, acknowledgment, recorded, written))
    }

    /// Called only by an explicit first Send. Remains unhooked from native
    /// UI pending recovery, display and Windows acceptance. A separate
    /// no-clobber receipt survives restart even if Codex times out.
    #[allow(dead_code)]
    pub(crate) fn send_first_note(
        &self, owner: &Owner, adapter: &Adapter, note: &str,
        cancel: &AtomicBool,
    ) -> R<FirstSend> {
        if !adapter.supported_platform() || cancel.load(Ordering::Acquire) {
            return Err("Production first send is unavailable or cancelled.".into());
        }
        let proof = owner.live()?;
        let pin = adapter.pin()?;
        let slot = self.slot(owner, true)?.ok_or(UNSAFE)?;
        let _lease = projects::lease(&slot, LOCK)
            .map_err(|_| "This production session is already being checked.")?;
        let slot_key = seal_path(&slot, true)?;
        if Header::read(&slot)?.is_some() {
            return Err("This character already has a saved session. Check that exact session.".into());
        }
        if projects::checked(&slot, Path::new(FIRST_ATTEMPT)).map_err(|_| UNSAFE)?.is_some() {
            return Err("An earlier first send may have reached Codex. It won't be repeated automatically.".into());
        }
        let work = private_dir(&slot, "work", true)?.ok_or(UNSAFE)?;
        let (profile, owned_profile) = self.cli_home(&slot, true)?;
        let work_key = seal_path(&work, true)?;
        let profile_key = seal_path(&profile, owned_profile)?;
        let recheck = || -> R<()> {
            proof.recheck()?;
            adapter.still_pinned(&pin)?;
            if seal_path(&slot, true)? != slot_key
                || seal_path(&work, true)? != work_key
                || seal_path(&profile, owned_profile)? != profile_key
                || Header::read(&slot)?.is_some()
            {
                return Err(UNSAFE.into());
            }
            Ok(())
        };

        let mut reserved = None;
        let result = adapter.send_first_note(
            &pin, &work, &profile, note, cancel,
            |account, thread| {
                recheck()?;
                if cancel.load(Ordering::Acquire) {
                    return Err("Production message cancelled.".into());
                }
                let identity = Header {
                    format: 1, owner: proof.key.clone(), work: work_key.clone(),
                    profile: profile_key.clone(), origin: proof.origin(),
                    adapter: pin.clone(), account: account.into(), thread: thread.clone(),
                };
                let receipt = FirstAttempt {
                    identity: identity.clone(),
                    note_sha256: format!("{:x}", Sha256::digest(note.trim().as_bytes())),
                };
                projects::write_json(&slot, FIRST_ATTEMPT, &receipt, true)
                    .map_err(|_| "An exact first-send receipt could not be saved. Nothing was sent.")?;
                reserved = Some(identity);
                Ok(())
            },
        )?;
        let FirstNote::Completed { thread, reply, membership } = result else {
            return Ok(FirstSend::Unlinked(None));
        };
        let Some(identity) = reserved.filter(|saved| saved.thread == thread) else {
            return Ok(FirstSend::Unlinked(Some(reply)));
        };
        let Some((durable,_))=membership else { return Ok(FirstSend::Unlinked(Some(reply))); };
        let receipt_ok=FirstAttempt::read(&slot).ok().flatten().is_some_and(|attempt|
            attempt.identity==identity && attempt.note_sha256==format!("{:x}",Sha256::digest(note.trim().as_bytes())));
        if !receipt_ok || durable.id!=thread.id || durable.tree_sha256!=thread.tree_sha256
            || cancel.load(Ordering::Acquire) || recheck().is_err()
        {
            return Ok(FirstSend::Unlinked(Some(reply)));
        }
        let mut verified=identity;
        verified.thread=durable;
        if projects::write_json(&slot,HEADER,&verified,true).is_err() {
            return Ok(FirstSend::Unlinked(Some(reply)));
        }
        Ok(FirstSend::Bound(reply))
    }

    /// Verify only. Reattach that exact account-owned thread when it is
    /// discoverable and unarchived. This does not confirm delivery of the
    /// earlier note and does not send anything.
    #[allow(dead_code)]
    pub(crate) fn recover_first_note(
        &self, owner: &Owner, adapter: &Adapter, cancel: &AtomicBool,
    ) -> R<Idle> {
        if !adapter.supported_platform() || cancel.load(Ordering::Acquire) {
            return Err("Production recovery is unavailable or cancelled.".into());
        }
        let proof = owner.live()?;
        let pin = adapter.pin()?;
        let slot = self.slot(owner, false)?.ok_or(UNSAFE)?;
        let _lease = projects::lease(&slot, LOCK)
            .map_err(|_| "This production session is already being checked.")?;
        let slot_key = seal_path(&slot, true)?;
        let receipt = FirstAttempt::read(&slot)?.ok_or("No first-send receipt is saved.")?;
        let saved = &receipt.identity;
        let work = private_dir(&slot, "work", false)?.ok_or(UNSAFE)?;
        let (profile, owned_profile) = self.cli_home(&slot, false)?;
        let recheck = || -> R<()> {
            proof.recheck()?;
            adapter.still_pinned(&pin)?;
            if cancel.load(Ordering::Acquire) || Header::read(&slot)?.is_some()
                || seal_path(&slot, true)? != slot_key || saved.owner != proof.key
                || saved.origin != proof.origin() || saved.adapter != pin
                || saved.work != seal_path(&work, true)?
                || saved.profile != seal_path(&profile, owned_profile)?
                || FirstAttempt::read(&slot)?.as_ref() != Some(&receipt)
            {
                return Err(UNSAFE.into());
            }
            Ok(())
        };
        recheck()?;
        let (durable,idle) = adapter.check_first_attempt(&pin,&work,&profile,&saved.account,&saved.thread,cancel)?;
        recheck()?;
        let mut verified=saved.clone();
        verified.thread=durable;
        projects::write_json(&slot,HEADER,&verified,true)
            .map_err(|_| "The verified production session could not be saved safely.")?;
        Ok(idle)
    }

    pub(crate) fn verify(
        &self,
        owner: &Owner,
        adapter: &Adapter,
        intent: Intent,
        cancel: &AtomicBool,
    ) -> R<Checked> {
        let create = intent == Intent::Start;
        if !adapter.supported_platform() {
            return Err("Production sessions are not supported on this platform.".into());
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Production session check cancelled.".into());
        }
        let proof = owner.live()?;
        let pin = adapter.pin()?;
        let slot = self
            .slot(owner, create)?
            .ok_or("There is no saved production session for this character.")?;
        let lease = projects::lease(&slot, LOCK)
            .map_err(|_| "This production session is already being checked.")?;
        if create && projects::checked(&slot, Path::new(FIRST_ATTEMPT)).map_err(|_| UNSAFE)?.is_some() {
            return Err("An earlier first send is recorded. Do not start a replacement session.".into());
        }
        let previous = Header::read(&slot)?;
        if create == previous.is_some() {
            return Err(if create {
                "A production session is already saved. Check that exact session."
            } else {
                "There is no saved production session for this character."
            }
            .into());
        }
        let work = private_dir(&slot, "work", create)?.ok_or(UNSAFE)?;
        let (profile,profile_is_app_owned) = self.cli_home(&slot,create)?;
        let work_key = seal_path(&work, true)?;
        let profile_key = seal_path(&profile, profile_is_app_owned)?;
        let (exact, idle) = match previous.as_ref() {
            Some(header) => {
                if header.owner != proof.key
                    || header.work != work_key
                    || header.profile != profile_key
                    || header.adapter != pin
                {
                    return Err("The saved session belongs to a different owner, profile or Codex executable.".into());
                }
                let idle = adapter.check(
                    &pin,
                    &work,
                    &profile,
                    &header.account,
                    &header.thread,
                    cancel,
                )?;
                (header.clone(), idle)
            }
            None => {
                let (account, thread, idle) = adapter.create(&pin, &work, &profile, cancel)?;
                (
                    Header {
                        format: 1,
                        owner: proof.key.clone(),
                        work: work_key,
                        profile: profile_key,
                        origin: proof.origin(),
                        adapter: pin,
                        account,
                        thread,
                    },
                    idle,
                )
            }
        };
        let checked = Checked {
            proof,
            slot,
            work,
            profile,
            profile_is_app_owned,
            previous,
            exact,
            idle,
            adapter: adapter.clone(),
            _lease: lease,
        };
        checked.recheck()?;
        Ok(checked)
    }
}

impl Checked {
    fn recheck(&self) -> R<()> {
        self.proof.recheck()?;
        self.adapter.still_pinned(&self.exact.adapter)?;
        if Header::read(&self.slot)? != self.previous
            || seal_path(&self.work, true)? != self.exact.work
            || seal_path(&self.profile, self.profile_is_app_owned)? != self.exact.profile
        {
            return Err(UNSAFE.into());
        }
        Ok(())
    }

    pub(crate) fn send_note(
        self, text:&str, cancel:&AtomicBool, may_dispatch:impl FnOnce(),
    )->R<String> {
        self.dispatch_note(text,None,&[],||Ok(()),cancel,may_dispatch).map(|result|result.reply)
    }

    pub(crate) fn send_source_note(
        self, text:&str, cancel:&AtomicBool, may_dispatch:impl FnOnce(),
    )->R<SourceReply> {
        self.send_source(text,cancel,false,may_dispatch)
    }

    pub(crate) fn draft_reference_plan(
        self, cancel:&AtomicBool, may_dispatch:impl FnOnce(),
    )->R<SourceReply> {
        let prompt=format!(
            "Draft a Character reference plan for the exact attached Source artwork and brief.              Return plain Markdown only (no code fence or preamble), using the title and nine headings below.              Distinguish visible evidence from hidden details labeled Assumption.              Do not write to the project, save or advance the stage.              Put the required Source acknowledgment on the last line after the Markdown.\n\n{}",
            crate::production::character_reference_plan::template(),
        );
        self.send_source(&prompt,cancel,true,may_dispatch)
    }

    fn send_source(
        self, text:&str, cancel:&AtomicBool,draft_plan:bool,may_dispatch:impl FnOnce(),
    )->R<SourceReply> {
        if text.trim().is_empty() || text.len()>7400 {
            return Err("Enter a Source context note of 1–7,400 bytes.".into());
        }
        let context=source_context::prepare(&self,cancel,draft_plan)?;
        let attempt=uuid::Uuid::new_v4();
        let envelope=context.note(text,attempt)?;
        let artwork=if draft_plan {context.artwork()} else {&[]};
        let result=self.dispatch_note(&envelope,Some(&context),artwork,||Ok(()),cancel,may_dispatch)?;
        if let Some(body)=result.final_text.as_deref().and_then(|reply|context.acknowledgment_body(attempt,reply)) {
            if cancel.load(Ordering::Acquire) {return Err("Source context acknowledgment cancelled.".into());}
            let reference_plan=if draft_plan {
                Some(match crate::production::character_reference_plan::validate_returned_plan(body) {
                    Ok(markdown)=>Ok(source_drafts::save(&self,&context,attempt,&result.turn_id,&markdown,cancel)?),
                    Err(error)=>{
                        context.save_ack(&self,attempt,&result.turn_id,text,source_context::AckScope::Source)?;
                        Err(error)
                    },
                })
            } else {
                context.save_ack(&self,attempt,&result.turn_id,text,source_context::AckScope::Source)?;
                None
            };
            return Ok(SourceReply{text:crate::codex_bridge::clean_text(body,crate::codex_bridge::MAX_REPLY),
                acknowledged:true,reference_plan});
        }
        let visible=result.final_text.as_deref().unwrap_or(&result.reply);
        Ok(SourceReply{text:crate::codex_bridge::clean_text(
            &visible.lines().filter(|line|!line.starts_with("AETHERFLOW_SOURCE_ACK ")).collect::<Vec<_>>().join("\n"),
            crate::codex_bridge::MAX_REPLY),acknowledged:false,reference_plan:None})
    }

    pub(crate) fn suggest_color_prompt(
        self, slot:Slot, cancel:&AtomicBool, may_dispatch:impl FnOnce(),
    )->R<String>{
        use super::manual_view_prompts::ViewPromptScope;
        let owner=&self.proof.owner;
        let scope=ViewPromptScope{root:owner.root.clone(),project:owner.project.clone(),
            card:owner.card.clone(),revision:owner.revision,source:owner.sources.clone(),texture_group:None};
        let color=scope.color_turn_context(slot)?;
        let packet=source_context::prepare_color(&self,cancel,&color)?;
        let attempt=uuid::Uuid::new_v4();
        let note=packet.color_note(slot,attempt)?;
        self.dispatch_view_prompt(&packet,&note,attempt,source_context::AckScope::Color,||color.recheck(),cancel,may_dispatch)
    }

    pub(crate) fn suggest_depth_prompt(
        self, slot: Slot, cancel: &AtomicBool, may_dispatch: impl FnOnce(),
    ) -> R<String> {
        use super::manual_view_prompts::ViewPromptScope;
        let owner = &self.proof.owner;
        let scope = ViewPromptScope{root:owner.root.clone(),project:owner.project.clone(),
            card:owner.card.clone(),revision:owner.revision,source:owner.sources.clone(),texture_group:None};
        let depth = scope.depth_turn_context(slot)?;
        let packet = source_context::prepare_depth(&self,cancel,&depth)?;
        let attempt=uuid::Uuid::new_v4();
        let note=packet.depth_note(slot,attempt)?;
        self.dispatch_view_prompt(&packet,&note,attempt,source_context::AckScope::Depth,||depth.recheck(),cancel,may_dispatch)
    }

    pub(crate) fn suggest_texture_prompt(
        self, slot: Slot, group: &str, cancel: &AtomicBool, may_dispatch: impl FnOnce(),
    ) -> R<String> {
        use super::manual_view_prompts::ViewPromptScope;
        let Slot::Texture(_, face) = slot else {
            return Err("Choose one exact texture reference slot.".into());
        };
        let owner = &self.proof.owner;
        let scope = ViewPromptScope{root:owner.root.clone(),project:owner.project.clone(),
            card:owner.card.clone(),revision:owner.revision,source:owner.sources.clone(),texture_group:Some(group.to_owned())};
        let texture = scope.texture_turn_context(slot)?;
        let packet = source_context::prepare_texture(&self,cancel,&texture)?;
        let attempt=uuid::Uuid::new_v4();
        let note=packet.texture_note(slot,group,face,attempt)?;
        self.dispatch_view_prompt(&packet,&note,attempt,source_context::AckScope::Texture,||texture.recheck(),cancel,may_dispatch)
    }

    fn dispatch_view_prompt(
        &self,packet:&source_context::Snapshot,note:&str,attempt:uuid::Uuid,
        kind:source_context::AckScope,recheck:impl Fn()->R<()>,
        cancel:&AtomicBool,may_dispatch:impl FnOnce(),
    )->R<String>{
        let marker=kind.reply_marker().ok_or("Not a supported prompt acknowledgment.")?;
        let result=self.dispatch_note(note,Some(packet),packet.artwork(),&recheck,cancel,may_dispatch)?;
        if let Some(body)=result.final_text.as_deref().and_then(|reply|packet.prompt_acknowledgment_body(kind,attempt,reply)) {
            if cancel.load(Ordering::Acquire) {return Err("Prompt context acknowledgment cancelled.".into());}
            recheck()?;
            packet.save_ack(self,attempt,&result.turn_id,note,kind)?;
            return Ok(crate::codex_bridge::clean_text(body,crate::codex_bridge::MAX_REPLY));
        }
        let visible=result.final_text.as_deref().unwrap_or(&result.reply);
        Ok(crate::codex_bridge::clean_text(&visible.lines()
            .filter(|line|!line.strip_prefix(marker).is_some_and(|rest|rest.starts_with(' ')))
            .collect::<Vec<_>>().join("\n"),crate::codex_bridge::MAX_REPLY))
    }

    fn dispatch_note(
        &self, text:&str, context:Option<&source_context::Snapshot>,artwork:&[PathBuf],
        verify_context:impl Fn()->R<()>,cancel:&AtomicBool, may_dispatch:impl FnOnce(),
    )->R<NoteCompletion> {
        self.recheck()?;
        if self.previous.is_none() {
            return Err("Check the exact saved production thread before sending.".into());
        }
        let reply=self.adapter.send_note(
            &self.exact.adapter,&self.work,&self.profile,&self.exact.account,&self.exact.thread,
            text,artwork,cancel,||{
                self.recheck()?;
                if let Some(snapshot)=context {snapshot.recheck()?;}
                verify_context()?;
                if cancel.load(Ordering::Acquire) {
                    return Err("Production message cancelled.".into());
                }
                may_dispatch();
                Ok(())
            },
        )?;
        self.recheck()?;
        if let Some(snapshot)=context {snapshot.recheck()?;}
        verify_context()?;
        Ok(reply)
    }

    pub(crate) fn dispatch(self) -> R<Idle> {
        self.recheck()?;
        if self.previous.is_none() {
            projects::write_json(&self.slot, HEADER, &self.exact, true)
                .map_err(|_| "The verified production session could not be saved safely.")?;
        }
        Ok(self.idle)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::codex_bridge::Backend;
    use std::os::unix::fs::PermissionsExt;

    fn sample() -> (tempfile::TempDir, Store, Owner, Owner) {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("private");
        fs::create_dir(&data).unwrap();
        let library = projects::Library::at(t.path().join("library"));
        let project = library.create("Same title").unwrap();
        let catalog = characters::Catalog::open(&project.root).unwrap();
        let next = catalog.create(&project.root, "Same title").unwrap();
        let a = next.selected().unwrap().id.clone();
        let next = next.create(&project.root, "Same title").unwrap();
        let b = next.selected().unwrap().id.clone();
        let source = t.path().join("reference.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([70, 90, 160, 255]))
            .save(&source)
            .unwrap();
        let next = next.import_reference(&project.root, &a, &source).unwrap();
        let next = next.import_reference(&project.root, &b, &source).unwrap();
        let owner = |card: &str| Owner {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: card.into(),
            revision: 0,
            sources: next
                .get(card)
                .unwrap()
                .references
                .iter()
                .map(|r| r.digest().to_owned())
                .collect(),
        };
        (t, Store::fixture(data), owner(&a), owner(&b))
    }

    #[test]
    #[ignore = "uses an isolated synthetic Codex metadata peer before read-only status checks"]
    fn local_session_binding_diagnostic_only_reports_scoped_saved_metadata() {
        use serde_json::{Value,json};
        let (temp,_,a,b)=sample();
        let xdg=temp.path().join("test-app-data");
        let data=xdg.join("aetherflow-native");
        fs::create_dir_all(&data).unwrap();
        let store=Store::fixture(data.clone());
        let args=|owner:&Owner|json!({"projectId":owner.project,"characterId":owner.card,
            "expectedRevision":owner.revision,"expectedSourceSha256s":owner.sources});
        let call=|owner:&Owner|binding_status(&owner.root,&owner.project,
            serde_json::from_value(args(owner)).unwrap(),Some(&store));
        assert_eq!(call(&a).unwrap()["status"],"no-saved-binding");
        assert!(!data.join(STORE).exists(),"a read cannot create private session folders");
        let executable=temp.path().join("diagnostic-test-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let prepared=store.verify(&a,&Adapter::fixture(executable.clone()),Intent::Start,&AtomicBool::new(false)).unwrap();
        let trace=prepared.profile.join("fixture-methods.log");
        let header=prepared.slot.join(HEADER);
        assert_eq!(prepared.dispatch().unwrap(),Idle::Verified);
        let saved=fs::read(&header).unwrap();
        let calls=fs::read(&trace).unwrap();
        fs::remove_file(executable).unwrap();
        let show=|owner:&Owner| -> Value {
            let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY")else{return call(owner).unwrap();};
            use std::io::Write;
            use std::process::{Command,Stdio};
            let mut child=Command::new(bin).arg("--project-mcp").arg(&owner.root)
                .env("XDG_DATA_HOME",&xdg).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let frames=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":"guided_workflow_get","arguments":{"id":owner.card}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                    "name":"guided_session_binding_get","arguments":args(owner)}}),
            ];
            let mut input=child.stdin.take().unwrap();
            for f in frames {writeln!(input,"{f}").unwrap();}
            drop(input);
            let raw=child.wait_with_output().unwrap();
            assert!(raw.status.success());
            let replies=String::from_utf8(raw.stdout).unwrap().lines()
                .map(|line|serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>();
            assert_eq!(replies.len(),3);
            let body=|i:usize|serde_json::from_str::<Value>(replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            let discovery=body(1);
            assert_eq!(discovery["data"]["localSessionBindingStatus"]["arguments"],args(owner));
            let status=body(2);
            assert_eq!(status["ok"],true,"{status}");
            status["data"].clone()
        };
        let result=show(&a);
        assert_eq!(result["status"],"saved-binding-not-verified-with-provider");
        assert_eq!(result["originMatchesCurrentRoute"],true);
        assert_eq!(result["backendThreadVerified"],false);
        assert_eq!(result["accountVerified"],false);
        assert_eq!(result["runningStateKnown"],false);
        assert_eq!(result["opensProvider"],false);
        let wire=result.to_string();
        assert!(!wire.contains("test-private-owner") && !wire.contains("sessionId") && !wire.contains("profile"));
        assert!(!wire.contains(a.root.to_string_lossy().as_ref()));
        assert_eq!(show(&b)["status"],"no-saved-binding");
        let mut route=Route::default();
        route.save(&a.root.join(a.relative())).unwrap();
        assert!(call(&a).is_err());
        let mut advanced=a.clone();advanced.revision=route.revision;
        assert_eq!(show(&advanced)["originMatchesCurrentRoute"],false);
        assert_eq!(fs::read(&trace).unwrap(),calls);
        assert_eq!(fs::read(&header).unwrap(),saved);
        let mut forged=advanced.clone();forged.sources=vec!["0".repeat(64)];
        assert!(call(&forged).is_err());
    }


    #[test]
    #[ignore = "isolated synthetic Codex peer creates only the exact local fixture binding"]
    fn pending_first_send_has_exact_local_recovery_guidance_without_provider_work() {
        use serde_json::json;
        let (temp,store,a,b)=sample();
        let executable=temp.path().join("pending-diagnostic-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let prepared=store.verify(&a,&Adapter::fixture(executable.clone()),Intent::Start,&AtomicBool::new(false)).unwrap();
        let slot=prepared.slot.clone();
        let trace=prepared.profile.join("fixture-methods.log");
        assert_eq!(prepared.dispatch().unwrap(),Idle::Verified);
        let idle=Header::read(&slot).unwrap().unwrap();
        let durable=FirstAttempt{identity:idle.clone(),note_sha256:"a".repeat(64)};
        projects::write_json(&slot,FIRST_ATTEMPT,&durable,true).unwrap();
        fs::remove_file(slot.join(HEADER)).unwrap();
        let bytes=fs::read(slot.join(FIRST_ATTEMPT)).unwrap();
        let calls=fs::read(&trace).unwrap();
        fs::remove_file(executable).unwrap();
        let call=|owner:&Owner| binding_status(&owner.root,&owner.project,
            serde_json::from_value(json!({"projectId":owner.project,"characterId":owner.card,
                "expectedRevision":owner.revision,"expectedSourceSha256s":owner.sources})).unwrap(),
            Some(&store));
        let pending=call(&a).unwrap();
        assert_eq!(pending["status"],"first-send-pending-not-verified-with-provider");
        assert_eq!(pending["nativeRecoveryAction"],"verify-first-send-in-app");
        assert_eq!(pending["firstSendPending"],true);
        assert_eq!(pending["backendThreadVerified"],false);
        assert_eq!(pending["opensProvider"],false);
        assert_eq!(pending["mutatesProject"],false);
        assert!(!pending.to_string().contains(&idle.thread.id.to_string()));
        let other=call(&b).unwrap();
        assert_eq!(other["firstSendPending"],false);
        assert!(other["nativeRecoveryAction"].is_null());
        let mut route=Route::default();
        route.save(&a.root.join(a.relative())).unwrap();
        assert!(call(&a).is_err());
        let mut advanced=a.clone();advanced.revision=route.revision;
        let stale=call(&advanced).unwrap();
        assert_eq!(stale["firstSendPending"],true);
        assert_eq!(stale["originMatchesCurrentRoute"],false);
        assert!(stale["nativeRecoveryAction"].is_null());
        assert!(!slot.join(HEADER).exists());
        assert_eq!(fs::read(slot.join(FIRST_ATTEMPT)).unwrap(),bytes);
        assert_eq!(fs::read(&trace).unwrap(),calls);
        fs::write(slot.join(FIRST_ATTEMPT),b"invalid").unwrap();
        assert!(call(&advanced).is_err());
        assert!(!slot.join(HEADER).exists());
    }

    #[test]
    fn unqualified_stock_character_session_does_not_launch_or_create_storage() {
        let (t, store, a, b) = sample();
        let executable = t.path().join("never-launch");
        let adapter = Adapter::selected(&Backend::Local(executable.clone())).unwrap();
        assert!(matches!(store.saved(&a).unwrap(), Saved::Missing));
        assert!(matches!(store.saved(&b).unwrap(), Saved::Missing));
        for intent in [Intent::Start, Intent::Check] {
            let err = store
                .verify(&a, &adapter, intent, &AtomicBool::new(false))
                .err()
                .unwrap();
            assert!(err.contains("Cannot verify the Codex executable") || err.contains("not supported on this platform"), "{err}");
        }
        assert!(!store.data.join(STORE).exists());
        assert!(!executable.exists());
    }

    #[test]
    #[ignore = "requires the certified stock CLI; uses an empty normal .codex under a disposable test home"]
    fn signed_out_stock_refuses_before_thread_allocation() {
        let path = PathBuf::from(std::env::var_os("AETHERFLOW_STOCK_CODEX").unwrap());
        let (temp,mut store,owner,_other)=sample();
        let user = temp.path().join("normal-codex-user");
        fs::create_dir(&user).unwrap();
        assert!(normal_codex_home(&user).is_err());
        let profile = user.join(".codex");
        fs::create_dir(&profile).unwrap();
        let config = profile.join("config.toml");
        let original = b"# ordinary profile fixture; app must not edit
";
        fs::write(&config, original).unwrap();
        store.test_home=Some(user);
        store.test_private_profile=false;
        let adapter=Adapter::selected(&Backend::Local(path)).unwrap();
        let err=store.verify(&owner,&adapter,Intent::Start,&AtomicBool::new(false))
            .err().expect("signed-out stock must refuse before thread allocation");
        assert!(err.contains("Sign in using your ordinary Codex CLI first"),"{err}");
        let slot=store.slot(&owner,false).unwrap().unwrap();
        assert!(!slot.join(HEADER).exists());
        assert!(!slot.join("profile").exists());
        assert!(!profile.join("auth.json").exists());
        assert!(!profile.join("sessions").exists());
        assert_eq!(fs::read(config).unwrap(), original);
        assert!(matches!(store.saved(&owner).unwrap(),Saved::Missing));
    }

    #[test]
    #[ignore = "requires /usr/bin/python3 for a separate synthetic no-network metadata peer"]
    fn exact_character_session_cold_check_never_adopts_foreign_or_unverified_state() {
        let (t, store, a, b) = sample();
        let executable = t.path().join("strict-test-peer");
        fs::write(&executable, include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = Adapter::fixture(executable.clone());
        let cancel = AtomicBool::new(false);
        let catalog_path = a.root.join(characters::INDEX);
        let original_catalog = fs::read(&catalog_path).unwrap();
        assert!(!a.root.join(a.relative()).join(INDEX).exists());
        let planned = store.verify(&a, &adapter, Intent::Start, &cancel).unwrap();
        let slot = planned.slot.clone();
        let profile = planned.profile.clone();
        let header = slot.join(HEADER);
        assert!(!header.exists());
        assert_eq!(planned.dispatch().unwrap(), Idle::Verified);
        let bytes = fs::read(&header).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("never-save@example.invalid"));
        assert!(!String::from_utf8_lossy(&bytes).contains("test-private-owner"));
        let trace = || fs::read_to_string(profile.join("fixture-methods.log")).unwrap();
        let first = trace();
        let ids: std::collections::BTreeSet<_> = first
            .lines()
            .map(|line| line.split_once(' ').unwrap().0)
            .collect();
        assert_eq!(
            ids.len(),
            2,
            "creation and cold index/read used distinct processes"
        );
        assert_eq!(first.matches("thread/start").count(), 1);
        assert_eq!(first.matches("thread/read").count(), 1);
        let cold = Store::fixture(store.data.clone());
        let new_process = Adapter::fixture(executable);
        assert!(matches!(cold.saved(&a).unwrap(), Saved::Present));
        assert!(matches!(cold.saved(&b).unwrap(), Saved::Missing));
        assert_eq!(trace(), first, "local header peek made no RPC");
        assert_eq!(
            cold.verify(&a, &new_process, Intent::Check, &cancel)
                .unwrap()
                .dispatch()
                .unwrap(),
            Idle::Verified
        );
        let denied = |needle: &str| {
            let error = cold
                .verify(&a, &new_process, Intent::Check, &cancel)
                .err()
                .unwrap();
            assert!(error.contains(needle), "{error}");
            assert_eq!(fs::read(&header).unwrap(), bytes);
        };
        let fault = profile.join("fixture-fault");
        for (case, needle) in [
            ("missing-account-id", "stable account"),
            ("other-account", "another Codex account"),
            ("missing-workspace", "stable workspace"),
            ("other-workspace", "another Codex account or workspace"),
            ("archived", "missing, archived"),
            ("active", "already active"),
            ("alias", "different or unverified"),
        ] {
            fs::write(&fault, case).unwrap();
            denied(needle);
        }
        fs::write(&fault, "not-loaded").unwrap();
        assert_eq!(
            cold.verify(&a, &new_process, Intent::Check, &cancel)
                .unwrap()
                .dispatch()
                .unwrap(),
            Idle::Unconfirmed
        );
        fs::remove_file(&fault).unwrap();
        assert!(
            cold.verify(&b, &new_process, Intent::Check, &cancel)
                .is_err()
        );
        let before_stage = cold
            .verify(&a, &new_process, Intent::Check, &cancel)
            .unwrap();
        let mut route = Route::default();
        route.save(&a.root.join(a.relative())).unwrap();
        assert!(
            before_stage.dispatch().is_err(),
            "an absent route was created after checking"
        );
        let mut advanced = a.clone();
        advanced.revision = route.revision;
        assert_eq!(
            cold.verify(&advanced, &new_process, Intent::Check, &cancel)
                .unwrap()
                .dispatch()
                .unwrap(),
            Idle::Verified
        );
        assert_eq!(fs::read(header).unwrap(), bytes);
        assert_eq!(fs::read(catalog_path).unwrap(), original_catalog);
        assert_eq!(trace().matches("thread/start").count(), 1);
        assert!(!trace().contains("turn/") && !trace().contains("thread/resume"));
    }
    #[test]
    #[ignore = "uses a synthetic fixture only; no external model or account"]
    fn first_explicit_fixture_note_uses_one_process_and_one_durable_attempt() {
        let (temp, store, bound, unlinked) = sample();
        let executable = temp.path().join("first-note-peer");
        fs::write(&executable, include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = Adapter::fixture(executable);
        let cancel = AtomicBool::new(false);
        for (owner, indexed) in [(&bound, true), (&unlinked, false)] {
            let slot = store.slot(owner, true).unwrap().unwrap();
            let profile = store.cli_home(&slot, true).unwrap().0;
            if !indexed {
                fs::write(profile.join("fixture-fault"), "archived").unwrap();
            }
            let note = "One explicit fixture note.";
            let result = store.send_first_note(owner, &adapter, note, &cancel).unwrap();
            let reply = match result {
                FirstSend::Bound(reply) if indexed => reply,
                FirstSend::Unlinked(Some(reply)) if !indexed => reply,
                _ => panic!("unexpected first-send outcome"),
            };
            assert_eq!(reply.reply, "Fixture answer.");
            assert_eq!(Header::read(&slot).unwrap().is_some(), indexed);
            let receipt = fs::read_to_string(slot.join(FIRST_ATTEMPT)).unwrap();
            assert!(!receipt.contains(note), "receipt must not store the draft text");
            let trace = profile.join("fixture-methods.log");
            let log = fs::read_to_string(&trace).unwrap();
            let started = log.lines().find(|line| line.ends_with(" thread/start")).unwrap();
            let sent = log.lines().find(|line| line.ends_with(" turn/start")).unwrap();
            assert_eq!(started.split_whitespace().next(), sent.split_whitespace().next());
            assert!(!log.contains("thread/resume"));
            let reopened = Store::fixture(store.data.clone());
            assert!(reopened.send_first_note(owner, &adapter, note, &cancel).is_err());
            assert!(reopened.verify(owner, &adapter, Intent::Start, &cancel).is_err());
            assert_eq!(fs::read_to_string(&trace).unwrap(), log, "no resend or new thread");
            if !indexed {
                assert!(matches!(reopened.saved(owner).unwrap(), Saved::FirstSendPending));
                assert!(reopened.recover_first_note(owner, &adapter, &cancel).is_err());
                fs::write(profile.join("fixture-fault"), "other-account").unwrap();
                assert!(reopened.recover_first_note(owner, &adapter, &cancel).is_err());
                assert!(Header::read(&slot).unwrap().is_none());
                fs::remove_file(profile.join("fixture-fault")).unwrap();
                assert_eq!(reopened.recover_first_note(owner, &adapter, &cancel).unwrap(), Idle::Verified);
                assert!(matches!(reopened.saved(owner).unwrap(), Saved::Present));
                let recovered_log = fs::read_to_string(trace).unwrap();
                assert_eq!(recovered_log.matches("thread/start").count(), 1);
                assert_eq!(recovered_log.matches("turn/start").count(), 1);
                assert!(!recovered_log.contains("thread/resume"));
            }
        }
    }


    #[test]
    #[ignore = "uses only an isolated synthetic CLI with no prompts"]
    fn exact_new_binding_uses_verified_durable_timestamp_without_sending() {
        for (fault,accept) in [("provisional-time",true),("split-durable-time",false),("foreign-durable-tree",false)] {
            let (temp,store,owner,_)=sample();
            let executable=temp.path().join("durable-create-peer");
            fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
            fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
            let adapter=Adapter::fixture(executable);
            let cancel=AtomicBool::new(false);
            let slot=store.slot(&owner,true).unwrap().unwrap();
            let profile=store.cli_home(&slot,true).unwrap().0;
            fs::write(profile.join("fixture-fault"),fault).unwrap();
            let proof=store.verify(&owner,&adapter,Intent::Start,&cancel);
            if accept {
                assert_eq!(proof.unwrap().dispatch().unwrap(),Idle::Verified);
                let header=Header::read(&slot).unwrap().unwrap();
                assert_eq!(header.thread.created_at,1760000001);
                assert!(store.verify(&owner,&adapter,Intent::Check,&cancel).is_ok());
                let durable=profile.join("fixture-durable.json");
                let mut changed:serde_json::Value=serde_json::from_slice(&fs::read(&durable).unwrap()).unwrap();
                changed["createdAt"]=serde_json::json!(1760000002);
                fs::write(durable,serde_json::to_vec(&changed).unwrap()).unwrap();
                assert!(store.verify(&owner,&adapter,Intent::Check,&cancel).is_err());
            } else {
                assert!(proof.is_err());
                assert!(Header::read(&slot).unwrap().is_none());
            }
            let trace=fs::read_to_string(profile.join("fixture-methods.log")).unwrap();
            assert_eq!(trace.matches("thread/start").count(),1);
            assert!(!trace.contains("thread/resume") && !trace.contains("turn/start"));
        }
    }

    #[test]
    #[ignore = "uses only an isolated synthetic CLI; no account or external prompt"]
    fn first_attempt_recovery_pins_durable_timestamp_of_same_thread_without_resend() {
        for (fault,accept) in [("provisional-archived",true),("split-durable-time",false),("foreign-durable-tree",false)] {
            let (temp,store,owner,_)=sample();
            let executable=temp.path().join("durable-first-attempt-peer");
            fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
            fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
            let adapter=Adapter::fixture(executable);
            let cancel=AtomicBool::new(false);
            let slot=store.slot(&owner,true).unwrap().unwrap();
            let profile=store.cli_home(&slot,true).unwrap().0;
            fs::write(profile.join("fixture-fault"),fault).unwrap();
            assert!(matches!(store.send_first_note(&owner,&adapter,"One explicit fixture note.",&cancel).unwrap(),
                FirstSend::Unlinked(Some(_))));
            let receipt=fs::read(slot.join(FIRST_ATTEMPT)).unwrap();
            if accept { fs::remove_file(profile.join("fixture-fault")).unwrap(); }
            let recovered=store.recover_first_note(&owner,&adapter,&cancel);
            if accept {
                assert_eq!(recovered.unwrap(),Idle::Verified);
                assert_eq!(Header::read(&slot).unwrap().unwrap().thread.created_at,1760000001);
                assert!(store.verify(&owner,&adapter,Intent::Check,&cancel).is_ok());
            } else {
                assert!(recovered.is_err());
                assert!(Header::read(&slot).unwrap().is_none());
            }
            assert_eq!(fs::read(slot.join(FIRST_ATTEMPT)).unwrap(),receipt);
            assert!(store.send_first_note(&owner,&adapter,"One explicit fixture note.",&cancel).is_err());
            let trace=fs::read_to_string(profile.join("fixture-methods.log")).unwrap();
            assert_eq!(trace.matches("thread/start").count(),1);
            assert_eq!(trace.matches("turn/start").count(),1);
            assert!(!trace.contains("thread/resume"));
        }
    }

    #[test]
    #[ignore = "uses only an isolated synthetic CLI; no account or network"]
    fn first_explicit_send_saves_durable_timestamp_without_a_repeat() {
        for (fault,accept) in [("provisional-time",true),("split-durable-time",false),("foreign-durable-tree",false)] {
            let (temp,store,owner,_)=sample();
            let executable=temp.path().join("durable-first-send-peer");
            fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
            fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
            let adapter=Adapter::fixture(executable);
            let cancel=AtomicBool::new(false);
            let slot=store.slot(&owner,true).unwrap().unwrap();
            let profile=store.cli_home(&slot,true).unwrap().0;
            fs::write(profile.join("fixture-fault"),fault).unwrap();
            let result=store.send_first_note(&owner,&adapter,"One explicit fixture note.",&cancel).unwrap();
            if accept {
                assert!(matches!(result,FirstSend::Bound(_)));
                assert_eq!(Header::read(&slot).unwrap().unwrap().thread.created_at,1760000001);
                assert!(store.verify(&owner,&adapter,Intent::Check,&cancel).is_ok());
            } else {
                assert!(matches!(result,FirstSend::Unlinked(Some(_))));
                assert!(Header::read(&slot).unwrap().is_none());
            }
            let attempt=FirstAttempt::read(&slot).unwrap().unwrap();
            assert_eq!(attempt.identity.thread.created_at,1760000000);
            assert!(store.send_first_note(&owner,&adapter,"One explicit fixture note.",&cancel).is_err());
            let trace=fs::read_to_string(profile.join("fixture-methods.log")).unwrap();
            assert_eq!(trace.matches("thread/start").count(),1);
            assert_eq!(trace.matches("turn/start").count(),1);
            assert!(!trace.contains("thread/resume"));
        }
    }
    #[test]
    #[ignore = "runs only a synthetic read-only production chat fixture in isolated subprocesses"]
    fn explicit_fixture_note_uses_only_the_same_verified_cold_production_thread() {
        let (t, store, a, b)=sample();
        let executable=t.path().join("strict-note-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable.clone());
        let cancel=AtomicBool::new(false);
        let planned=store.verify(&a,&adapter,Intent::Start,&cancel).unwrap();
        let trace=planned.profile.join("fixture-methods.log");
        let fault=planned.profile.join("fixture-fault");
        let header=planned.slot.join(HEADER);
        assert_eq!(planned.dispatch().unwrap(),Idle::Verified);
        let saved=fs::read(&header).unwrap();
        let catalog=fs::read(a.root.join(characters::INDEX)).unwrap();
        let count=|method:&str|fs::read_to_string(&trace).unwrap().matches(method).count();
        assert_eq!(count("turn/start"),0);
        let cold=Store::fixture(store.data.clone());
        let next=Adapter::fixture(executable);
        assert!(cold.verify(&b,&next,Intent::Check,&cancel).is_err());
        let check=||cold.verify(&a,&next,Intent::Check,&cancel).unwrap();
        for fault_case in ["not-loaded","foreign-on-resume","sibling-on-resume","wrong-provider","wide-sandbox","workspace-on-resume"] {
            fs::write(&fault,fault_case).unwrap();
            let checked=check();
            let previous_trace=fs::read_to_string(&trace).unwrap();
            assert!(checked.send_note("One explicit fixture note.",&cancel,
                ||panic!("unexpected dispatch in {fault_case}")).is_err());
            let next_trace=fs::read_to_string(&trace).unwrap();
            let methods:Vec<_>=next_trace.strip_prefix(&previous_trace).unwrap().lines()
                .map(|line|line.split_whitespace().last().unwrap()).collect();
            let after=methods.iter().position(|m|*m=="thread/resume").unwrap();
            let expected:&[&str]=if fault_case=="workspace-on-resume" { &["account/read"] } else { &[] };
            assert_eq!(&methods[after+1..],expected,"{fault_case}: {methods:?}");
            assert_eq!(count("turn/start"),0);
            assert_eq!(count("thread/start"),1);
            assert_eq!(fs::read(&header).unwrap(),saved);
        }
        fs::remove_file(&fault).unwrap();
        let stale=check();
        let folder=a.root.join(a.relative());
        let mut changed=Route::default();
        changed.save(&folder).unwrap();
        assert!(stale.send_note("One explicit fixture note.",&cancel,||()).is_err());
        assert_eq!(count("turn/start"),0,"a changed route cannot dispatch an old checked note");
        fs::remove_file(folder.join(INDEX)).unwrap();
        fs::write(&fault,"cold-resume").unwrap();
        assert_eq!(check().send_note("One explicit fixture note.",&cancel,||()).unwrap(),"Fixture answer.");
        assert_eq!(count("turn/start"),1);
        assert_eq!(count("thread/start"),1);
        assert_eq!(fs::read(&header).unwrap(),saved);
        assert_eq!(fs::read(a.root.join(characters::INDEX)).unwrap(),catalog);
        assert!(!a.root.join(a.relative()).join(INDEX).exists());
    }

    #[test]
    #[ignore = "uses a separate strict no-network App Server for the native Source request"]
    fn current_source_context_snapshots_selected_skills_and_refuses_same_size_tampering() {
        let (t,store,a,b)=sample();
        let executable=t.path().join("source-context-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable);
        let cancel=AtomicBool::new(false);
        let checked=store.verify(&a,&adapter,Intent::Start,&cancel).unwrap();
        let work=checked.work.clone();
        let fault=checked.profile.join("fixture-fault");
        let trace=checked.profile.join("fixture-methods.log");
        let header=checked.slot.join(HEADER);
        checked.dispatch().unwrap();
        let saved=fs::read(&header).unwrap();
        let catalog=fs::read(a.root.join(characters::INDEX)).unwrap();
        let check=||store.verify(&a,&adapter,Intent::Check,&cancel).unwrap();
        let count=|method:&str|fs::read_to_string(&trace).unwrap().matches(method).count();
        let get_packs=||fs::read_dir(&work).unwrap().map(|e|e.unwrap().path())
            .filter(|p|p.file_name().unwrap().to_string_lossy().starts_with("source-context-"))
            .collect::<Vec<_>>();
        let mut sent=false;
        assert!(get_packs().is_empty());
        let answer=check().send_source_note("One Source context note.",&cancel,||sent=true).unwrap();
        assert_eq!(answer.text,"Fixture answer.");
        assert!(answer.acknowledged);
        assert!(sent);
        let folder=get_packs().pop().unwrap();
        assert_eq!(get_packs(),vec![folder.clone()]);
        let request=fs::read(folder.join("request.json")).unwrap();
        let body:serde_json::Value=serde_json::from_slice(&request).unwrap();
        assert_eq!(body["characterId"],a.card);
        assert_ne!(body["characterId"],b.card);
        assert_eq!(body["expectedArtworkSha256s"],serde_json::json!(a.sources));
        assert_eq!(body["stage"],"source");
        assert_eq!(body["skills"].as_object().unwrap().len(),2);
        let skill=folder.join("skills/aetherflow-reference-planning/SKILL.md");
        let original=fs::read(&skill).unwrap();
        assert!(check().send_source_note("One Source context note.",&cancel,||()).unwrap().acknowledged);
        assert_eq!(get_packs(),vec![folder.clone()]);
        assert_eq!(count("turn/start"),2);

        fs::write(&fault,"tamper-source-context-on-resume").unwrap();
        assert!(check().send_source_note("One Source context note.",&cancel,||panic!("dispatched tampered context")).is_err());
        assert_eq!(count("turn/start"),2);
        fs::remove_file(&fault).unwrap();
        assert_ne!(fs::read(&skill).unwrap(),original);
        assert_eq!(fs::metadata(&skill).unwrap().len(),original.len() as u64);
        assert!(check().send_source_note("One Source context note.",&cancel,||panic!("reused tampered context")).is_err());
        assert_eq!(count("turn/start"),2);
        assert_ne!(fs::read(&skill).unwrap(),original,"do not overwrite existing damaged context");
        assert_eq!(fs::read(folder.join("request.json")).unwrap(),request);
        assert_eq!(fs::read(&header).unwrap(),saved);
        assert_eq!(fs::read(a.root.join(characters::INDEX)).unwrap(),catalog);
        assert!(!a.root.join(a.relative()).join(INDEX).exists());
        let dir=a.root.join(a.relative());
        let advanced=Route::default().advance(&dir,&a.sources).unwrap();
        assert_eq!(advanced.completed,1);
        let later=Owner{revision:advanced.revision,..a.clone()};
        let checked=store.verify(&later,&adapter,Intent::Check,&cancel).unwrap();
        let err=checked.send_source_note("One Source context note.",&cancel,||panic!("sent Source from Views")).unwrap_err();
        assert!(err.contains("current Source artwork"),"{err}");
        assert_eq!(get_packs(),vec![folder]);
        assert_eq!(count("turn/start"),2);
    }

    #[test]
    #[ignore = "uses a separate strict no-network App Server for the native Source acknowledgment"]
    fn source_ack_distinguishes_same_request_sends_and_failed_matching_turns() {
        let (t,store,a,_)=sample();
        let executable=t.path().join("source-ack-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable);
        let cancel=AtomicBool::new(false);
        let context = || source_context_status(&a.root, &a.project, BindingStatusRequest {
            project_id:a.project.clone(), character_id:a.card.clone(),
            expected_revision:a.revision, expected_source_sha256s:a.sources.clone(),
        }, SourceContextKind::SourceNote, None, None, Some(&store));
        assert_eq!(context().unwrap()["status"],"no-saved-binding");
        let first=store.verify(&a,&adapter,Intent::Start,&cancel).unwrap();
        let slot=first.slot.clone();
        let fault=first.profile.join("fixture-fault");
        let trace=first.profile.join("fixture-methods.log");
        let work = first.work.clone();
        first.dispatch().unwrap();
        assert_eq!(context().unwrap()["status"],"not-prepared");
        let header=fs::read(slot.join(HEADER)).unwrap();
        let catalog=fs::read(a.root.join(characters::INDEX)).unwrap();
        let receipts=||{
            let mut rows:Vec<serde_json::Value>=fs::read_dir(&slot).unwrap().filter_map(|entry|{
                let p=entry.unwrap().path();
                p.file_name().unwrap().to_string_lossy().starts_with("source-ack-")
                    .then(||serde_json::from_slice(&fs::read(p).unwrap()).unwrap())
            }).collect();
            rows.sort_by(|a,b|a["turnId"].as_str().cmp(&b["turnId"].as_str()));
            rows
        };
        let send=|note|store.verify(&a,&adapter,Intent::Check,&cancel).unwrap()
            .send_source_note(note,&cancel,||());
        assert!(send("One Source context note A.").unwrap().acknowledged);
        let initial=receipts();
        assert_eq!(initial.len(),1);
        let methods = fs::read(&trace).unwrap();
        let checked = context().unwrap();
        assert_eq!(checked["status"],"verified-saved-context");
        assert_eq!(checked["context"]["requestSha256"],initial[0]["requestSha256"]);
        assert_eq!(checked["context"]["skillClosureSha256s"],initial[0]["skillHashes"]);
        assert_eq!(checked["acknowledgmentVerified"],true);
        let ack_file = slot.join(format!("source-ack-{}.json",initial[0]["attemptId"].as_str().unwrap()));
        let receipt = fs::read(&ack_file).unwrap();
        let mut wrong = initial[0].clone();
        for (key, replacement) in [
            ("bindingSha256",serde_json::json!("a".repeat(64))),
            ("requestSha256",serde_json::json!("b".repeat(64))),
            ("workflowRevision",serde_json::json!(a.revision + 1)),
            ("threadId",serde_json::json!(uuid::Uuid::new_v4())),
        ] {
            wrong[key]=replacement;
            let bytes=serde_json::to_vec(&wrong).unwrap();
            fs::write(&ack_file,&bytes).unwrap();
            let mismatch=context().unwrap();
            assert_eq!(mismatch["status"],"verified-saved-context");
            assert_eq!(mismatch["acknowledgmentVerified"],false,"{key}");
            assert_eq!(fs::read(&ack_file).unwrap(),bytes);
            wrong=initial[0].clone();
        }
        fs::write(&ack_file,b"not a receipt").unwrap();
        assert!(context().unwrap_err().contains("acknowledgment receipt"));
        assert_eq!(fs::read(&ack_file).unwrap(),b"not a receipt");
        fs::write(&ack_file,&receipt).unwrap();
        assert_eq!(context().unwrap(),checked);
        for private in ["threadId","turnId","bindingSha256","account","profile","requestFile"] {
            assert!(!checked.to_string().contains(private));
        }
        let request_file = work.join(format!("source-context-{}/request.json",
            initial[0]["requestSha256"].as_str().unwrap()));
        let staged = fs::read(&request_file).unwrap();
        let mut damaged = staged.clone();
        damaged[0] ^= 0x40;
        fs::write(&request_file, &damaged).unwrap();
        assert!(context().unwrap_err().contains("context or its files changed"));
        assert_eq!(fs::read(&request_file).unwrap(), damaged);
        fs::write(&request_file, &staged).unwrap();
        assert_eq!(context().unwrap(),checked);
        let caller = |ack: &CallerContextAck| source_context_access(&a.root, &a.project, BindingStatusRequest {
            project_id:a.project.clone(), character_id:a.card.clone(),
            expected_revision:a.revision, expected_source_sha256s:a.sources.clone(),
        }, SourceContextKind::SourceNote, None, None, Some(&store), Some(ack));
        let caller_file=slot.join(CALLER_ACK);
        let mut pin: CallerContextAck=serde_json::from_value(serde_json::json!({
            "requestSha256":checked["context"]["requestSha256"],
            "skillClosureSha256s":checked["context"]["skillClosureSha256s"],
        })).unwrap();
        let original_pin=pin.request_sha256.clone();
        pin.request_sha256="0".repeat(64);
        assert!(caller(&pin).unwrap_err().contains("exact saved request"));
        assert!(!caller_file.exists());
        pin.request_sha256=original_pin;
        let mut not_this_turn=initial[0].clone();
        not_this_turn["requestSha256"]=serde_json::json!("f".repeat(64));
        let not_this_turn = serde_json::to_vec(&not_this_turn).unwrap();
        fs::write(&ack_file,&not_this_turn).unwrap();
        let result=caller(&pin).unwrap();
        assert_eq!(result["callerAcknowledgmentRecorded"],true);
        assert_eq!(result["callerReceiptWritten"],true);
        assert_eq!(result["acknowledgmentVerified"],false);
        assert_eq!(fs::read(&ack_file).unwrap(),not_this_turn);
        let saved_caller=fs::read(&caller_file).unwrap();
        assert_eq!(caller(&pin).unwrap()["callerReceiptWritten"],false);
        assert_eq!(fs::read(&caller_file).unwrap(),saved_caller);
        assert_eq!(context().unwrap()["callerAcknowledgmentRecorded"],true);
        fs::write(&caller_file,b"damaged caller receipt").unwrap();
        assert_eq!(context().unwrap()["callerAcknowledgmentRecorded"],false);
        assert!(caller(&pin).unwrap_err().contains("caller acknowledgment is damaged"));
        assert_eq!(fs::read(&caller_file).unwrap(),b"damaged caller receipt");
        fs::remove_file(caller_file).unwrap();
        fs::write(&ack_file,&receipt).unwrap();
        assert_eq!(context().unwrap(),checked);
        assert_eq!(fs::read(&trace).unwrap(),methods,"reading local context must not start Codex");
        for case in ["prior-source-turn","wrong-current-attempt","duplicate-current-final","failed-source-turn","interrupted-source-turn"] {
            fs::write(&fault,case).unwrap();
            let result=send("One Source context note B.");
            if case.ends_with("source-turn") && case!="prior-source-turn" {
                assert!(result.unwrap_err().contains(if case.starts_with("failed") {"failed"} else {"interrupted"}));
            } else {
                assert!(!result.unwrap().acknowledged,"{case} incorrectly registered a receipt");
            }
            assert_eq!(receipts(),initial,"{case} mutated a receipt");
        }
        fs::remove_file(&fault).unwrap();
        let answer=send("One Source context note B.").unwrap();
        assert!(answer.acknowledged);
        assert_eq!(answer.text,"Fixture answer.");
        let now=receipts();
        assert_eq!(now.len(),2);
        assert_eq!(now[0]["requestSha256"],now[1]["requestSha256"]);
        assert_eq!(now[0]["threadId"],now[1]["threadId"]);
        assert_eq!(now[0]["skillHashes"],now[1]["skillHashes"]);
        assert_ne!(now[0]["attemptId"],now[1]["attemptId"]);
        assert_ne!(now[0]["turnId"],now[1]["turnId"]);
        assert_ne!(now[0]["noteSha256"],now[1]["noteSha256"]);
        assert_eq!(fs::read_to_string(&trace).unwrap().matches("turn/start").count(),7,
                   "no failures or ambiguous replies automatically retry");
        assert_eq!(fs::read(slot.join(HEADER)).unwrap(),header);
        assert_eq!(fs::read(a.root.join(characters::INDEX)).unwrap(),catalog);
        assert!(!a.root.join(a.relative()).join(INDEX).exists());
        // A real saved native completion from the isolated peer admits an
        // exact-repeat plan. Neither getting this plan nor reading a caller
        // receipt dispatches anything, and a caller receipt alone is not proof.
        let evaluate = |scope| {
            let verified=store.verify(&a,&adapter,Intent::Check,&cancel).unwrap();
            let pack=source_context::reopen_source_context(&verified.proof,&verified.exact,
                &verified.work,SourceContextKind::SourceNote).unwrap().unwrap();
            pack.plan_same_context_delta(&pack,&verified,scope)
        };
        assert_eq!(evaluate(source_context::AckScope::Source),source_context::ContinuationPlan::Delta {
            changed_files:vec!["request.json".into()],removed_files:vec![],
            changed_skills:vec![],removed_skills:vec![],
        });
        assert_eq!(evaluate(source_context::AckScope::Color),source_context::ContinuationPlan::Full);
        let evidence=now.iter().map(|row| {
            let path=slot.join(format!("source-ack-{}.json",row["attemptId"].as_str().unwrap()));
            let bytes=fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            (path,bytes)
        }).collect::<Vec<_>>();
        assert_eq!(caller(&pin).unwrap()["acknowledgmentVerified"],false);
        assert_eq!(caller(&pin).unwrap()["callerAcknowledgmentRecorded"],true);
        assert_eq!(evaluate(source_context::AckScope::Source),source_context::ContinuationPlan::Full);
        for (path,bytes) in evidence { fs::write(path,bytes).unwrap(); }
        assert_eq!(fs::read_to_string(&trace).unwrap().matches("turn/start").count(),7);

        // Both manifests are built by the native packet planner and sealed on
        // disk. A different real input must not masquerade as exact reuse.
        let previous=store.verify(&a,&adapter,Intent::Check,&cancel).unwrap();
        let old_pack=source_context::reopen_source_context(&previous.proof,&previous.exact,
            &previous.work,SourceContextKind::SourceNote).unwrap().unwrap();
        let thread=previous.exact.thread.id;
        drop(previous);
        let added=t.path().join("real-new-source-artwork.png");
        image::RgbaImage::from_pixel(8,8,image::Rgba([218,40,103,255])).save(&added).unwrap();
        let cat=characters::Catalog::open(&a.root).unwrap().import_reference(&a.root,&a.card,&added).unwrap();
        let current=Owner {sources:cat.get(&a.card).unwrap().references.iter()
            .map(|r|r.digest().to_owned()).collect(),..a.clone()};
        let current=store.verify(&current,&adapter,Intent::Check,&cancel).unwrap();
        assert_eq!(current.exact.thread.id,thread);
        let new_pack=source_context::prepare(&current,&cancel,false).unwrap();
        assert_ne!(old_pack.request_sha(),new_pack.request_sha());
        assert_eq!(old_pack.artwork().len(),1);
        assert_eq!(new_pack.artwork().len(),2);
        assert_eq!(new_pack.plan_same_context_delta(&old_pack,&current,source_context::AckScope::Source),
            source_context::ContinuationPlan::Full);
        assert_eq!(fs::read_to_string(&trace).unwrap().matches("turn/start").count(),7);


    }

    #[test]
    #[ignore = "uses a separate strict no-network App Server for the native reference plan draft"]
    fn source_reference_plan_reply_is_reviewable_but_never_saved_or_advanced_by_codex() {
        use crate::production::character_reference_plan::SourceScope;
        let (t,store,a,b)=sample();
        let executable=t.path().join("reference-plan-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable);
        let cancel=AtomicBool::new(false);
        let started=store.verify(&a,&adapter,Intent::Start,&cancel).unwrap();
        let fault=started.profile.join("fixture-fault");
        let trace=started.profile.join("fixture-methods.log");
        let work=started.work.clone();
        let slot=started.slot.clone();
        started.dispatch().unwrap();
        let owned=characters::Catalog::open(&a.root).unwrap().get(&a.card).unwrap().clone();
        let apply_scope=|revision|SourceScope::new(&a.root,&a.project,&owned,revision).unwrap();
        let count=||fs::read_to_string(&trace).unwrap().matches("turn/start").count();
        let disabled=store.verify(&a,&adapter,Intent::Check,&cancel).unwrap()
            .draft_reference_plan(&cancel,||panic!("dispatched a disabled reference plan")).unwrap_err();
        assert!(disabled.contains("Enable the reference plan"));
        assert_eq!(count(),0);
        let enabled=apply_scope(a.revision).set_enabled(true,||true).unwrap();
        let active=Owner{revision:enabled.revision,..a.clone()};
        let scope=apply_scope(active.revision);
        let directory=a.root.join(a.relative());
        let index=directory.join(INDEX);
        let original=fs::read(&index).unwrap();
        let approved_catalog=fs::read(a.root.join(characters::INDEX)).unwrap();
        let check=||store.verify(&active,&adapter,Intent::Check,&cancel).unwrap();
        let status=|kind| source_context_status(&active.root,&active.project,BindingStatusRequest{
            project_id:active.project.clone(),character_id:active.card.clone(),
            expected_revision:active.revision,expected_source_sha256s:active.sources.clone(),
        },kind,None,None,Some(&store));
        assert_eq!(status(SourceContextKind::ReferencePlan).unwrap()["status"],"not-prepared");
        assert_eq!(enabled.character_plan_versions(),0);

        fs::write(&fault,"invalid-reference-plan").unwrap();
        let invalid=check().draft_reference_plan(&cancel,||()).unwrap();
        assert!(invalid.acknowledged);
        assert!(invalid.reference_plan.unwrap().is_err());
        assert_eq!(fs::read(&index).unwrap(),original);
        fs::remove_file(&fault).unwrap();
        let valid=check().draft_reference_plan(&cancel,||()).unwrap();
        assert!(valid.acknowledged);
        let key=valid.reference_plan.unwrap().unwrap();
        let before_read=fs::read(&trace).unwrap();
        let saved=status(SourceContextKind::ReferencePlan).unwrap();
        assert_eq!(saved["contextKind"],"reference-plan");
        assert_eq!(saved["status"],"verified-saved-context");
        assert_eq!(saved["acknowledgmentVerified"],true);
        assert!(status(SourceContextKind::SourceNote).unwrap_err().contains("Save a current reference plan"));
        assert_eq!(fs::read(&trace).unwrap(),before_read);
        let cold=Store::fixture(store.data.clone());
        assert_eq!(cold.list_source_drafts(&active).unwrap(),vec![key.clone()]);
        let markdown=cold.open_source_draft(&active,&key).unwrap();
        assert!(markdown.contains("## Validation landmarks"));
        let (draft,old)=scope.review_returned(&markdown).unwrap();
        assert_eq!(draft,markdown);
        assert_ne!(draft,old);
        assert_eq!(fs::read(&index).unwrap(),original);
        assert_eq!(fs::read(a.root.join(characters::INDEX)).unwrap(),approved_catalog);
        assert!(!directory.join("production-files").exists());
        assert_eq!(count(),2);
        let packs:Vec<_>=fs::read_dir(work).unwrap().map(|e|e.unwrap().path())
            .filter(|p|p.file_name().unwrap().to_string_lossy().starts_with("source-context-")).collect();
        assert_eq!(packs.len(),1,"same reference plan request should reuse sealed evidence");
        assert!(fs::read_dir(&slot).unwrap().any(|e|e.unwrap().file_name().to_string_lossy().starts_with("source-ack-")));

        assert!(cold.open_source_draft(&b,&key).is_err(),"an unrelated Character cannot open the result");
        let wrong=DraftKey{attempt:uuid::Uuid::new_v4(),sha256:key.sha256.clone()};
        assert!(cold.open_source_draft(&active,&wrong).is_err(),"there is no latest fallback");
        let modified=DraftKey{attempt:key.attempt,sha256:"0".repeat(64)};
        assert!(cold.open_source_draft(&active,&modified).is_err());
        let record=slot.join(format!("source-draft-{}.json",key.attempt));
        let raw=fs::read(&record).unwrap();
        let mut row:serde_json::Value=serde_json::from_slice(&raw).unwrap();
        row["markdown"]=serde_json::json!(markdown.replace("indigo","orange"));
        fs::write(&record,serde_json::to_vec_pretty(&row).unwrap()).unwrap();
        assert!(cold.open_source_draft(&active,&key).is_err());
        assert!(cold.list_source_drafts(&active).is_err());
        fs::write(&record,&raw).unwrap();
        let skill=packs[0].join("skills/aetherflow-reference-planning/SKILL.md");
        let source_skill=fs::read(&skill).unwrap();
        let mut bad=source_skill.clone();
        bad[0]^=1;
        fs::write(&skill,&bad).unwrap();
        assert!(cold.open_source_draft(&active,&key).is_err(),"a damaged request is not recoverable");
        fs::write(&skill,&source_skill).unwrap();
        assert_eq!(cold.open_source_draft(&active,&key).unwrap(),markdown);
        assert_eq!(fs::read(&index).unwrap(),original);
        assert_eq!(count(),2,"recovering or reviewing a draft never calls Codex");

        let mut wrong_source=active.clone();
        wrong_source.sources=vec!["f".repeat(64)];
        assert!(cold.open_source_draft(&wrong_source,&key).is_err());
        fs::write(&fault,"second-valid-reference-plan").unwrap();
        let other=check().draft_reference_plan(&cancel,||()).unwrap().reference_plan.unwrap().unwrap();
        fs::remove_file(&fault).unwrap();
        assert_ne!(other.attempt,key.attempt);
        let trace_before_restore=fs::read(&trace).unwrap();
        let reopened=Store::fixture(store.data.clone());
        let keys=reopened.list_source_drafts(&active).unwrap();
        assert_eq!(keys.len(),2);
        assert!(keys.contains(&key)&&keys.contains(&other));
        assert_eq!(reopened.open_source_draft(&active,&key).unwrap(),markdown);
        assert!(reopened.open_source_draft(&active,&other).unwrap().contains("second returned note"));
        assert_eq!(fs::read(&trace).unwrap(),trace_before_restore);
        assert_eq!(fs::read(&index).unwrap(),original);

        let saved=scope.save(&draft,||true).unwrap();
        assert_eq!(saved.completed,0,"manual Save does not advance");
        assert_eq!(saved.character_plan_versions(),1);
        assert!(scope.review_returned(&markdown).is_err(),"past revision cannot reopen as current");
        let current=Owner{revision:saved.revision,..active.clone()};
        assert!(reopened.list_source_drafts(&current).unwrap().is_empty());
        assert!(reopened.open_source_draft(&current,&key).is_err());
        let next=apply_scope(saved.revision).advance(&saved).unwrap();
        assert_eq!(next.completed,1,"only the manual Continue advances");
    }

    #[test]
    #[ignore = "uses a separate strict no-network App Server for the native Color context"]
    fn exact_color_note_carries_one_empty_slot_and_never_adopts_an_image_or_sibling() {
        use crate::production::{Face,HeadHairMode,Part,manual_view_prompts::ViewPromptScope};
        let (temp,store,a,_)=sample();
        let executable=temp.path().join("color-context-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable);
        let cancel=AtomicBool::new(false);
        let began=store.verify(&a,&adapter,Intent::Start,&cancel).unwrap();
        let trace=began.profile.join("fixture-methods.log");
        let fault=began.profile.join("fixture-fault");
        let work=began.work.clone();
        let binding=began.slot.join(HEADER);
        began.dispatch().unwrap();
        let dir=a.root.join(a.relative());
        let index=dir.join(INDEX);
        let mut route=Route::default().advance(&dir,&a.sources).unwrap();
        let front=Slot::View(Part::Head,Face::Front,false);
        let other=Slot::View(Part::Body,Face::Front,false);
        let target=Slot::View(Part::Head,Face::Left,false);
        for (i,slot) in [front,other].into_iter().enumerate() {
            let path=temp.path().join(format!("color-{i}.png"));
            image::RgbaImage::from_pixel(8,8,image::Rgba([70+i as u8,4,36,255])).save(&path).unwrap();
            route=route.ingest(&dir,slot,&path).unwrap();
        }
        let view=|revision|ViewPromptScope{root:a.root.clone(),project:a.project.clone(),card:a.card.clone(),
            revision,source:a.sources.clone(),texture_group:None};
        route=view(route.revision).save_head_hair_mode(&route,HeadHairMode::Simplified).unwrap();
        let scope=view(route.revision);
        let row=scope.edit_target(target).unwrap();
        route=scope.save_edit(&row,"Original saved head color prompt with a clear left profile.").unwrap();
        let owner=Owner{revision:route.revision,..a.clone()};
        let check=||store.verify(&owner,&adapter,Intent::Check,&cancel).unwrap();
        let count=||fs::read_to_string(&trace).unwrap().matches("turn/start").count();
        let original=fs::read(&index).unwrap();
        let original_binding=fs::read(&binding).unwrap();
        let status=|slot| source_context_status(&owner.root,&owner.project,BindingStatusRequest{
            project_id:owner.project.clone(),character_id:owner.card.clone(),
            expected_revision:owner.revision,expected_source_sha256s:owner.sources.clone(),
        },SourceContextKind::ColorPrompt,Some(slot),None,Some(&store));
        assert_eq!(status("reference-head-left").unwrap()["status"],"not-prepared");
        assert!(status("reference-head-front").is_err());
        assert!(status("depth-head-left").is_err());

        for wrong in [front,other,Slot::View(Part::Head,Face::Left,true),Slot::Mesh(Part::Head,false)] {
            assert!(check().suggest_color_prompt(wrong,&cancel,||panic!("wrong slot dispatched")).is_err());
        }
        assert_eq!(count(),0);
        fs::write(&fault,"wrong-color-context-ack").unwrap();
        let missing=check().suggest_color_prompt(target,&cancel,||()).unwrap();
        assert_eq!(missing,"Clean left-profile view of the head, matching the saved design and palette.");
        assert_eq!(status("reference-head-left").unwrap()["acknowledgmentVerified"],false);
        fs::remove_file(&fault).unwrap();
        let reply=check().suggest_color_prompt(target,&cancel,||()).unwrap();
        assert_eq!(reply,"Clean left-profile view of the head, matching the saved design and palette.");
        assert_eq!(count(),2);
        let context=fs::read_dir(&work).unwrap().map(|e|e.unwrap().path())
            .find(|p|p.file_name().unwrap().to_string_lossy().starts_with("color-context-")).unwrap();
        let request=fs::read(context.join("request.json")).unwrap();
        let manifest:serde_json::Value=serde_json::from_slice(&request).unwrap();
        assert_eq!(manifest["target"]["references"][1]["sha256"],route.get(front).unwrap().sha256);
        assert_ne!(manifest["target"]["references"][1]["sha256"],route.get(other).unwrap().sha256);
        assert_eq!(manifest["target"]["slotId"],target.key());
        let before_read=fs::read(&trace).unwrap();
        let saved=status("reference-head-left").unwrap();
        assert_eq!(saved["contextKind"],"color-prompt");
        assert_eq!(saved["status"],"verified-saved-context");
        assert_eq!(saved["slotId"],"reference-head-left");
        assert_eq!(saved["context"]["requestSha256"],format!("{:x}",Sha256::digest(&request)));
        assert_eq!(saved["acknowledgmentVerified"],true);
        assert_eq!(status("reference-head-right").unwrap()["status"],"not-prepared");
        assert_eq!(status("reference-head-right").unwrap()["acknowledgmentVerified"],false);
        let caller = |slot| source_context_access(&owner.root,&owner.project,BindingStatusRequest {
            project_id:owner.project.clone(),character_id:owner.card.clone(),
            expected_revision:owner.revision,expected_source_sha256s:owner.sources.clone(),
        },SourceContextKind::ColorPrompt,Some(slot),None,Some(&store),Some(&CallerContextAck{
            request_sha256:saved["context"]["requestSha256"].as_str().unwrap().to_owned(),
            skill_closure_sha256s:serde_json::from_value(saved["context"]["skillClosureSha256s"].clone()).unwrap(),
        }));
        assert!(caller("reference-head-right").is_err());
        assert!(!binding.parent().unwrap().join(CALLER_ACK).exists());
        assert_eq!(caller("reference-head-left").unwrap()["callerReceiptWritten"],true);
        assert_eq!(status("reference-head-left").unwrap()["callerAcknowledgmentRecorded"],true);
        assert_eq!(status("reference-head-right").unwrap()["callerAcknowledgmentRecorded"],false);

        assert_eq!(fs::read(&trace).unwrap(),before_read);
        assert_eq!(fs::read(&index).unwrap(),original);
        assert_eq!(fs::read(&binding).unwrap(),original_binding);
        let receipt=fs::read_dir(binding.parent().unwrap()).unwrap().map(|entry|entry.unwrap().path())
            .find(|path|path.file_name().unwrap().to_string_lossy().starts_with("color-ack-")).unwrap();
        let original_receipt=fs::read(&receipt).unwrap();
        let mut damaged:serde_json::Value=serde_json::from_slice(&original_receipt).unwrap();
        damaged["skillHashes"]=serde_json::json!({});
        fs::write(&receipt,serde_json::to_vec(&damaged).unwrap()).unwrap();
        assert_eq!(status("reference-head-left").unwrap()["acknowledgmentVerified"],false);
        fs::write(&receipt,original_receipt).unwrap();
        assert_eq!(status("reference-head-left").unwrap()["acknowledgmentVerified"],true);
        assert_eq!(fs::read(&trace).unwrap(),before_read);
        fs::write(&fault,"tamper-color-context-on-resume").unwrap();
        assert!(check().suggest_color_prompt(target,&cancel,||panic!("a damaged Color pack dispatched")).is_err());
        assert_eq!(count(),2);
        assert_ne!(fs::read(context.join("request.json")).unwrap(),request);
        assert!(status("reference-head-left").is_err());
        fs::remove_file(fault).unwrap();
        assert!(check().suggest_color_prompt(target,&cancel,||panic!("a pre-damaged Color pack dispatched")).is_err());
        assert_eq!(count(),2);
        assert_eq!(fs::read(&index).unwrap(),original);
        assert_eq!(fs::read(&binding).unwrap(),original_binding);
    }

    #[test]
    #[ignore = "uses a separate strict no-network App Server for the native Depth context"]
    fn exact_depth_note_sends_verified_pending_same_view_and_style_only() {
        use crate::production::{Face, Part, manual_view_prompts::ViewPromptScope};
        let (temp,store,a,_)=sample();
        let executable=temp.path().join("depth-context-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable);
        let cancel=AtomicBool::new(false);
        let began=store.verify(&a,&adapter,Intent::Start,&cancel).unwrap();
        let trace=began.profile.join("fixture-methods.log");
        let fault=began.profile.join("fixture-fault");
        let parent_pin=began.profile.join("fixture-depth-parent");
        let work=began.work.clone();
        let binding=began.slot.join(HEADER);
        began.dispatch().unwrap();
        let dir=a.root.join(a.relative());
        let index=dir.join(INDEX);
        let target=Slot::View(Part::Head,Face::Left,true);
        let paired=Slot::View(Part::Head,Face::Left,false);
        let wrong=Slot::View(Part::Head,Face::Front,false);
        let other=Slot::View(Part::Body,Face::Left,false);
        let mut route=Route::default().advance(&dir,&a.sources).unwrap();
        let add=|route:Route,slot:Slot, i:u8|{
            let path=temp.path().join(format!("depth-color-{i}.png"));
            image::RgbaImage::from_pixel(8,8,image::Rgba([70+i,4,36,255])).save(&path).unwrap();
            route.ingest(&dir,slot,&path).unwrap()
        };
        route=add(add(route,wrong,0),other,1);
        let missing=Owner{revision:route.revision,..a.clone()};
        let check=|owner:&Owner|store.verify(owner,&adapter,Intent::Check,&cancel).unwrap();
        let count=||fs::read_to_string(&trace).unwrap().matches("turn/start").count();
        assert!(check(&missing).suggest_depth_prompt(target,&cancel,||panic!("matched a sibling")).is_err());
        assert_eq!(count(),0);
        route=add(route,paired,2);
        let scope=ViewPromptScope{root:a.root.clone(),project:a.project.clone(),card:a.card.clone(),
            revision:route.revision,source:a.sources.clone(),texture_group:None};
        let row=scope.edit_target(target).unwrap();
        route=scope.save_edit(&row,"Manual prompt for the exact left Depth slot.").unwrap();
        let owner=Owner{revision:route.revision,..a.clone()};
        let status=|slot| source_context_status(&owner.root,&owner.project,BindingStatusRequest{
            project_id:owner.project.clone(),character_id:owner.card.clone(),
            expected_revision:owner.revision,expected_source_sha256s:owner.sources.clone(),
        },SourceContextKind::DepthPrompt,Some(slot),None,Some(&store));
        assert_eq!(status("depth-head-left").unwrap()["status"],"not-prepared");
        assert!(status("reference-head-left").is_err());
        assert!(status("depth-head-back").is_err());
        for wrong in [paired,Slot::View(Part::Head,Face::Back,true),Slot::Mesh(Part::Head,false)] {
            assert!(check(&owner).suggest_depth_prompt(wrong,&cancel,||panic!("wrong slot dispatched")).is_err());
        }
        let original=fs::read(&index).unwrap();
        let original_binding=fs::read(&binding).unwrap();
        let parent=route.get(paired).unwrap().path(&dir);
        let parent_bytes=fs::read(&parent).unwrap();
        let mut damaged=parent_bytes.clone();
        *damaged.last_mut().unwrap()^=1;
        fs::write(&parent,&damaged).unwrap();
        assert!(check(&owner).suggest_depth_prompt(target,&cancel,||panic!("damaged parent dispatched")).is_err());
        assert_eq!(count(),0);
        fs::write(&parent,&parent_bytes).unwrap();
        fs::write(&fault,"wrong-depth-ack-request").unwrap();
        assert_eq!(check(&owner).suggest_depth_prompt(target,&cancel,||()).unwrap(),
            "One left-profile Depth prompt with smooth grayscale and a black background.");
        assert_eq!(status("depth-head-left").unwrap()["acknowledgmentVerified"],false);
        fs::remove_file(&fault).unwrap();
        assert_eq!(check(&owner).suggest_depth_prompt(target,&cancel,||()).unwrap(),
            "One left-profile Depth prompt with smooth grayscale and a black background.");
        assert_eq!(count(),2);
        let context=fs::read_dir(&work).unwrap().map(|e|e.unwrap().path())
            .find(|p|p.file_name().unwrap().to_string_lossy().starts_with("depth-context-")).unwrap();
        let manifest:serde_json::Value=serde_json::from_slice(&fs::read(context.join("request.json")).unwrap()).unwrap();
        let after_send=fs::read(&trace).unwrap();
        let saved=status("depth-head-left").unwrap();
        assert_eq!(saved["stage"],"views");
        assert_eq!(saved["slotId"],"depth-head-left");
        assert_eq!(saved["status"],"verified-saved-context");
        assert_eq!(saved["context"]["requestSha256"],
            format!("{:x}",Sha256::digest(fs::read(context.join("request.json")).unwrap())));
        assert_eq!(saved["acknowledgmentVerified"],true);
        assert_eq!(status("depth-head-front").unwrap()["status"],"not-prepared");
        assert_eq!(fs::read(&trace).unwrap(),after_send);
        let refs=manifest["target"]["references"].as_array().unwrap();
        assert_eq!(refs.len(),2);
        assert_eq!(refs[0]["sha256"],route.get(paired).unwrap().sha256);
        assert_ne!(refs[0]["sha256"],route.get(wrong).unwrap().sha256);
        assert_ne!(refs[0]["sha256"],route.get(other).unwrap().sha256);
        assert_eq!(fs::read(context.join(refs[0]["file"].as_str().unwrap())).unwrap(),parent_bytes);

        fs::write(&parent_pin,parent.to_str().unwrap()).unwrap();
        fs::write(&fault,"replace-depth-parent-on-resume").unwrap();
        assert!(check(&owner).suggest_depth_prompt(target,&cancel,||panic!("replaced parent dispatched")).is_err());
        assert_eq!(fs::read(&parent).unwrap(),parent_bytes);
        fs::write(&fault,"tamper-depth-style-on-resume").unwrap();
        assert!(check(&owner).suggest_depth_prompt(target,&cancel,||panic!("damaged style dispatched")).is_err());
        fs::remove_file(fault).unwrap();
        assert!(status("depth-head-left").is_err());
        assert!(check(&owner).suggest_depth_prompt(target,&cancel,||panic!("pre-damaged style dispatched")).is_err());
        let style=context.join(refs[1]["file"].as_str().unwrap());
        fs::remove_file(style).unwrap();
        assert!(check(&owner).suggest_depth_prompt(target,&cancel,||panic!("missing style dispatched")).is_err());
        assert_eq!(count(),2);
        assert_eq!(fs::read(&index).unwrap(),original);
        assert_eq!(fs::read(&binding).unwrap(),original_binding);
    }

    #[test]
    #[ignore = "uses a strict offline App Server and synthetic native texture group files"]
    fn exact_texture_note_sends_one_group_side_without_using_another_group() {
        use super::manual_view_prompts::empty_texture_prompt_fixture;
        let (temp, mut scope, baseline) = empty_texture_prompt_fixture();
        let group = "upper_body";
        let target = Slot::Texture(1,Face::Back);
        let front = Slot::Texture(1,Face::Front);
        assert!(baseline.get(front).is_some());
        assert!(baseline.get(target).is_none());
        let draft = scope.edit_target(target).unwrap();
        let route = scope.save_edit(&draft,"Manual prompt for upper body from the back.").unwrap();
        scope.revision = route.revision;
        let owner = Owner{root:scope.root.clone(),project:scope.project.clone(),card:scope.card.clone(),
            revision:scope.revision,sources:scope.source.clone()};
        let private = tempfile::tempdir().unwrap();
        let data = private.path().join("private-texture-session");
        fs::create_dir(&data).unwrap();
        let store = Store::fixture(data);
        let executable=temp.path().join("texture-context-peer");
        fs::write(&executable,include_str!("production_session_test_peer.py")).unwrap();
        fs::set_permissions(&executable,fs::Permissions::from_mode(0o700)).unwrap();
        let adapter=Adapter::fixture(executable);
        let cancel=AtomicBool::new(false);
        let began=store.verify(&owner,&adapter,Intent::Start,&cancel).unwrap();
        let trace=began.profile.join("fixture-methods.log");
        let fault=began.profile.join("fixture-fault");
        let guide_pin=began.profile.join("fixture-texture-guide");
        let work=began.work.clone();
        let binding=began.slot.join(HEADER);
        began.dispatch().unwrap();
        let check=||store.verify(&owner,&adapter,Intent::Check,&cancel).unwrap();
        let count=||fs::read_to_string(&trace).unwrap().matches("turn/start").count();
        let dir=owner.root.join(owner.relative());
        let index=dir.join(INDEX);
        let route_before=fs::read(&index).unwrap();
        let binding_before=fs::read(&binding).unwrap();
        let run=route.group_run().unwrap();
        let guide=run.groups[1].back.path(&dir);
        let guide_bytes=fs::read(&guide).unwrap();
        let status=|slot,group| source_context_status(&owner.root,&owner.project,BindingStatusRequest {
            project_id:owner.project.clone(),character_id:owner.card.clone(),
            expected_revision:owner.revision,expected_source_sha256s:owner.sources.clone(),
        },SourceContextKind::TexturePrompt,Some(slot),Some(group),Some(&store));
        assert_eq!(status("texture-reference-1-back",group).unwrap()["status"],"not-prepared");
        assert!(status("texture-reference-1-back","lower_body").is_err());
        assert!(status("texture-reference-1-front",group).is_err());
        assert!(status("reference-head-back",group).is_err());
        for (slot, wrong) in [(target,"lower_body"),(target,"missing"),(front,group),
            (Slot::Texture(1,Face::Left),group)] {
            assert!(check().suggest_texture_prompt(slot,wrong,&cancel,||panic!("wrong group, view or occupied slot dispatched")).is_err());
        }
        fs::remove_file(&guide).unwrap();
        let c=check();
        assert!(c.suggest_texture_prompt(target,group,&cancel,||panic!("missing guide dispatched")).is_err());
        fs::write(&guide,&guide_bytes).unwrap();
        let manifest_path=run.manifest.path(&dir);
        let manifest_bytes=fs::read(&manifest_path).unwrap();
        let mut damaged=manifest_bytes.clone();
        *damaged.last_mut().unwrap()^=1;
        fs::write(&manifest_path,&damaged).unwrap();
        assert!(check().suggest_texture_prompt(target,group,&cancel,||panic!("tampered manifest dispatched")).is_err());
        fs::write(&manifest_path,&manifest_bytes).unwrap();
        assert_eq!(count(),0);
        fs::write(&fault,"wrong-texture-ack-request").unwrap();
        assert_eq!(check().suggest_texture_prompt(target,group,&cancel,||()).unwrap(),
            "One back projection prompt for the exact upper body group.");
        assert_eq!(status("texture-reference-1-back",group).unwrap()["acknowledgmentVerified"],false);
        fs::remove_file(&fault).unwrap();
        assert_eq!(check().suggest_texture_prompt(target,group,&cancel,||()).unwrap(),
            "One back projection prompt for the exact upper body group.");
        let context=fs::read_dir(&work).unwrap().map(|e|e.unwrap().path())
            .find(|p|p.file_name().unwrap().to_string_lossy().starts_with("texture-context-")).unwrap();
        let bytes=fs::read(context.join("request.json")).unwrap();
        let methods=fs::read(&trace).unwrap();
        let saved=status("texture-reference-1-back",group).unwrap();
        assert_eq!(saved["contextKind"],"texture-prompt");
        assert_eq!(saved["stage"],"texture-references");
        assert_eq!(saved["status"],"verified-saved-context");
        assert_eq!(saved["groupId"],group);
        assert_eq!(saved["slotId"],"texture-reference-1-back");
        assert_eq!(saved["context"]["requestSha256"],format!("{:x}",Sha256::digest(&bytes)));
        assert_eq!(saved["acknowledgmentVerified"],true);
        assert!(status("texture-reference-1-back","lower_body").is_err());
        let caller = |slot, selected_group| source_context_access(&owner.root,&owner.project,BindingStatusRequest {
            project_id:owner.project.clone(),character_id:owner.card.clone(),
            expected_revision:owner.revision,expected_source_sha256s:owner.sources.clone(),
        },SourceContextKind::TexturePrompt,Some(slot),Some(selected_group),Some(&store),Some(&CallerContextAck{
            request_sha256:saved["context"]["requestSha256"].as_str().unwrap().to_owned(),
            skill_closure_sha256s:serde_json::from_value(saved["context"]["skillClosureSha256s"].clone()).unwrap(),
        }));
        assert!(caller("texture-reference-1-back","lower_body").is_err());
        assert!(caller("texture-reference-1-front",group).is_err());
        let receipt_file=binding.parent().unwrap().join(CALLER_ACK);
        assert!(!receipt_file.exists());
        assert_eq!(caller("texture-reference-1-back",group).unwrap()["callerReceiptWritten"],true);
        let original_receipt=fs::read(&receipt_file).unwrap();
        assert_eq!(status("texture-reference-1-back",group).unwrap()["callerAcknowledgmentRecorded"],true);
        assert!(caller("texture-reference-1-back","lower_body").is_err());
        assert_eq!(fs::read(&receipt_file).unwrap(),original_receipt);
        assert_eq!(fs::read(&trace).unwrap(),methods);
        let request:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
        let selected=&request["target"];
        assert_eq!(selected["partitionManifestSha256"],run.manifest.sha256);
        assert_eq!(selected["groupGeometrySha256"],run.groups[1].model.sha256);
        assert_eq!(selected["references"][2]["sha256"],run.groups[1].back.sha256);
        assert_ne!(selected["references"][2]["sha256"],run.groups[2].back.sha256);
        let retained_guide=context.join(selected["references"][2]["file"].as_str().unwrap());
        assert_eq!(fs::read(&retained_guide).unwrap(),guide_bytes);
        fs::write(&retained_guide,b"unverified image").unwrap();
        assert!(status("texture-reference-1-back",group).is_err());
        assert_eq!(fs::read(&retained_guide).unwrap(),b"unverified image");
        fs::write(&retained_guide,&guide_bytes).unwrap();
        assert_eq!(fs::read(&trace).unwrap(),methods);
        fs::write(&guide_pin,guide.to_str().unwrap()).unwrap();
        fs::write(&fault,"replace-texture-guide-on-resume").unwrap();
        assert!(check().suggest_texture_prompt(target,group,&cancel,||panic!("replaced guide dispatched")).is_err());
        assert_eq!(count(),2);
        assert_eq!(fs::read(&guide).unwrap(),guide_bytes);
        assert_eq!(fs::read(&index).unwrap(),route_before);
        assert_eq!(fs::read(&binding).unwrap(),binding_before);
    }

}
