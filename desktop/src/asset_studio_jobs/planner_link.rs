//! The Planner owns the selection; the Asset Studio Book owns the durable
//! task-to-draft link and its original admission evidence in the same write.
use super::{Book, Create, Draft, ImageMode, LocalSource, Mode, R};
use crate::{
    characters::valid_digest,
    gallery::{self, AssetReference, Gallery},
    plan::{self, Board, Id, Task},
    projects::{self, DeliveryReads},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::PathBuf};

const PLAN_CHANGED: &str = "The Planner task or plan changed. Prepare the job again.";
const GALLERY_CHANGED: &str =
    "The pinned Gallery source changed or is damaged. Prepare the job again.";
const LINKED: &str =
    "This task already has a linked Asset Studio job. Open that saved job instead.";
pub(crate) const ARCHIVED: &str =
    "The linked job is archived. Restore it in Asset Studio to continue.";
pub(crate) const OPEN_CHANGED: &str = "The linked job changed. Open it again from the task.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    pub root: PathBuf,
    pub project: String,
    pub task: Id,
}

#[derive(Clone)]
pub(crate) struct Prepared {
    scope: Scope,
    board_revision: u64,
    board_sha256: String,
    pub reference: AssetReference,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Link {
    task_id: Id,
    job_id: String,
    mode: Mode,
    concept_id: String,
    concept_revision: u64,
    source_sha256: String,
    preview_sha256: String,
    request_sha256: String,
    receipt_sha256: String,
}

fn hash(value: impl Serialize) -> R<String> {
    let bytes = serde_json::to_vec(&value).map_err(|_| "Cannot seal the linked-job receipt.")?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

impl Link {
    fn seal(&self) -> R<String> {
        hash((
            "planner-asset-link-v1",
            self.task_id,
            &self.job_id,
            self.mode,
            &self.concept_id,
            self.concept_revision,
            &self.source_sha256,
            &self.preview_sha256,
            &self.request_sha256,
        ))
    }
}

pub(super) fn owns_job(links: &[Link], job: &str) -> bool {
    links.iter().any(|link| link.job_id == job)
}

pub(super) fn valid_links(links: &[Link], drafts: &[&Draft]) -> bool {
    let mut tasks = HashSet::new();
    let mut jobs = HashSet::new();
    links.len() <= drafts.len()
        && links.iter().all(|link| {
            link.task_id != 0
                && tasks.insert(link.task_id)
                && jobs.insert(&link.job_id)
                && drafts.iter().any(|draft| {
                    draft.id == link.job_id
                        && draft.mode == link.mode
                        && draft.image_generation_mode == ImageMode::Manual
                        && draft.source.is_some()
                })
                && gallery::valid_concept_id(&link.concept_id)
                && link.concept_revision > 0
                && valid_digest(&link.source_sha256)
                && valid_digest(&link.preview_sha256)
                && valid_digest(&link.request_sha256)
                && link.seal().ok().as_ref() == Some(&link.receipt_sha256)
        })
}

pub(super) fn verify_backup_owners(root: &std::path::Path, links: &[Link]) -> R<()> {
    if !links.is_empty() {
        let board = Board::load_owned(root).map_err(|_| "Cannot verify linked Planner tasks.")?;
        if links.iter().any(|link| board.task(link.task_id).is_none()) {
            return Err("A linked Asset Studio job has no owning Planner task.".into());
        }
    }
    Ok(())
}

impl Scope {
    fn check(&self) -> R<()> {
        super::check_project(&self.root, &self.project)
    }

    fn board(&self) -> R<Board> {
        Board::load_owned(&self.root)
            .map_err(|_| "Cannot read the linked project's Planner.".into())
    }

    fn read_book(&self) -> R<Book> {
        Book::load(&self.root)
    }

    fn link<'a>(&self, book: &'a Book) -> Option<&'a Link> {
        book.planner_links
            .iter()
            .find(|link| link.task_id == self.task)
    }

