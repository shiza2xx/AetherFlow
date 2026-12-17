//! The reversible lifecycle of an exact Asset Studio job. The same Book owns
//! both sets of drafts; archived rows are never production authority.
use super::{Book, Draft, LOCK, Mode, R, Stage, catalog, check_project, planner_link, projects};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PREVIEW_AGE: Duration = Duration::from_secs(120);
const CHANGED: &str = "This exact job changed. Refresh Asset Studio and try again.";
const EXPIRED: &str = "This archive check expired. Refresh and check the job again.";
pub(crate) const RESTORE_FIRST: &str =
    "This Asset Studio job is archived. Restore it in Asset Studio to continue.";

pub(super) fn never_archived(value: &u64) -> bool {
    *value == 0
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Record {
    pub(super) draft: Draft,
    archived_at_unix_ms: u64,
}

impl Record {
    pub(super) fn valid(&self) -> bool {
        self.archived_at_unix_ms != 0 && !self.draft.lifecycle_generation.is_multiple_of(2)
    }

    fn summary(&self, book: &Book, project: &str) -> ArchivedJob {
        ArchivedJob {
            job: Job::read(book, &self.draft),
            revision: catalog::revision(&self.draft, project, b"job"),
            generation: self.draft.lifecycle_generation,
            archived_at_unix_ms: self.archived_at_unix_ms,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Job {
    pub id: String,
    pub name: String,
    pub mode: Mode,
    pub stage: Stage,
    pub retained_masters: usize,
    pub planner_linked: bool,
}

impl Job {
    fn read(book: &Book, draft: &Draft) -> Self {
        Self {
            id: draft.id.clone(),
            name: draft.name.clone(),
            mode: draft.mode,
            stage: draft.stage,
            retained_masters: catalog::archive_master_count(draft),
            planner_linked: planner_link::owns_job(&book.planner_links, &draft.id),
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct ArchivedJob {
    pub job: Job,
    revision: u64,
    generation: u64,
    archived_at_unix_ms: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct Scope {
    root: PathBuf,
    project: String,
}

impl Scope {
    fn new(root: &Path, project: &str) -> Self {
        Self {
            root: root.into(),
            project: project.into(),
        }
    }

    fn check(&self) -> R<()> {
        check_project(&self.root, &self.project)
    }
}

fn within_lifetime(observed: Instant) -> R<()> {
    (observed.elapsed() < PREVIEW_AGE)
        .then_some(())
        .ok_or_else(|| EXPIRED.into())
}

pub(crate) struct Preview {
    pub job: Job,
    scope: Scope,
    expected: Draft,
    observed: Instant,
}

impl Preview {
    pub(crate) fn shows(&self, draft: &Draft) -> bool {
        &self.expected == draft
    }
}

pub(crate) struct Archived {
    pub rows: Vec<ArchivedJob>,
    scope: Scope,
    observed: Instant,
}

pub(crate) struct Updated {
    pub active: Vec<Draft>,
    pub archived: Archived,
}

impl Archived {
    fn read(scope: &Scope, book: &Book) -> Self {
        Self {
            rows: book
                .archived_drafts
                .iter()
                .rev()
                .map(|r| r.summary(book, &scope.project))
                .collect(),
            scope: scope.clone(),
            observed: Instant::now(),
        }
    }
}

/// Metadata only: no preview media, background workers, leases or writes.
pub(crate) fn prepare(root: &Path, project: &str, shown: &Draft) -> R<Preview> {
    let scope = Scope::new(root, project);
    scope.check()?;
    let book = Book::load(root)?;
    let exact = book
        .drafts
        .iter()
        .find(|row| *row == shown)
        .ok_or(CHANGED)?;
    let job = Job::read(&book, exact);
    scope.check()?;
    Ok(Preview {
        job,
        scope,
        expected: shown.clone(),
        observed: Instant::now(),
    })
}

/// This read never makes an archived record available to an ordinary stage.
pub(crate) fn list(root: &Path, project: &str) -> R<Archived> {
    let scope = Scope::new(root, project);
    scope.check()?;
    let book = Book::load(root)?;
    scope.check()?;
    Ok(Archived::read(&scope, &book))
}

/// Pin only the local active authority for an already checked folder. The
/// frontend can verify the cheap Book/marker stamps immediately at dispatch.
pub(crate) fn pin_active(root: &Path, project: &str, shown: &Draft) -> R<projects::DeliveryReads> {
    projects::capture_project_reads(root, || {
        check_project(root, project)?;
        Book::load(root)?
            .drafts
            .contains(shown)
            .then_some(())
            .ok_or_else(|| CHANGED.into())
    })
    .map(|(_, reads)| reads)
    .map_err(|_| CHANGED.into())
}

fn next_generation(draft: &mut Draft) -> R<()> {
    draft.lifecycle_generation = draft
        .lifecycle_generation
        .checked_add(1)
        .ok_or("The saved job cannot advance its archive generation.")?;
    Ok(())
}

pub(crate) fn confirm(preview: &Preview, admit: impl FnOnce() -> R<()>) -> R<Updated> {
    update(
        &preview.scope,
        preview.observed,
        |book| {
            let index = book
                .drafts
                .iter()
                .position(|row| row == &preview.expected)
                .ok_or(CHANGED)?;
            if Job::read(book, &book.drafts[index]) != preview.job {
                return Err(CHANGED.into());
            }
            let mut draft = book.drafts.remove(index);
            next_generation(&mut draft)?;
            let archived_at_unix_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| u64::try_from(d.as_millis()).ok())
                .filter(|ms| *ms != 0)
                .ok_or("Cannot timestamp this archive decision.")?;
            book.archived_drafts.push(Record {
                draft,
                archived_at_unix_ms,
            });
            Ok(())
        },
        admit,
    )
}

pub(crate) fn restore(shown: &Archived, id: &str, admit: impl FnOnce() -> R<()>) -> R<Updated> {
    let expected = shown
        .rows
        .iter()
        .find(|row| row.job.id == id)
        .ok_or(CHANGED)?;
    update(
        &shown.scope,
        shown.observed,
        |book| {
            let index = book
                .archived_drafts
                .iter()
                .position(|r| r.draft.id == id)
                .ok_or(CHANGED)?;
            if book.archived_drafts[index].summary(book, &shown.scope.project) != *expected {
                return Err(CHANGED.into());
            }
            let mut draft = book.archived_drafts.remove(index).draft;
            next_generation(&mut draft)?;
            book.drafts.push(draft);
            Ok(())
        },
        admit,
    )
}

fn update(
    scope: &Scope,
    observed: Instant,
    transition: impl FnOnce(&mut Book) -> R<()>,
    admit: impl FnOnce() -> R<()>,
) -> R<Updated> {
    within_lifetime(observed)?;
    scope.check()?;
    let _lease = projects::lease(&scope.root, LOCK)
        .map_err(|_| "Asset Studio is busy. Try again for the same job.")?;
    let (mut book, reads) = projects::capture_project_reads(&scope.root, || {
        scope.check()?;
        Book::load(&scope.root)
    })
    .map_err(|_| "Cannot verify the exact saved Asset Studio job index.")?;
    transition(&mut book)?;
    book.validate()?;
    book.check_size()?;
    let archived = Archived::read(scope, &book);
    scope.check()?;
    reads.recheck(&scope.root).map_err(|_| CHANGED)?;
    within_lifetime(observed)?;
    // The frontend's atomic admission can retire a queued action on navigation.
    // Once admitted, the normal atomic Book save may complete; no rollback.
    admit()?;
    book.save(&scope.root)?;
    Ok(Updated {
        active: book.drafts,
        archived,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct McpArchivePreview {
    project_id: String,
    id: String,
    mode: McpMode,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum McpMode {
    Archive,
    Restore,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct McpArchiveCommit {
    project_id: String,
    id: String,
    preview_sha256: String,
}

fn mcp_summary(job: &Job) -> serde_json::Value {
    serde_json::json!({
        "id":job.id,"name":job.name,"mode":job.mode,"stage":job.stage,
        "retainedMasters":job.retained_masters,"plannerLinked":job.planner_linked,
    })
}

pub(crate) fn list_mcp(
    root: &Path,
    project: &str,
    expected_project: &str,
    query: &str,
    offset: usize,
    limit: usize,
) -> R<serde_json::Value> {
    if project != expected_project {
        return Err("The requested project does not match this session.".into());
    }
    let archived = list(root, project)?;
    let rows = archived.rows.iter()
        .filter(|r| r.job.name.to_lowercase().contains(query) || r.job.id.contains(query))
        .skip(offset).take(limit.min(128)).map(|r| {
            let mut job = mcp_summary(&r.job);
            job["archived"] = true.into();
            job["archiveGeneration"] = r.generation.into();
            job
        }).collect::<Vec<_>>();
    Ok(serde_json::json!(rows))
}

fn mcp_snapshot(
    root: &Path,
    project: &str,
    id: &str,
    mode: McpMode,
    expected_proof: Option<&str>,
) -> R<serde_json::Value> {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    check_project(root, project)?;
    if !super::valid_id(id) {
        return Err("Select one exact Asset Studio draft ID.".into());
    }
    let proof = |summary: &serde_json::Value, revision, generation, timestamp| -> R<String> {
        let bytes = serde_json::to_vec(&json!({
            "domain":"aetherflow-asset-studio-archive-preview-v1","project":project,
            "action":mode,"job":summary,"revision":revision,"generation":generation,
            "archivedAt":timestamp,
        })).map_err(|_| "Cannot encode the exact archive preview.")?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    };
    let check = |current: &str| -> R<()> {
        if expected_proof.is_some_and(|p| p != current) {
            return Err("The asset job changed. Create a fresh matching preview before acting.".into());
        }
        Ok(())
    };
    let (summary, hash, new_generation, archived) = match mode {
        McpMode::Archive => {
            let book = Book::load(root)?;
            let draft = book.drafts.iter().find(|r| r.id == id)
                .ok_or("Select one active native Asset Studio job.")?;
            let preview = prepare(root, project, draft)?;
            let summary = mcp_summary(&preview.job);
            let revision = catalog::revision(draft, project, b"job");
            let hash = proof(&summary, revision, draft.lifecycle_generation, 0u64)?;
            check(&hash)?;
            if expected_proof.is_some() {
                let after = confirm(&preview, || Ok(()))?;
                let row = after.archived.rows.iter().find(|r| r.job.id == id)
                    .ok_or("The exact archived job was not saved.")?;
                (summary, hash, row.generation, true)
            } else {
                (summary, hash, draft.lifecycle_generation, false)
            }
        }
        McpMode::Restore => {
            let shown = list(root, project)?;
            let row = shown.rows.iter().find(|r| r.job.id == id)
                .ok_or("Select one archived native Asset Studio job.")?;
            let summary = mcp_summary(&row.job);
            let hash = proof(&summary, row.revision, row.generation, row.archived_at_unix_ms)?;
            check(&hash)?;
            if expected_proof.is_some() {
                let after = restore(&shown, id, || Ok(()))?;
                let saved = after.active.iter().find(|r| r.id == id)
                    .ok_or("The exact restored job was not saved.")?;
                (summary, hash, saved.lifecycle_generation, false)
            } else {
                (summary, hash, row.generation, true)
            }
        }
    };
    Ok(json!({
        "projectId":project,"job":summary,"action":mode,"previewSha256":hash,
        "applied":expected_proof.is_some(),"lifecycleGeneration":new_generation,"archived":archived,
        "filesRetained":true,"historyRetained":true,"linkedRecordsRetained":true,
        "opened":false,"stageAdvanced":false,
    }))
}

pub(crate) fn preview_mcp(root: &Path, project: &str, req: McpArchivePreview) -> R<serde_json::Value> {
    if project != req.project_id {
        return Err("The requested project does not match this session.".into());
    }
    mcp_snapshot(root, project, &req.id, req.mode, None)
}

pub(crate) fn commit_mcp(
    root: &Path, project: &str, restoring: bool, req: McpArchiveCommit,
) -> R<serde_json::Value> {
    if project != req.project_id {
        return Err("The requested project does not match this session.".into());
    }
    if !crate::characters::valid_digest(&req.preview_sha256) {
        return Err("Supply the exact native archive preview SHA-256.".into());
    }
    mcp_snapshot(root, project, &req.id,
        if restoring {McpMode::Restore} else {McpMode::Archive}, Some(&req.preview_sha256))
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
