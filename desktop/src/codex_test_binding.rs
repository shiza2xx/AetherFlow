//! Keep one app-owned offline test binding per exact Review card.
//! No credentials, connection config or transcript is serialized here.
use crate::{chat_history::Scope, projects, workspace::Revision};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const FILE: &str = "codex-test-binding.json";
pub(super) const LOCK: &str = ".codex-test-binding.lock";
const LIMIT: u64 = 8192;
pub(super) const SERVER_RECORD: &str = ".offline-thread-state.json";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    scope: String,
    revision: String,
    profile: String,
    job: String,
    identity: String,
    pub thread_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema: u32,
    checksum: String,
    binding: Binding,
}

pub(super) fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn valid_thread(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub(super) fn fixture_digest(fixture: &Path) -> Result<(PathBuf, String), String> {
    let canonical = fixture.canonicalize().map_err(|e| e.to_string())?;
    // Tests have their own transport identity: canonical fixture plus exact bytes.
    // No OS account, auth settings, tokens or real Codex profile is consulted.
    let parent = canonical.parent().ok_or("Missing test fixture folder.")?;
    let name = canonical.file_name().ok_or("Missing test fixture name.")?;
    let file = projects::open_regular_member(parent, Path::new(name))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len > crate::glb::MAX_FILE {
        return Err("Offline GLB fixture exceeds its byte budget.".into());
    }
    let (_, digest) = projects::stream(file, std::io::sink(), len)?;
    Ok((canonical, digest))
}

pub(super) fn profile(fixture: &Path) -> Result<String, String> {
    let (canonical, digest) = fixture_digest(fixture)?;
    let mut hash = Sha256::new();
    hash.update(b"AetherFlow offline test profile v1\0");
    hash.update(canonical.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(digest);
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn directory_identity(path: &Path) -> Result<String, String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if m.file_type().is_symlink() || !m.is_dir() {
        return Err("Saved test job is not a regular directory.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(sha(format!("unix:{:x}:{:x}", m.dev(), m.ino()).as_bytes()))
    }
    #[cfg(not(unix))]
    {
        let created = m.created().map_err(|e| e.to_string())?;
        Ok(sha(format!("created:{created:?}").as_bytes()))
    }
}

fn name_ok(job: &str) -> bool {
    job.strip_prefix("review-").is_some_and(|s| {
        (6..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

pub(super) fn check_job_budget(root: &Path) -> Result<(), String> {
    let count = fs::read_dir(root)
        .map_err(|e| e.to_string())?
        .take(24)
        .count();
    if count >= 24 {
        return Err(
            "This review has reached its offline test job limit. Use a fresh test review.".into(),
        );
    }
    Ok(())
}

pub(super) fn bounded_json<T: for<'a> Deserialize<'a>>(
    root: &Path,
    name: &str,
) -> Result<T, String> {
    let f = projects::open_regular_member(root, Path::new(name))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len > LIMIT {
        return Err("Invalid test binding size.".into());
    }
    let mut data = Vec::new();
    projects::stream(f, &mut data, len)?;
    serde_json::from_slice(&data).map_err(|_| "The saved test binding is damaged.".into())
}

pub(super) fn present(root: &Path) -> bool {
    !matches!(projects::checked(root, Path::new(FILE)), Ok(None))
}

impl Binding {
    pub(super) fn created(
        scope: &Scope,
        revision: &Revision,
        profile: String,
        cwd: &Path,
        thread_id: &str,
    ) -> Result<Self, String> {
        let job = cwd
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| name_ok(n))
            .ok_or("Not an app-created test job name.")?;
        if !valid_thread(thread_id) {
            return Err("Invalid server thread ID.".into());
        }
        Ok(Self {
            scope: scope.binding_key().into(),
            revision: revision.id().into(),
            profile,
            job: job.into(),
            identity: directory_identity(cwd)?,
            thread_id: thread_id.into(),
        })
    }

    pub(super) fn load(root: &Path) -> Result<Self, String> {
        let envelope: Envelope = bounded_json(root, FILE)?;
        if envelope.schema != 1
            || envelope.checksum != envelope.binding.checksum()?
            || !name_ok(&envelope.binding.job)
            || !valid_thread(&envelope.binding.thread_id)
            || [
                &envelope.binding.scope,
                &envelope.binding.revision,
                &envelope.binding.profile,
                &envelope.binding.identity,
            ]
            .into_iter()
            .any(|d| !crate::characters::valid_digest(d))
        {
            return Err("The saved test binding is damaged or invalid.".into());
        }
        Ok(envelope.binding)
    }

    fn checksum(&self) -> Result<String, String> {
        serde_json::to_vec(self)
            .map(|d| sha(&d))
            .map_err(|e| e.to_string())
    }

    pub(super) fn save(&self, root: &Path) -> Result<(), String> {
        projects::write_json(
            root,
            FILE,
            &Envelope {
                schema: 1,
                checksum: self.checksum()?,
                binding: self.clone(),
            },
            !present(root),
        )
    }

    pub(super) fn profile(&self) -> &str {
        &self.profile
    }

    pub(super) fn matches_review(&self, scope: &Scope, revision: &Revision) -> bool {
        self.scope == scope.binding_key() && self.revision == revision.id()
    }

    pub(super) fn verify(
        &self,
        scope: &Scope,
        root: &Path,
        revision: &Revision,
        profile: &str,
    ) -> Result<PathBuf, String> {
        scope.verify_current(root, revision)?;
        if !self.matches_review(scope, revision) || self.profile != profile {
            return Err(
                "The saved test binding belongs to another review, revision or test profile."
                    .into(),
            );
        }
        let jobs = root.join("codex-jobs");
        let cwd = jobs.join(&self.job);
        if projects::directory(&jobs)? != jobs
            || projects::directory(&cwd)? != cwd
            || cwd.parent() != Some(&jobs)
            || directory_identity(&cwd)? != self.identity
            || projects::checked(&cwd, Path::new("candidate.glb"))?.is_some()
        {
            return Err("The saved test job directory or output changed.".into());
        }
        let f = projects::open_regular_member(&cwd, Path::new("input.glb"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        if len == 0
            || len > crate::glb::MAX_FILE
            || projects::stream(f, std::io::sink(), len)?.1 != self.revision
        {
            return Err("The saved test model copy changed; no request was sent.".into());
        }
        Ok(cwd)
    }
}