    fn task<'a>(&self, board: &'a Board) -> R<&'a Task> {
        board
            .task(self.task)
            .ok_or_else(|| "The selected Planner task no longer exists.".into())
    }

    fn verified_image(&self, task: &Task) -> R<(AssetReference, LocalSource)> {
        let concept_id = task
            .concept_id
            .as_deref()
            .ok_or("Link a Gallery concept first.")?;
        let pin = task
            .source
            .as_ref()
            .ok_or("Pin a Gallery source image first.")?;
        let gallery =
            Gallery::open_owned(&self.root).map_err(|_| "Cannot read the linked Gallery.")?;
        let concept = gallery
            .get(concept_id)
            .ok_or("The linked Gallery concept is missing.")?;
        if concept.archived {
            return Err("The linked Gallery concept is archived.".into());
        }
        let image = concept
            .images
            .iter()
            .find(|image| image.sha256 == pin.image_sha256)
            .ok_or("The pinned image is not attached to the linked Gallery concept.")?;
        if image.extension != "png" {
            return Err("Pin a PNG source in the linked Gallery concept.".into());
        }
        let reference = gallery
            .verify_concept_image(&self.root, concept_id, concept.revision, &pin.image_sha256)
            .map_err(|_| GALLERY_CHANGED)?;
        if reference.preview_sha256 != pin.preview_sha256 {
            return Err(GALLERY_CHANGED.into());
        }
        let source =
            LocalSource::from_gallery(&self.root, &reference).map_err(|_| GALLERY_CHANGED)?;
        Ok((reference, source))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkedJob {
    pub id: String,
    pub archived: bool,
}

fn archived(book: &Book, link: &Link) -> bool {
    book.archived_drafts
        .iter()
        .any(|row| row.draft.id == link.job_id)
}

/// Cheap read-only discovery for the existing Planner inspection poll. The
/// separate Open action verifies the current exact task and draft payload.
pub(crate) fn linked_job(scope: &Scope) -> R<Option<LinkedJob>> {
    scope.check()?;
    let saved = scope.read_book()?;
    scope.check()?;
    Ok(scope.link(&saved).map(|link| LinkedJob {
        id: link.job_id.clone(),
        archived: archived(&saved, link),
    }))
}

pub(crate) fn prepare(scope: Scope, expected: &Board) -> R<(Prepared, Vec<u8>)> {
    prepare_checked(scope, expected, None)
}

pub(crate) fn prepare_in_plan(scope: Scope, expected: &Board, plan_id: Id) -> R<Prepared> {
    prepare_checked(scope, expected, Some(plan_id)).map(|(prepared, _)| prepared)
}

fn prepare_checked(scope: Scope, expected: &Board, plan_id: Option<Id>) -> R<(Prepared, Vec<u8>)> {
    let ((board_sha256, reference, preview), _) =
        projects::capture_project_reads(&scope.root, || {
            scope.check()?;
            let board = scope.board()?;
            if &board != expected {
                return Err(PLAN_CHANGED.into());
            }
            let task = scope.task(&board)?;
            let book = scope.read_book()?;
            if let Some(link) = scope.link(&book) {
                return Err(if archived(&book, link) {
                    ARCHIVED
                } else {
                    LINKED
                }
                .into());
            }
            if let Some(plan_id) = plan_id {
                board.check_plan_handoff(plan_id, task)?;
            } else {
                board.check_production_handoff(task)?;
            }
            let (reference, source) = scope.verified_image(task)?;
            Ok((hash(&board)?, reference, source.preview))
        })?;
    Ok((
        Prepared {
            scope,
            board_revision: expected.revision(),
            board_sha256,
            reference,
        },
        preview,
    ))
}

impl Prepared {
    pub(crate) fn scope(&self) -> &Scope {
        &self.scope
    }

    pub(crate) fn board_revision(&self) -> u64 {
        self.board_revision
    }

    fn checked_task<'a>(&self, board: &'a Board) -> R<&'a Task> {
        if board.revision() != self.board_revision || hash(board)? != self.board_sha256 {
            return Err(PLAN_CHANGED.into());
        }
        let task = self.scope.task(board)?;
        board.check_production_handoff(task)?;
        Ok(task)
    }

    fn replay(&self, link: &Link, request_sha256: &str) -> R<String> {
        if link.request_sha256 != request_sha256 {
            return Err(LINKED.into());
        }
        let opened = open(&self.scope, &link.job_id)?;
        if opened.draft.lifecycle_generation != 0 {
            return Err(LINKED.into());
        }
        Ok(opened.draft.id)
    }
}

