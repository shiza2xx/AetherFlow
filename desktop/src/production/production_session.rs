//! App-private, owner-bound Character session headers. Project backup and
//! disposable Model Review data do not own or restore these bindings.
use super::*;
use crate::{
    characters,
    codex_bridge::production_metadata::{Adapter, Idle, Pin, Thread},
    projects,
};
use std::sync::atomic::{AtomicBool, Ordering};

const STORE: &str = "production-sessions";
const HEADER: &str = "header.json";
const LOCK: &str = ".owner.lock";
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

#[derive(Clone)]
pub(crate) struct Store {
    data: PathBuf,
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

pub(crate) enum Saved {
    Missing,
    Present,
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
    previous: Option<Header>,
    exact: Header,
    idle: Idle,
    adapter: Adapter,
    _lease: File,
}

fn compare_path(path: &Path) -> R<()> {
    if projects::directory(path).map_err(|_| UNSAFE)?.as_os_str() != path.as_os_str() {
        return Err(UNSAFE.into());
    }
    Ok(())
}

fn seal_path(path: &Path, private: bool) -> R<String> {
    compare_path(path)?;
    let m = fs::symlink_metadata(path).map_err(|_| UNSAFE)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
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
    #[cfg(not(unix))]
    {
        let _ = (m, private);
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
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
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

impl Header {
    fn read(slot: &Path) -> R<Option<Self>> {
        if projects::checked(slot, Path::new(HEADER))
            .map_err(|_| UNSAFE)?
            .is_none()
        {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        projects::open_regular_member(slot, Path::new(HEADER))
            .map_err(|_| UNSAFE)?
            .take(MAX_HEADER + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| UNSAFE)?;
        if bytes.len() as u64 > MAX_HEADER {
            return Err(UNSAFE.into());
        }
        let h: Self = serde_json::from_slice(&bytes).map_err(|_| UNSAFE)?;
        if h.format != 1
            || !h.thread.valid()
            || [
                &h.owner,
                &h.work,
                &h.profile,
                &h.origin,
                &h.account,
                &h.adapter.executable_sha256,
                &h.adapter.executable_identity,
            ]
            .into_iter()
            .any(|digest| !valid_digest(digest))
        {
            return Err(UNSAFE.into());
        }
        Ok(Some(h))
    }
}

impl Store {
    pub(crate) fn native() -> Option<Self> {
        crate::workspace::default_root()
            .and_then(|p| p.parent().map(|p| Self { data: p.to_owned() }))
    }

    #[cfg(test)]
    pub(crate) fn fixture(data: PathBuf) -> Self {
        Self { data }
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
        compare_path(&self.data)?;
        if projects::reserved_storage(&self.data) {
            return Err(UNSAFE.into());
        }
        let Some(store) = private_dir(&self.data, STORE, create)? else {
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
            None => Ok(Saved::Missing),
            Some(header) if header.owner == owner.key()? => Ok(Saved::Present),
            Some(_) => {
                Err("The saved production session belongs to another project or character.".into())
            }
        }
    }

    pub(crate) fn verify(
        &self,
        owner: &Owner,
        adapter: &Adapter,
        intent: Intent,
        cancel: &AtomicBool,
    ) -> R<Checked> {
        let create = intent == Intent::Start;
        if if create {
            !adapter.can_create()
        } else {
            !adapter.can_check()
        } {
            return Err(
                "The selected Codex profile has no verified production session capability yet."
                    .into(),
            );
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
        let profile = private_dir(&slot, "profile", create)?.ok_or(UNSAFE)?;
        let work_key = seal_path(&work, true)?;
        let profile_key = seal_path(&profile, true)?;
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
            || seal_path(&self.profile, true)? != self.exact.profile
        {
            return Err(UNSAFE.into());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn send_fixture_note(self, text:&str, cancel:&AtomicBool)->R<String> {
        self.recheck()?;
        if self.previous.is_none() || self.idle!=Idle::Verified {
            return Err("Check the exact saved idle fixture thread before sending.".into());
        }
        let reply=self.adapter.send_fixture_note(
            &self.exact.adapter,&self.work,&self.profile,&self.exact.account,&self.exact.thread,
            text,cancel,||self.recheck(),
        )?;
        self.recheck()?;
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
    fn unqualified_stock_character_session_does_not_launch_or_create_storage() {
        let (t, store, a, b) = sample();
        let executable = t.path().join("never-launch");
        let adapter = Adapter::selected(&Backend::Local(executable.clone())).unwrap();
        assert!(!adapter.can_check() && !adapter.can_create());
        assert!(matches!(store.saved(&a).unwrap(), Saved::Missing));
        assert!(matches!(store.saved(&b).unwrap(), Saved::Missing));
        for intent in [Intent::Start, Intent::Check] {
            let err = store
                .verify(&a, &adapter, intent, &AtomicBool::new(false))
                .err()
                .unwrap();
            assert!(err.contains("no verified production session capability"));
        }
        assert!(!store.data.join(STORE).exists());
        assert!(!executable.exists());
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
        fs::write(&fault,"not-loaded").unwrap();
        assert!(check().send_fixture_note("One explicit fixture note.",&cancel).is_err());
        assert_eq!(count("turn/start"),0);
        fs::write(&fault,"foreign-on-resume").unwrap();
        assert!(check().send_fixture_note("One explicit fixture note.",&cancel).is_err());
        assert_eq!(count("turn/start"),0);
        fs::remove_file(&fault).unwrap();
        let stale=check();
        let folder=a.root.join(a.relative());
        let mut changed=Route::default();
        changed.save(&folder).unwrap();
        assert!(stale.send_fixture_note("One explicit fixture note.",&cancel).is_err());
        assert_eq!(count("turn/start"),0,"a changed route cannot dispatch an old checked note");
        fs::remove_file(folder.join(INDEX)).unwrap();
        assert_eq!(check().send_fixture_note("One explicit fixture note.",&cancel).unwrap(),"Fixture answer.");
        assert_eq!(count("turn/start"),1);
        assert_eq!(count("thread/start"),1);
        assert_eq!(fs::read(&header).unwrap(),saved);
        assert_eq!(fs::read(a.root.join(characters::INDEX)).unwrap(),catalog);
        assert!(!a.root.join(a.relative()).join(INDEX).exists());
    }

}
