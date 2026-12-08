//! Local visible review history. This does not read or resume Codex sessions.
use crate::{codex_bridge::clean_text, projects};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

const FILE: &str = "codex-history.json";
const LOCK: &str = ".codex-history.lock";
pub const MAX_TURNS: usize = 32;
pub const MAX_NOTE: usize = 8192;
pub const MAX_REPLY: usize = 32 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    turns: Vec<Turn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub note: String,
    pub reply: String,
    pub offline: bool,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pending,
    Interrupted,
    Cancelled,
    Failed,
    CandidateReady,
    ReplyOnly,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Result was not saved. This request is not retried.",
            Self::Interrupted => "Result was not saved.",
            Self::Cancelled => "Cancelled.",
            Self::Failed => "Previous request failed. Technical details are not stored.",
            Self::CandidateReady => "Candidate was staged for review.",
            Self::ReplyOnly => "Test reply completed without a candidate.",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u32,
    scope: String,
    checksum: String,
    history: History,
}

/// Bound to the physical project/root and a project-relative card directory.
/// Moving or copying folders is not session migration.
#[derive(Clone, Debug)]
pub struct Scope {
    path: PathBuf,
    owner: PathBuf,
    relative: PathBuf,
    project_id: Option<String>,
    key: String,
}

impl Scope {
    pub fn new(project: &Path, workspace: &Path) -> Result<Self, String> {
        let relative = workspace
            .strip_prefix(project)
            .map_err(|_| "Review card is outside this project.")?
            .to_path_buf();
        let owner = projects::directory(project)?;
        let path = if relative.as_os_str().is_empty() {
            owner.clone()
        } else {
            if !projects::checked(&owner, &relative)?.is_some_and(|m| m.is_dir()) {
                return Err("Review card folder is missing.".into());
            }
            owner.join(&relative)
        };
        let project_id = projects::storage_id(&owner)?;
        let mut hash = Sha256::new();
        hash.update(b"AetherFlow local chat v1\0");
        hash.update(owner.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(relative.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(project_id.as_deref().unwrap_or_default());
        Ok(Self {
            path,
            owner,
            relative,
            project_id,
            key: format!("{:x}", hash.finalize()),
        })
    }

    fn validate(&self) -> Result<(), String> {
        if projects::directory(&self.owner)? != self.owner
            || projects::storage_id(&self.owner)? != self.project_id
            || (!self.relative.as_os_str().is_empty()
                && !projects::checked(&self.owner, &self.relative)?.is_some_and(|m| m.is_dir()))
        {
            return Err("Review history folder changed.".into());
        }
        Ok(())
    }

    pub(crate) fn binding_key(&self) -> &str {
        &self.key
    }

    pub(crate) fn same_review(&self, other: &Self) -> bool {
        self.key == other.key && self.path == other.path
    }

    pub(crate) fn verify_current(
        &self,
        workspace: &Path,
        revision: &crate::workspace::Revision,
    ) -> Result<(), String> {
        self.validate()?;
        if self.path != workspace {
            return Err("The review session is bound to another workspace.".into());
        }
        let state = crate::workspace::Review::open(workspace)?;
        let _lock = state.lock(workspace)?;
        if state.current.as_ref() != Some(revision) || state.candidate.is_some() {
            return Err("Current or Candidate changed. Review first; no turn was sent.".into());
        }
        let path = PathBuf::from("objects").join(format!("{}.glb", revision.id()));
        let f = projects::open_regular_member(workspace, &path)?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        if len == 0
            || len > crate::glb::MAX_FILE
            || projects::stream(f, std::io::sink(), len)?.1 != revision.id()
        {
            return Err("The saved Current GLB no longer matches the review.".into());
        }
        self.validate()
    }

    pub fn read(&self) -> Result<History, String> {
        self.validate()?;
        if projects::checked(&self.path, Path::new(FILE))?.is_none() {
            return Ok(History::default());
        }
        let record: Record = projects::read_json(&self.path.join(FILE))
            .map_err(|_| "Chat history is damaged or unreadable. It was left untouched.")?;
        if record.format != 1
            || record.scope != self.key
            || !record.history.valid()
            || record.checksum != record.history.checksum()?
        {
            return Err(
                "Chat history is invalid or belongs to another workspace. It was left untouched."
                    .into(),
            );
        }
        Ok(record.history)
    }

    pub fn lease(&self) -> Result<File, String> {
        self.validate()?;
        projects::lease(&self.path, LOCK).map_err(|_| {
            "Chat history is busy or its lock is unsafe. Retry after the other window finishes."
                .into()
        })
    }

    /// The caller holds this scope's lease during both saves and the intervening job.
    pub fn save(&self, expected: &History, updated: &History, _lease: &File) -> Result<(), String> {
        if &self.read()? != expected {
            return Err("Chat history changed in another window. Reload before sending.".into());
        }
        if !updated.valid() {
            return Err("Chat history is not valid. No history was overwritten.".into());
        }
        let new = projects::checked(&self.path, Path::new(FILE))?.is_none();
        projects::write_json(
            &self.path,
            FILE,
            &Record {
                format: 1,
                scope: self.key.clone(),
                checksum: updated.checksum()?,
                history: updated.clone(),
            },
            new,
        )
        .map_err(|_| "Cannot save chat history. Review the project folder and reload.".into())
    }
}

impl History {
    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    pub fn begin(&mut self, note: String, offline: bool) {
        if let Some(last) = self.turns.last_mut()
            && last.outcome == Outcome::Pending
        {
            last.outcome = Outcome::Interrupted;
        }
        if self.turns.len() >= MAX_TURNS {
            self.turns.remove(0);
        }
        self.turns.push(Turn {
            note,
            reply: String::new(),
            offline,
            outcome: Outcome::Pending,
        });
    }

    pub fn finish(&mut self, reply: &str, outcome: Outcome) {
        if let Some(last) = self.turns.last_mut()
            && last.outcome == Outcome::Pending
        {
            last.reply = clean_text(reply, MAX_REPLY);
            last.outcome = outcome;
        }
    }

    fn checksum(&self) -> Result<String, String> {
        serde_json::to_vec(self)
            .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
            .map_err(|_| "Cannot encode chat history.".into())
    }

    fn valid(&self) -> bool {
        self.turns.len() <= MAX_TURNS
            && self.turns.iter().enumerate().all(|(i, turn)| {
                !turn.note.trim().is_empty()
                    && clean_text(&turn.note, MAX_NOTE) == turn.note
                    && clean_text(&turn.reply, MAX_REPLY) == turn.reply
                    && (turn.outcome != Outcome::Pending
                        || (turn.reply.is_empty() && i + 1 == self.turns.len()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn history_reopens_only_under_its_own_project_and_card() {
        let base = tempfile::tempdir().unwrap();
        let a = base.path().join("A");
        let b = base.path().join("B");
        let ac = a.join("characters/card");
        let ad = a.join("characters/second");
        let bc = b.join("characters/card");
        for p in [&ac, &ad, &bc] {
            fs::create_dir_all(p).unwrap();
            fs::write(p.join("review.json"), b"review bytes").unwrap();
        }
        let pairs = [(&a, &a), (&a, &ac), (&a, &ad), (&b, &bc)];
        for (i, (project, card)) in pairs.iter().copied().enumerate() {
            let scope = Scope::new(project, card).unwrap();
            let original = scope.read().unwrap();
            assert!(original.turns().is_empty());
            let mut changed = original.clone();
            changed.begin(format!("private scope {i}"), i != 0);
            changed.finish(
                "reply",
                if i == 2 {
                    Outcome::Failed
                } else {
                    Outcome::CandidateReady
                },
            );
            scope
                .save(&original, &changed, &scope.lease().unwrap())
                .unwrap();
        }
        for (i, (project, card)) in pairs.iter().copied().enumerate() {
            let reopened = Scope::new(project, card).unwrap().read().unwrap();
            assert_eq!(reopened.turns()[0].note, format!("private scope {i}"));
            assert_eq!(reopened.turns()[0].outcome == Outcome::Failed, i == 2);
            if i != 0 {
                assert_eq!(fs::read(card.join("review.json")).unwrap(), b"review bytes");
            }
        }
        let copied = fs::read(ac.join(FILE)).unwrap();
        fs::write(bc.join(FILE), &copied).unwrap();
        let scope = Scope::new(&b, &bc).unwrap();
        assert!(scope.read().unwrap_err().contains("another workspace"));
        assert_eq!(fs::read(bc.join(FILE)).unwrap(), copied);
        assert!(Scope::new(&a, &bc).is_err());
    }

    #[test]
    fn stale_locked_and_damaged_histories_are_never_overwritten() {
        let base = tempfile::tempdir().unwrap();
        let scope = Scope::new(base.path(), base.path()).unwrap();
        let before = scope.read().unwrap();
        assert!(!base.path().join(FILE).exists());
        let mut begun = before.clone();
        begun.begin("test".into(), true);
        let lock = scope.lease().unwrap();
        assert!(scope.lease().is_err());
        scope.save(&before, &begun, &lock).unwrap();
        assert!(
            scope
                .save(&before, &begun, &lock)
                .unwrap_err()
                .contains("changed")
        );
        assert_eq!(scope.read().unwrap(), begun);
        fs::write(base.path().join(FILE), b"{ broken").unwrap();
        assert!(scope.save(&begun, &before, &lock).is_err());
        assert_eq!(fs::read(base.path().join(FILE)).unwrap(), b"{ broken");
    }

    #[test]
    fn pending_is_not_replayed_and_text_and_retention_are_bounded() {
        let mut h = History::default();
        h.begin("unresolved".into(), true);
        h.begin("explicit follow-up".into(), false);
        assert_eq!(h.turns()[0].outcome, Outcome::Interrupted);
        h.finish(
            &format!("\u{001b}{}", "é".repeat(MAX_REPLY)),
            Outcome::Failed,
        );
        assert_eq!(h.turns()[1].reply.len(), MAX_REPLY);
        for i in 0..MAX_TURNS {
            h.begin(i.to_string(), true);
            h.finish("", Outcome::Cancelled);
        }
        assert!(h.valid());
        assert_eq!(h.turns().len(), MAX_TURNS);
        assert_eq!(h.turns()[0].note, "0");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_cards_and_history_files() {
        use std::os::unix::fs::symlink;
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        symlink(b.path(), a.path().join("card")).unwrap();
        assert!(Scope::new(a.path(), &a.path().join("card")).is_err());
        let scope = Scope::new(a.path(), a.path()).unwrap();
        fs::write(b.path().join(FILE), b"sentinel").unwrap();
        symlink(b.path().join(FILE), a.path().join(FILE)).unwrap();
        assert!(scope.read().is_err());
        assert_eq!(fs::read(b.path().join(FILE)).unwrap(), b"sentinel");
    }
}