/// Retry of the same committed confirmation returns its exact saved ID even
/// if its Gallery admission evidence subsequently changed. A new confirmation
/// cannot adopt another draft or replace the existing receipt.
pub(crate) fn confirm(
    prepared: &Prepared,
    mode: Mode,
    name: &str,
    brief: &str,
    admit: impl FnOnce() -> R<()>,
) -> R<String> {
    let scope = prepared.scope();
    scope.check()?;
    let name = name.trim();
    let brief = brief.trim();
    if !super::valid_text(name, 240, false) || !super::valid_text(brief, 4000, true) {
        return Err("Enter a name (1–240 characters) and a brief (1–4000 characters).".into());
    }
    let request_sha256 = hash((
        "planner-asset-create-v1",
        scope.task,
        prepared.board_revision,
        &prepared.board_sha256,
        &prepared.reference,
        mode,
        ImageMode::Manual,
        name,
        brief,
    ))?;
    if let Some(link) = scope.link(&scope.read_book()?) {
        return prepared.replay(link, &request_sha256);
    }
    prepared.checked_task(&scope.board()?)?;
    // Match the existing Gallery → Planner → production lock order. The
    // Planner and Gallery are read, never transaction participants to write.
    let _gallery = projects::lease(&scope.root, gallery::LOCK)
        .map_err(|_| "Gallery is busy. Try again from the same task.")?;
    let _board = projects::lease(&scope.root, plan::LOCK)
        .map_err(|_| "Planner is busy. Try again from the same task.")?;
    let (source, stamps) = projects::capture_project_reads(&scope.root, || {
        scope.check()?;
        let board = scope.board()?;
        let task = prepared.checked_task(&board)?;
        let (reference, source) = scope.verified_image(task)?;
        if reference != prepared.reference {
            return Err(GALLERY_CHANGED.into());
        }
        Ok(source)
    })?;
    let _book = projects::lease(&scope.root, super::LOCK)
        .map_err(|_| "Asset Studio is busy. Try again from the same task.")?;
    scope.check()?;
    let mut book = scope.read_book()?;
    if let Some(link) = scope.link(&book) {
        return prepared.replay(link, &request_sha256);
    }
    let before = hash(&book)?;
    let mut draft = super::allocate_draft(
        &scope.root,
        &book,
        &Create {
            project_id: scope.project.clone(),
            name: name.into(),
            target: brief.into(),
            mode,
            image_generation_mode: ImageMode::Manual,
        },
    )?;
    draft.source = Some(source.source.clone());
    let mut link = Link {
        task_id: scope.task,
        job_id: draft.id.clone(),
        mode,
        concept_id: prepared.reference.concept_id.clone(),
        concept_revision: prepared.reference.concept_revision,
        source_sha256: prepared.reference.image.sha256.clone(),
        preview_sha256: prepared.reference.preview_sha256.clone(),
        request_sha256,
        receipt_sha256: String::new(),
    };
    link.receipt_sha256 = link.seal()?;
    book.planner_links.push(link);
    let id = draft.id.clone();
    book.drafts.push(draft);
    book.check_size()?;
    stamps.recheck(&scope.root).map_err(|_| GALLERY_CHANGED)?;
    source.save(&scope.root, &id, |_| {
        // Reject unexpected noncooperating index changes, in addition to
        // blocking ordinary writers with the three leases.
        if hash(scope.read_book()?)? != before {
            return Err("Asset Studio drafts changed. Prepare the job again.".into());
        }
        scope.check()?;
        admit()?;
        stamps.recheck(&scope.root).map_err(
            |_| "The Planner or Gallery changed during creation. Prepare the job again.",
        )?;
        book.save(&scope.root)
    })?;
    Ok(id)
}

pub(crate) struct Opened {
    pub draft: Draft,
    pub rows: Vec<Draft>,
    scope: Scope,
    stamps: DeliveryReads,
}

impl Opened {
    pub(crate) fn recheck(&self, scope: &Scope) -> R<()> {
        if &self.scope != scope {
            return Err(OPEN_CHANGED.into());
        }
        scope.check()?;
        self.stamps
            .recheck(&scope.root)
            .map_err(|_| OPEN_CHANGED.into())
    }
}

/// Read the owned draft at its retained stage. Current Gallery selection and
/// admission status do not control an already saved task-to-draft link.
pub(crate) fn open(scope: &Scope, expected_id: &str) -> R<Opened> {
    open_checked(scope, expected_id, None)
}

pub(crate) fn open_in_plan(
    scope: &Scope,
    expected_id: &str,
    expected_board: &Board,
    plan_id: Id,
) -> R<Opened> {
    open_checked(scope, expected_id, Some((expected_board, plan_id)))
}

fn open_checked(scope: &Scope, expected_id: &str, plan: Option<(&Board, Id)>) -> R<Opened> {
    let ((draft, rows), stamps) = projects::capture_project_reads(&scope.root, || {
        scope.check()?;
        let board = scope.board()?;
        let task = scope.task(&board)?;
        if let Some((expected, plan_id)) = plan {
            if &board != expected {
                return Err(PLAN_CHANGED.into());
            }
            board.check_plan_handoff(plan_id, task)?;
        }
        let book = scope.read_book()?;
        let link = scope
            .link(&book)
            .filter(|link| link.job_id == expected_id)
            .ok_or(OPEN_CHANGED)?;
        if archived(&book, link) {
            return Err(ARCHIVED.into());
        }
        let draft = book
            .drafts
            .iter()
            .find(|draft| draft.id == link.job_id)
            .ok_or(OPEN_CHANGED)?;
        draft.verify_stage_source(&scope.root)?;
        Ok((draft.clone(), book.drafts))
    })?;
    Ok(Opened {
        draft,
        rows,
        scope: scope.clone(),
        stamps,
    })
}

#[cfg(test)]
#[path = "planner_link_tests.rs"]
mod tests;
