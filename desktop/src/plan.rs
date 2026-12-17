use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions, symlink_metadata};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

pub const FILE_NAME: &str = "plan.json";
pub(crate) const LOCK: &str = ".plan.lock";
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 4096;
pub type Id = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Todo,
    InProgress,
    Review,
    Blocked,
    Done,
    Cancelled,
}
impl Status {
    pub const EDITABLE: [(Self, &str); 5] = [
        (Self::Todo, "To do"),
        (Self::InProgress, "In progress"),
        (Self::Review, "Review"),
        (Self::Blocked, "Blocked"),
        (Self::Cancelled, "Cancelled"),
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Done => "Done",
            _ => {
                Self::EDITABLE
                    .iter()
                    .find(|(status, _)| *status == self)
                    .unwrap()
                    .1
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}
impl Priority {
    pub const VALUES: [(Self, &str); 4] = [
        (Self::Low, "Low"),
        (Self::Normal, "Normal"),
        (Self::High, "High"),
        (Self::Urgent, "Urgent"),
    ];
    pub fn label(self) -> &'static str {
        Self::VALUES
            .iter()
            .find(|(priority, _)| *priority == self)
            .unwrap()
            .1
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: Id,
    pub name: String,
    pub done: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePin {
    pub image_sha256: String,
    pub preview_sha256: String,
}

impl SourcePin {
    fn valid(&self) -> bool {
        crate::characters::valid_digest(&self.image_sha256)
            && crate::characters::valid_digest(&self.preview_sha256)
    }
}

const MAX_TASK_MARKS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkbenchEvidence {
    pub mark_id: u64,
    pub target: crate::workbench_marks::Target,
    pub source_name: String,
    pub clip: Option<String>,
    pub text: String,
}

impl WorkbenchEvidence {
    fn valid(&self) -> bool {
        let label = |s: &str| {
            !s.trim().is_empty() && s.chars().count() <= 180 && !s.chars().any(char::is_control)
        };
        self.mark_id > 0
            && self.target.valid()
            && label(&self.source_name)
            && !self.source_name.contains(['/', '\\'])
            && self.clip.is_some() == self.target.frame.is_some()
            && self.clip.as_deref().is_none_or(label)
            && crate::workbench_marks::text_shape(&self.text)
    }

    pub(crate) fn present(&self, book: &crate::workbench_marks::Book) -> bool {
        book.matching(&self.target)
            .any(|m| m.id == self.mark_id && m.text == self.text)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: Id,
    pub name: String,
    pub description: String,
    pub status: Status,
    pub priority: Priority,
    pub due: String,
    pub archived: bool,
    #[serde(default)]
    pub progress: u8,
    pub plan_id: Option<Id>,
    pub milestone_id: Option<Id>,
    pub parent_id: Option<Id>,
    pub dependencies: Vec<Id>,
    pub checklist: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concept_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourcePin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) workbench: Vec<WorkbenchEvidence>,
}
impl Task {
    pub(crate) fn verify_source(
        &self,
        root: &Path,
    ) -> Result<crate::gallery::AssetReference, String> {
        let id = self
            .concept_id
            .as_deref()
            .ok_or("Link a Gallery concept first.")?;
        let pin = self
            .source
            .as_ref()
            .ok_or("Choose a Gallery source image.")?;
        let book = crate::gallery::Gallery::open(root)?;
        let concept = book.get(id).ok_or("Linked Gallery concept is missing.")?;
        let source = book.verify_concept_image(root, id, concept.revision, &pin.image_sha256)?;
        if source.preview_sha256 != pin.preview_sha256 {
            return Err("Managed Gallery preview does not match the pinned SHA-256.".into());
        }
        if crate::gallery::Gallery::open(root)?.get(id) != Some(concept) {
            return Err(
                "The linked Gallery concept changed during verification; verify again.".into(),
            );
        }
        Ok(source)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Milestone {
    pub id: Id,
    pub name: String,
    pub due: String,
    pub priority: Priority,
    pub progress: u8,
    pub dependencies: Vec<Id>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Id,
    pub name: String,
    pub description: String,
    pub milestones: Vec<Milestone>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    version: u8,
    revision: u64,
    next_id: Id,
    pub plans: Vec<Plan>,
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub mcp_creates: BTreeMap<String, Id>,
}
impl Default for Board {
    fn default() -> Self {
        Self {
            version: 1,
            revision: 0,
            next_id: 1,
            plans: vec![],
            tasks: vec![],
            mcp_creates: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Active,
    Completed,
    All,
    Archive,
}
impl View {
    pub const VALUES: [(Self, &str); 4] = [
        (Self::Active, "Active"),
        (Self::Completed, "Completed"),
        (Self::All, "All"),
        (Self::Archive, "Archive"),
    ];
}

pub(crate) struct CharacterPreparation<'a> {
    pub task_id: Id,
    pub board_revision: u64,
    pub card_id: &'a str,
    pub concept_id: &'a str,
    pub concept_revision: u64,
    pub source_digest: &'a str,
}

pub(crate) struct PreparedCharacter {
    pub catalog: crate::characters::Catalog,
    pub added: bool,
    pub route_revision: u64,
    pub completed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CharacterCreation {
    pub task_id: Id,
    pub board_revision: u64,
    pub concept_id: String,
    pub concept_revision: u64,
    pub image_sha256: String,
    pub name: String,
}

pub(crate) struct CreatedCharacter {
    pub board: Board,
    pub catalog: crate::characters::Catalog,
    pub card_id: String,
    pub created: bool,
}

impl Board {
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = root.join(FILE_NAME);
        match symlink_metadata(&path) {
            Ok(meta) if !meta.file_type().is_file() || meta.len() > MAX_BYTES => {
                return Err("The plan file is not a regular file or is too large.".into());
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(format!("Could not inspect plan: {error}")),
            _ => {}
        }
        Self::read_board(File::open(path).map_err(|error| format!("Could not read plan: {error}"))?)
    }

    /// Read the project-owned board through the same anchored file handle used
    /// by artifact custody. Standalone Planner keeps its existing reader.
    pub(crate) fn load_owned(root: &Path) -> Result<Self, String> {
        let path = Path::new(FILE_NAME);
        if crate::projects::checked(root, path)?.is_none() {
            return Ok(Self::default());
        }
        Self::read_board(crate::projects::open_regular_member(root, path)?)
    }

    fn read_board(file: File) -> Result<Self, String> {
        let mut bytes = vec![];
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read plan: {error}"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("The plan file is too large.".into());
        }
        let board: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Invalid plan file: {error}"))?;
        board.validate()?;
        Ok(board)
    }

    /// Apply mutations against the exact saved snapshot, never clobbering another writer.
    pub fn update<R>(
        &self,
        root: &Path,
        edit: impl FnOnce(&mut Self) -> Result<R, String>,
    ) -> Result<(Self, R), String> {
        let lock_path = root.join(LOCK);
        if let Ok(meta) = symlink_metadata(&lock_path)
            && !meta.file_type().is_file()
        {
            return Err("The plan lock is not a regular file.".into());
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|error| format!("Could not lock plan: {error}"))?;
        lock.try_lock()
            .map_err(|error| format!("Plan is busy: {error}"))?;
        if Self::load(root)? != *self {
            return Err("Plan changed on disk. Reload before saving.".into());
        }
        let mut next = self.clone();
        let value = edit(&mut next)?;
        if next == *self {
            return Ok((next, value));
        }
        next.validate()?;
        next.validate_completion_changes(self)?;
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or("Plan revision limit reached.")?;
        let data = serde_json::to_vec_pretty(&next).map_err(|error| error.to_string())?;
        if data.len() as u64 > MAX_BYTES {
            return Err("The plan is too large to save.".into());
        }
        let mut temp = tempfile::NamedTempFile::new_in(root)
            .map_err(|error| format!("Could not create temporary plan: {error}"))?;
        temp.write_all(&data)
            .and_then(|()| temp.as_file().sync_all())
            .map_err(|error| format!("Could not save plan: {error}"))?;
        temp.persist(root.join(FILE_NAME))
            .map_err(|error| format!("Could not replace the plan file: {error}"))?;
        #[cfg(unix)]
        let _ = File::open(root).and_then(|dir| dir.sync_all());
        Ok((next, value))
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn new_id(&mut self) -> Result<Id, String> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or("Plan ID limit reached.")?;
        Ok(id)
    }
    pub fn plan(&self, id: Id) -> Option<&Plan> {
        self.plans.iter().find(|plan| plan.id == id)
    }
    pub fn plan_mut(&mut self, id: Id) -> Result<&mut Plan, String> {
        self.plans
            .iter_mut()
            .find(|plan| plan.id == id)
            .ok_or("Plan no longer exists.".into())
    }
    pub fn task(&self, id: Id) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }
    pub fn task_mut(&mut self, id: Id) -> Result<&mut Task, String> {
        self.tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or("Task no longer exists.".into())
    }
    pub fn milestone(&self, plan: Id, milestone: Id) -> Option<&Milestone> {
        self.plan(plan)?
            .milestones
            .iter()
            .find(|item| item.id == milestone)
    }
    pub fn milestone_mut(&mut self, plan: Id, milestone: Id) -> Result<&mut Milestone, String> {
        self.plan_mut(plan)?
            .milestones
            .iter_mut()
            .find(|item| item.id == milestone)
            .ok_or("Milestone no longer exists.".into())
    }
    pub fn blockers(&self, task: &Task) -> Vec<&Task> {
        let mut ids = task.dependencies.iter().copied().collect::<BTreeSet<_>>();
        ids.extend(
            self.tasks
                .iter()
                .filter(|item| item.parent_id == Some(task.id))
                .map(|item| item.id),
        );
        ids.into_iter()
            .filter_map(|id| self.task(id))
            .filter(|item| item.status != Status::Done)
            .collect()
    }
    pub fn check_character_handoff(&self, task: &Task) -> Result<(), String> {
        self.check_production_handoff(task)
    }

    pub(crate) fn check_plan_handoff(&self, plan_id: Id, task: &Task) -> Result<(), String> {
        if self.plan(plan_id).is_none() || task.plan_id != Some(plan_id) {
            return Err("The selected task is not a member of this plan.".into());
        }
        self.check_production_handoff(task)?;
        for member in self
            .tasks
            .iter()
            .filter(|item| item.plan_id == Some(plan_id))
        {
            for id in &member.dependencies {
                let dependency = self
                    .task(*id)
                    .ok_or("The plan has a missing prerequisite.")?;
                if dependency.status != Status::Done {
                    return Err(format!(
                        "Complete the plan prerequisite first: {}",
                        dependency.name
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_production_handoff(&self, task: &Task) -> Result<(), String> {
        if task.archived {
            return Err("Archived tasks cannot hand off to production.".into());
        }
        match task.status {
            Status::Done | Status::Cancelled => {
                return Err("Closed tasks cannot hand off to production.".into());
            }
            Status::Blocked => return Err("This task is marked blocked.".into()),
            _ => {}
        }
        if let Some(dependency) = task
            .dependencies
            .iter()
            .filter_map(|id| self.task(*id))
            .find(|other| other.status != Status::Done)
        {
            return Err(format!(
                "Complete the dependency first: {}",
                dependency.name
            ));
        }
        Ok(())
    }

    pub fn set_character_link(
        &mut self,
        root: &Path,
        task: Id,
        character: Option<&str>,
    ) -> Result<(), String> {
        self.check_character_handoff(self.task(task).ok_or("Task no longer exists.")?)?;
        if let Some(id) = character {
            crate::characters::check_link_target(root, id)?;
        }
        self.task_mut(task)?.character_id = character.map(str::to_owned);
        Ok(())
    }
    pub(crate) fn attach_workbench(
        root: &Path,
        project_id: &str,
        board_revision: u64,
        task_id: Id,
        evidence: &[WorkbenchEvidence],
    ) -> Result<(Self, usize), String> {
        let (canonical, info) = crate::projects::inspect_project(root)?;
        if canonical != root || info.id != project_id {
            return Err("The reviewed marks belong to another project.".into());
        }
        let board = Self::load(root)?;
        if board.revision() != board_revision {
            return Err("Plan changed. Confirm against the refreshed task first.".into());
        }
        let first = evidence.first().ok_or("Select at least one saved mark.")?;
        let mut ids = BTreeSet::new();
        if evidence.len() > MAX_TASK_MARKS
            || !evidence
                .iter()
                .all(|e| e.valid() && e.target == first.target && ids.insert(e.mark_id))
        {
            return Err("Select distinct marks from one exact source and pose.".into());
        }
        // Hold both leases across the single board commit so a concurrent
        // removal cannot invalidate a mark between validation and attachment.
        let _guard = crate::projects::lease(root, crate::workbench_marks::LOCK)?;
        let book = crate::workbench_marks::Book::load(root)?;
        if evidence.iter().any(|e| !e.present(&book)) {
            return Err("A selected mark was removed or changed. Select saved marks again.".into());
        }
        board.update(root, |draft| {
            let item = draft.task_mut(task_id)?;
            if item.archived || matches!(item.status, Status::Done | Status::Cancelled) {
                return Err("Choose an active task for the Workbench marks.".into());
            }
            let mut added = 0;
            for mark in evidence {
                match item
                    .workbench
                    .iter()
                    .find(|saved| saved.mark_id == mark.mark_id)
                {
                    Some(saved) if saved.target == mark.target && saved.text == mark.text => (),
                    Some(_) => return Err("A conflicting saved mark already uses this ID.".into()),
                    None => {
                        if item.workbench.len() >= MAX_TASK_MARKS {
                            return Err(
                                "This task already has the maximum of 16 Workbench marks.".into()
                            );
                        }
                        item.workbench.push(mark.clone());
                        added += 1;
                    }
                }
            }
            Ok(added)
        })
    }

    pub(crate) fn update_concept_link(
        &self,
        root: &Path,
        expected_revision: u64,
        task: Id,
        concept: Option<&str>,
    ) -> Result<Self, String> {
        if self.revision != expected_revision {
            return Err("Plan changed. Reload the task and choose again.".into());
        }
        // Hold the Gallery snapshot through the board commit so archive and
        // link writes cannot cross. An unlink does not need a readable Gallery.
        let _gallery = concept
            .map(|id| crate::gallery::Gallery::lock_active_concept(root, id))
            .transpose()?;
        self.update(root, |draft| {
            let task = draft.task_mut(task)?;
            if task.archived || matches!(task.status, Status::Done | Status::Cancelled) {
                return Err("Cannot change a concept link on an archived or closed task.".into());
            }
            if task.concept_id.as_deref() != concept {
                task.source = None;
                task.concept_id = concept.map(str::to_owned);
            }
            Ok(())
        })
        .map(|(board, ())| board)
    }

    pub(crate) fn update_source(
        &self,
        root: &Path,
        expected_revision: u64,
        task: Id,
        concept: &str,
        selection: Option<(&str, u64)>,
    ) -> Result<Self, String> {
        if self.revision != expected_revision {
            return Err("Plan changed. Reload the task and choose again.".into());
        }
        let task_state = self.task(task).ok_or("Task no longer exists.")?;
        if task_state.concept_id.as_deref() != Some(concept) {
            return Err("The requested concept is not linked to this task.".into());
        }
        if task_state.archived || matches!(task_state.status, Status::Done | Status::Cancelled) {
            return Err("Cannot change a source on an archived or closed task.".into());
        }
        let guarded = match selection {
            Some((digest, revision)) => {
                if !crate::characters::valid_digest(digest) {
                    return Err("Supply the exact source SHA-256.".into());
                }
                Some(crate::gallery::Gallery::locked_source(
                    root, concept, revision, digest,
                )?)
            }
            None => None, // Clearing a broken pin does not require Gallery.
        };
        self.update(root, |draft| {
            let item = draft.task_mut(task)?;
            let source = guarded.as_ref().map(|(_, r)| SourcePin {
                image_sha256: r.image.sha256.clone(),
                preview_sha256: r.preview_sha256.clone(),
            });
            if let (Some(prior), Some(next)) = (&item.source, &source)
                && prior.image_sha256 == next.image_sha256
                && prior != next
            {
                return Err(
                    "Preview bytes changed; repair the original Gallery preview instead.".into(),
                );
            }
            item.source = source;
            Ok(())
        })
        .map(|(board, ())| board)
    }

    /// Prepare a saved route on an already linked character. Keep the Gallery,
    /// board and route locks until the single character catalog write finishes.
    pub(crate) fn prepare_character(
        root: &Path,
        project_id: &str,
        request: CharacterPreparation<'_>,
        select: bool,
    ) -> Result<PreparedCharacter, String> {
        Self::prepare_character_in_plan(root, project_id, request, select, None)
    }

    pub(crate) fn prepare_character_in_plan(
        root: &Path,
        project_id: &str,
        request: CharacterPreparation<'_>,
        select: bool,
        plan_id: Option<Id>,
    ) -> Result<PreparedCharacter, String> {
        let CharacterPreparation {
            task_id,
            board_revision,
            card_id,
            concept_id,
            concept_revision,
            source_digest,
        } = request;
        let (canonical, info) = crate::projects::inspect_project(root)?;
        if canonical != root || info.id != project_id {
            return Err("The task belongs to another project.".into());
        }
        let board = Self::load(root)?;
        let task = board.task(task_id).ok_or("Task no longer exists.")?;
        if board.revision() != board_revision
            || task.character_id.as_deref() != Some(card_id)
            || task.concept_id.as_deref() != Some(concept_id)
            || !task
                .source
                .as_ref()
                .is_some_and(|p| p.image_sha256 == source_digest)
        {
            return Err("The task or its links changed. Reopen the task and choose again.".into());
        }
        if let Some(plan_id) = plan_id {
            board.check_plan_handoff(plan_id, task)?;
        } else {
            board.check_character_handoff(task)?;
        }
        // update() verifies the same Board snapshot while holding the board lock.
        let (_gallery, source) = crate::gallery::Gallery::locked_source(
            root,
            concept_id,
            concept_revision,
            source_digest,
        )?;
        if task.source.as_ref().map(|p| p.preview_sha256.as_str())
            != Some(source.preview_sha256.as_str())
        {
            return Err("The managed preview no longer matches the pinned SHA-256.".into());
        }
        board.update(root, |_| {
            let catalog = crate::characters::check_link_target(root, card_id)?;
            let card = catalog.get(card_id).ok_or("The linked character no longer exists.")?;
            let dir = card.path(root);
            let review = Path::new("characters").join(card_id).join(crate::workspace::INDEX);
            if crate::projects::checked(root, &review)?.is_some() {
                crate::workspace::Review::from_stream(crate::projects::open_regular_member(root, &review)?)?;
            }
            let route = crate::production::Route::open(&dir)?;
            let _route = route.guard(&dir)?;
            let frozen = !route.source.is_empty();
            if frozen {
                let current: Vec<_> = card.references.iter().map(|r| r.digest().to_owned()).collect();
                if route.source != current || !route.source.iter().any(|id| id == source_digest) {
                    return Err("The production route already uses a different source. No references were changed.".into());
                }
            }
            let (catalog, added) = catalog.adopt_planner_source(root, card_id, &source, !frozen, select)?;
            Ok(PreparedCharacter {
                catalog,
                added,
                route_revision: route.revision,
                completed: route.completed,
            })
        }).map(|(_, prepared)| prepared)
    }

    pub(crate) fn create_character_from_task(
        root: &Path,
        project_id: &str,
        request: &CharacterCreation,
    ) -> Result<CreatedCharacter, String> {
        Self::create_character_with_checkpoint(root, project_id, request, || Ok(()))
    }

    pub(crate) fn create_character_in_plan(
        root: &Path,
        project_id: &str,
        request: &CharacterCreation,
        plan_id: Id,
    ) -> Result<CreatedCharacter, String> {
        Self::create_character_bound(root, project_id, request, Some(plan_id), || Ok(()))
    }

    fn create_character_with_checkpoint(
        root: &Path,
        project_id: &str,
        request: &CharacterCreation,
        after_catalog: impl FnOnce() -> Result<(), String>,
    ) -> Result<CreatedCharacter, String> {
        Self::create_character_bound(root, project_id, request, None, after_catalog)
    }

    fn create_character_bound(
        root: &Path,
        project_id: &str,
        request: &CharacterCreation,
        plan_id: Option<Id>,
        after_catalog: impl FnOnce() -> Result<(), String>,
    ) -> Result<CreatedCharacter, String> {
        let (canonical, info) = crate::projects::inspect_project(root)?;
        if canonical != root || info.id != project_id {
            return Err("The task belongs to another project.".into());
        }
        let board = Self::load(root)?;
        let task = board
            .task(request.task_id)
            .ok_or("Task no longer exists.")?;
        let pin = task
            .source
            .as_ref()
            .ok_or("Choose a Gallery source image first.")?;
        if board.revision() != request.board_revision
            || task.concept_id.as_deref() != Some(request.concept_id.as_str())
            || pin.image_sha256 != request.image_sha256
        {
            return Err("The task or its links changed. Reopen the confirmation.".into());
        }
        if task.character_id.is_some() {
            return Err(
                "This task already has a character. Open the linked production route instead."
                    .into(),
            );
        }
        if let Some(plan_id) = plan_id {
            board.check_plan_handoff(plan_id, task)?;
        } else {
            board.check_character_handoff(task)?;
        }
        let (_gallery, source) = crate::gallery::Gallery::locked_source(
            root,
            &request.concept_id,
            request.concept_revision,
            &request.image_sha256,
        )?;
        if pin.preview_sha256 != source.preview_sha256 {
            return Err("The managed preview no longer matches the pinned SHA-256.".into());
        }
        let (next, (catalog, card_id, created)) = board.update(root, |draft| {
            let item = draft.task_mut(request.task_id)?;
            let catalog =
                if crate::projects::checked(root, Path::new(crate::characters::INDEX))?.is_some() {
                    crate::characters::Catalog::from_stream(crate::projects::open_regular_member(
                        root,
                        Path::new(crate::characters::INDEX),
                    )?)?
                } else {
                    crate::characters::Catalog::default()
                };
            let origin = crate::characters::PlannerOrigin {
                project_id: project_id.into(),
                task_id: request.task_id,
                concept_id: request.concept_id.clone(),
                image_sha256: request.image_sha256.clone(),
                preview_sha256: pin.preview_sha256.clone(),
                requested_name: request.name.trim().into(),
            };
            let (catalog, id, created) =
                catalog.create_planned(root, origin, &source, plan_id.is_none())?;
            after_catalog()?;
            item.character_id = Some(id.clone());
            Ok((catalog, id, created))
        })?;
        Ok(CreatedCharacter {
            board: next,
            catalog,
            card_id,
            created,
        })
    }

    pub fn matches(task: &Task, plan: Option<Id>, query: &str, view: View) -> bool {
        if plan.is_some_and(|id| task.plan_id != Some(id)) {
            return false;
        }
        let query = query.trim().to_lowercase();
        let matches = query.is_empty()
            || task.name.to_lowercase().contains(&query)
            || task.description.to_lowercase().contains(&query);
        if !matches {
            return false;
        }
        // Like the old board, an explicit search can find archived items even in Active/Completed.
        match view {
            View::Archive => task.archived,
            View::All => true,
            _ if task.archived => !query.is_empty(),
            View::Active => task.status != Status::Done,
            View::Completed => task.status == Status::Done,
        }
    }

    pub fn progress(&self, plan: Option<Id>) -> (usize, usize) {
        let tasks = self.tasks.iter().filter(|task| {
            !task.archived
                && task.status != Status::Cancelled
                && plan.is_none_or(|id| task.plan_id == Some(id))
        });
        tasks.fold((0, 0), |(done, total), task| {
            (done + usize::from(task.status == Status::Done), total + 1)
        })
    }

    fn validate_completion_changes(&self, previous: &Self) -> Result<(), String> {
        for task in self.tasks.iter().filter(|task| task.status == Status::Done) {
            let links_changed = previous.task(task.id).is_none_or(|old| {
                old.status != Status::Done || old.dependencies != task.dependencies
            });
            let has_new_open_child = self.tasks.iter().any(|child| {
                child.parent_id == Some(task.id)
                    && child.status != Status::Done
                    && previous
                        .task(child.id)
                        .is_none_or(|old| old.parent_id != Some(task.id))
            });
            if (links_changed || has_new_open_child)
                && let Some(blocker) = self.blockers(task).first()
            {
                return Err(format!("Complete the linked task first: {}", blocker.name));
            }
        }
        for plan in &self.plans {
            for item in plan.milestones.iter().filter(|item| item.progress == 100) {
                let changed = previous
                    .milestone(plan.id, item.id)
                    .is_none_or(|old| old.progress != 100 || old.dependencies != item.dependencies);
                if changed
                    && let Some(blocker) = item
                        .dependencies
                        .iter()
                        .filter_map(|id| self.milestone(plan.id, *id))
                        .find(|m| m.progress < 100)
                {
                    return Err(format!("Complete the milestone first: {}", blocker.name));
                }
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || self.next_id == 0
            || self.tasks.len() > MAX_RECORDS
            || self.plans.len() > MAX_RECORDS
        {
            return Err("Unsupported, malformed, or oversized plan.".into());
        }
        let mut all = BTreeSet::new();
        let mut id = |id| {
            if id == 0 || id >= self.next_id || !all.insert(id) {
                Err("Invalid or duplicate record ID.".to_owned())
            } else {
                Ok(())
            }
        };
        for plan in &self.plans {
            id(plan.id)?;
            title(&plan.name, 240)?;
            description(&plan.description)?;
            if plan.milestones.len() > MAX_RECORDS {
                return Err("Too many milestones.".into());
            }
            let mut graph = BTreeMap::new();
            for item in &plan.milestones {
                id(item.id)?;
                title(&item.name, 240)?;
                date(&item.due)?;
                if item.progress > 100 {
                    return Err("Progress must be 0–100.".into());
                }
                graph.insert(item.id, item.dependencies.clone());
            }
            validate_graph(&graph)?;
        }
        let mut graph = BTreeMap::new();
        for task in &self.tasks {
            id(task.id)?;
            title(&task.name, 240)?;
            description(&task.description)?;
            date(&task.due)?;
            if task.progress > 100 {
                return Err("Progress must be 0–100.".into());
            }
            if task.plan_id.is_some_and(|plan| self.plan(plan).is_none())
                || task.milestone_id.is_some_and(|milestone| {
                    task.plan_id
                        .is_none_or(|plan| self.milestone(plan, milestone).is_none())
                })
            {
                return Err("Task points to a missing plan or milestone.".into());
            }
            if task
                .character_id
                .as_deref()
                .is_some_and(|id| !crate::characters::valid_id(id))
            {
                return Err("Invalid task character ID.".into());
            }
            if task
                .concept_id
                .as_deref()
                .is_some_and(|id| !crate::gallery::valid_concept_id(id))
            {
                return Err("Invalid task Gallery concept ID.".into());
            }
            if task
                .source
                .as_ref()
                .is_some_and(|s| task.concept_id.is_none() || !s.valid())
            {
                return Err("Invalid task Gallery source pin.".into());
            }
            let mut marks = BTreeSet::new();
            if task.workbench.len() > MAX_TASK_MARKS
                || !task
                    .workbench
                    .iter()
                    .all(|e| e.valid() && marks.insert(e.mark_id))
            {
                return Err("Invalid task Workbench marks.".into());
            }
            if task.checklist.len() > MAX_RECORDS {
                return Err("Too many checklist items.".into());
            }
            for step in &task.checklist {
                id(step.id)?;
                title(&step.name, 500)?;
            }
            if task
                .dependencies
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
                .len()
                != task.dependencies.len()
            {
                return Err("A dependency occurs more than once.".into());
            }
            let mut links = task.dependencies.clone();
            if let Some(parent) = task.parent_id
                && !links.contains(&parent)
            {
                links.push(parent);
            }
            graph.insert(task.id, links);
        }
        if self.mcp_creates.len() > 1024
            || self.mcp_creates.iter().any(|(key, &id)| {
                key.is_empty()
                    || key.len() > 300
                    || key.chars().any(char::is_control)
                    || (self.task(id).is_none() && self.plan(id).is_none())
            })
        {
            return Err("Invalid or oversized idempotency index.".into());
        }
        validate_graph(&graph)
    }
}

fn title(value: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.chars().count() > max || value.chars().any(char::is_control)
    {
        return Err(format!("Enter a nonempty name up to {max} characters."));
    }
    Ok(())
}

fn description(value: &str) -> Result<(), String> {
    if value.chars().count() > 4000 || value.contains('\0') {
        return Err("Description must be at most 4000 characters.".into());
    }
    Ok(())
}

pub fn date(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    let bytes = value.as_bytes();
    if bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        let year = value[..4].parse::<u16>().unwrap();
        let month = value[5..7].parse::<u8>().unwrap();
        let day = value[8..].parse::<u8>().unwrap();
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            2 => 28 + u8::from(leap),
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => 0,
        };
        if year > 0 && day > 0 && day <= days {
            return Ok(());
        }
    }
    Err("Use a valid date in YYYY-MM-DD format, or leave it empty.".into())
}

fn validate_graph(graph: &BTreeMap<Id, Vec<Id>>) -> Result<(), String> {
    let mut pending = BTreeMap::new();
    let mut parents: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
    let mut leaves = Vec::new();
    for (&id, linked) in graph {
        if linked.iter().copied().collect::<BTreeSet<_>>().len() != linked.len() {
            return Err("A dependency occurs more than once.".into());
        }
        pending.insert(id, linked.len());
        if linked.is_empty() {
            leaves.push(id);
        }
        for &target in linked {
            if !graph.contains_key(&target) {
                return Err("A dependency points to a missing record.".into());
            }
            parents.entry(target).or_default().push(id);
        }
    }
    let mut visited = 0;
    while let Some(leaf) = leaves.pop() {
        visited += 1;
        if let Some(links) = parents.get(&leaf) {
            for id in links {
                let pending = pending.get_mut(id).unwrap();
                *pending -= 1;
                if *pending == 0 {
                    leaves.push(*id);
                }
            }
        }
    }
    if visited != graph.len() {
        return Err("Parent and dependency links cannot contain a cycle.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task(board: &mut Board, name: &str) -> Result<Id, String> {
        let id = board.new_id()?;
        board.tasks.push(Task {
            id,
            name: name.into(),
            ..Task::default()
        });
        Ok(id)
    }
    #[test]
    fn exact_workbench_notes_round_trip_and_do_not_cross_poses_or_projects() {
        use crate::{
            projects::Library,
            raster::Anchor,
            workbench_marks::{Book, Target},
        };
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::at(tmp.path().join("projects"));
        let project = lib.create("North").unwrap();
        let other = lib.create("South").unwrap();
        let root = &project.root;
        let (board, (id, decoy, closed)) = Board::default()
            .update(root, |b| {
                let decoy = task(b, "Fix the seam")?;
                let wanted = task(b, "Fix the seam")?;
                b.task_mut(wanted)?.progress = 35;
                let closed = task(b, "Closed")?;
                b.task_mut(closed)?.status = Status::Done;
                Ok((wanted, decoy, closed))
            })
            .unwrap();
        let (other_board, _) = Board::default()
            .update(&other.root, |b| {
                task(b, "Fix the seam")?;
                task(b, "Fix the seam")
            })
            .unwrap();
        let frame = Target {
            source: "a".repeat(64),
            geometry: "b".repeat(64),
            frame: Some((0, 40)),
        };
        let rest = Target {
            frame: None,
            ..frame.clone()
        };
        let anchor = Anchor {
            primitive: 0,
            triangle: 0,
            barycentric: [1., 0., 0.],
            world: [0.; 3],
        };
        let add = |b: &Book, t: &Target, note| b.add(root, t.clone(), anchor, note).unwrap();
        let book = Book::load(root).unwrap();
        let one = add(&book, &frame, "Шов");
        let two = add(&one, &frame, "Поверхность");
        let book = add(&two, &rest, "Rest only");
        let other_book = Book::load(&other.root)
            .unwrap()
            .add(&other.root, rest.clone(), anchor, "Other source")
            .unwrap();
        let evidence = |t: &Target| {
            book.matching(t)
                .map(|m| WorkbenchEvidence {
                    mark_id: m.id,
                    target: m.target.clone(),
                    text: m.text.clone(),
                    source_name: "Atelier.blend".into(),
                    clip: t.frame.map(|_| "Stress pose".into()),
                })
                .collect::<Vec<_>>()
        };
        let marks = evidence(&frame);
        let mut mixed = marks.clone();
        mixed.extend(evidence(&rest));
        let apply = |rev, task, marks: &[WorkbenchEvidence]| {
            Board::attach_workbench(root, &project.info.id, rev, task, marks)
        };
        assert!(apply(0, id, &marks).is_err());
        assert!(apply(board.revision(), closed, &marks).is_err());
        assert!(apply(board.revision(), id, &mixed).is_err());
        let mut forged = marks.clone();
        forged[0].target.geometry = "c".repeat(64);
        forged[1].target.geometry = "c".repeat(64);
        assert!(apply(board.revision(), id, &forged).is_err());
        assert!(
            Board::attach_workbench(
                &other.root,
                &project.info.id,
                other_board.revision(),
                id,
                &marks
            )
            .is_err()
        );
        assert!(
            Board::attach_workbench(
                &other.root,
                &other.info.id,
                other_board.revision(),
                id,
                &marks
            )
            .is_err()
        );
        assert_eq!(Board::load(root).unwrap(), board);
        assert_eq!(Board::load(&other.root).unwrap(), other_board);
        let (saved, 2) = apply(board.revision(), id, &marks).unwrap() else {
            panic!("both marks should be attached")
        };
        assert_eq!(saved.task(decoy), board.task(decoy));
        let wanted = saved.task(id).unwrap();
        assert_eq!(wanted.progress, 35);
        assert_eq!(wanted.workbench, marks);
        assert_eq!(
            apply(saved.revision(), id, &marks).unwrap(),
            (saved.clone(), 0)
        );
        assert_eq!(Book::load(root).unwrap(), book);
        assert_eq!(Book::load(&other.root).unwrap(), other_book);
        assert_eq!(Board::load(root).unwrap(), saved);

        let after_delete = book.remove(root, &frame, marks[0].mark_id).unwrap();
        assert!(!wanted.workbench[0].present(&after_delete));
        assert!(wanted.workbench[1].present(&after_delete));
        assert!(apply(saved.revision(), id, &marks).is_err());
        let backup = lib.backup(&project, None).unwrap();
        let restore = lib.restore(&backup).unwrap();
        let restored = Board::load(&restore.root).unwrap();
        assert_eq!(restored, saved);
        let restored_book = Book::load(&restore.root).unwrap();
        assert!(!restored.task(id).unwrap().workbench[0].present(&restored_book));
        assert!(restored.task(id).unwrap().workbench[1].present(&restored_book));
    }

    #[test]
    fn new_planner_character_recovers_catalog_commit_without_a_duplicate() {
        use crate::{characters::Catalog, gallery::Gallery, production::Route, projects::Library};
        use image::{Rgba, RgbaImage};
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::at(tmp.path().join("projects"));
        let project = lib.create("Creation").unwrap();
        let other = lib.create("Other project").unwrap();
        let root = &project.root;
        let catalog = Catalog::default().create(root, "Aster").unwrap();
        let decoy = catalog.active.clone().unwrap();
        let other_catalog = Catalog::default().create(&other.root, "Aster").unwrap();
        let files = ["red.png", "blue.png"].map(|n| tmp.path().join(n));
        for (i, file) in files.iter().enumerate() {
            RgbaImage::from_pixel(32, 24, Rgba([25, 30, 95 + i as u8, 255]))
                .save(file)
                .unwrap();
        }
        let (gallery, concept) = Gallery::open(root)
            .unwrap()
            .import(root, None, &files, Some("Aster front"), None)
            .unwrap();
        let entry = gallery.get(&concept).unwrap();
        let digest = entry.images[0].sha256.clone();
        let (board, (id, dep)) = Board::load(root)
            .unwrap()
            .update(root, |b| {
                let dep = task(b, "Inspect source")?;
                let id = task(b, "Aster")?;
                let step = b.new_id()?;
                let row = b.task_mut(id)?;
                row.dependencies.push(dep);
                row.checklist.push(Step {
                    id: step,
                    name: "Keep result".into(),
                    done: true,
                });
                row.progress = 31;
                Ok((id, dep))
            })
            .unwrap();
        let linked = board
            .update_concept_link(root, board.revision(), id, Some(&concept))
            .unwrap();
        let pinned = linked
            .update_source(
                root,
                linked.revision(),
                id,
                &concept,
                Some((&digest, entry.revision)),
            )
            .unwrap();
        let mut req = CharacterCreation {
            task_id: id,
            board_revision: pinned.revision(),
            concept_id: concept.clone(),
            concept_revision: entry.revision,
            image_sha256: digest.clone(),
            name: "Aster".into(),
        };
        let build =
            |r: &CharacterCreation| Board::create_character_from_task(root, &project.info.id, r);
        assert!(build(&req).err().unwrap().contains("dependency first"));
        assert!(Board::create_character_from_task(&other.root, &project.info.id, &req).is_err());
        let (ready, ()) = pinned
            .update(root, |b| {
                b.task_mut(dep)?.status = Status::Done;
                Ok(())
            })
            .unwrap();
        assert!(build(&req).is_err());
        req.board_revision = ready.revision();
        assert!(
            build(&CharacterCreation {
                name: " ".into(),
                ..req.clone()
            })
            .is_err()
        );

        let original = entry.images[0].path(root);
        let bytes = std::fs::read(&original).unwrap();
        std::fs::write(&original, b"tampered").unwrap();
        assert!(build(&req).is_err());
        std::fs::write(&original, &bytes).unwrap();
        assert_eq!(Catalog::open(root).unwrap(), catalog);
        assert!(
            Board::create_character_with_checkpoint(root, &project.info.id, &req, || Err(
                "Synthetic interruption after catalog commit".into()
            ))
            .err()
            .unwrap()
            .contains("Synthetic interruption")
        );
        let partial = Catalog::open(root).unwrap();
        let created = partial.planner_card_for(id).unwrap();
        let key = created.id.clone();
        assert_ne!(key, decoy);
        assert_eq!(partial.entries.len(), 2);
        assert_eq!(created.references.len(), 1);
        assert_eq!(
            std::fs::read(created.references[0].source(&created.path(root))).unwrap(),
            bytes
        );
        assert_eq!(Board::load(root).unwrap(), ready);

        assert!(
            build(&CharacterCreation {
                name: "Different".into(),
                ..req.clone()
            })
            .err()
            .unwrap()
            .contains("already created")
        );
        assert_eq!(Catalog::open(root).unwrap(), partial);
        let prepared = build(&req).unwrap();
        assert!(!prepared.created);
        assert_eq!(prepared.card_id, key);
        assert_eq!(prepared.catalog, partial);
        let mut expected = ready.task(id).unwrap().clone();
        expected.character_id = Some(key.clone());
        assert_eq!(prepared.board.task(id), Some(&expected));
        assert_eq!(Board::load(root).unwrap(), prepared.board);
        assert!(build(&req).is_err());
        assert!(
            build(&CharacterCreation {
                board_revision: prepared.board.revision(),
                ..req.clone()
            })
            .is_err()
        );
        assert_eq!(Catalog::open(root).unwrap(), partial);
        assert_eq!(partial.get(&decoy), catalog.get(&decoy));
        assert_eq!(Route::open(&created.path(root)).unwrap(), Route::default());
        assert_eq!(Gallery::open(root).unwrap(), gallery);
        assert_eq!(Catalog::open(&other.root).unwrap(), other_catalog);
    }

    #[test]
    fn planner_transfer_writes_one_existing_card_and_never_resets_a_saved_route() {
        use crate::{characters::Catalog, gallery::Gallery, production::Route, projects::Library};
        use image::{Rgba, RgbaImage};
        let tmp = tempfile::tempdir().unwrap();
        let library = Library::at(tmp.path().join("projects"));
        let project = library.create("Planner handoff").unwrap();
        let other = library.create("Independent").unwrap();
        let root = &project.root;
        let catalog = Catalog::default().create(root, "Aster").unwrap();
        let wanted = catalog.active.clone().unwrap();
        let catalog = catalog.create(root, "Aster").unwrap();
        let decoy = catalog.active.clone().unwrap();
        let files = ["red.png", "blue.png"].map(|n| tmp.path().join(n));
        for (i, path) in files.iter().enumerate() {
            RgbaImage::from_pixel(32, 24, Rgba([i as u8 * 80 + 20, 90, 150, 255]))
                .save(path)
                .unwrap();
        }
        let (gallery, concept) = Gallery::open(root)
            .unwrap()
            .import(root, None, &files, Some("Aster front"), None)
            .unwrap();
        let entry = gallery.get(&concept).unwrap();
        let a = entry.images[0].sha256.clone();
        let b = entry.images[1].sha256.clone();
        let v = entry.revision;
        let (board, (task_id, dependency)) = Board::load(root)
            .unwrap()
            .update(root, |board| {
                let dependency = task(board, "Review sketch")?;
                let id = task(board, "Fit outfit")?;
                let t = board.task_mut(id)?;
                t.dependencies.push(dependency);
                t.character_id = Some(wanted.clone());
                Ok((id, dependency))
            })
            .unwrap();
        let linked = board
            .update_concept_link(root, board.revision(), task_id, Some(&concept))
            .unwrap();
        let pinned = linked
            .update_source(root, linked.revision(), task_id, &concept, Some((&a, v)))
            .unwrap();
        let run = |current: &Board, card: &str, digest: &str| {
            Board::prepare_character(
                root,
                &project.info.id,
                CharacterPreparation {
                    task_id,
                    board_revision: current.revision(),
                    card_id: card,
                    concept_id: &concept,
                    concept_revision: v,
                    source_digest: digest,
                },
                true,
            )
        };
        assert!(
            run(&pinned, &wanted, &a)
                .err()
                .unwrap()
                .contains("dependency first")
        );
        assert!(
            Board::prepare_character(
                &other.root,
                &project.info.id,
                CharacterPreparation {
                    task_id,
                    board_revision: pinned.revision(),
                    card_id: &wanted,
                    concept_id: &concept,
                    concept_revision: v,
                    source_digest: &a,
                },
                true
            )
            .is_err()
        );
        let (ready, ()) = pinned
            .update(root, |board| {
                board.task_mut(dependency)?.status = Status::Done;
                Ok(())
            })
            .unwrap();
        assert!(run(&pinned, &wanted, &a).is_err());
        assert!(run(&ready, &decoy, &a).is_err());
        let target_path = catalog.get(&wanted).unwrap().path(root);
        crate::workspace::Review::default()
            .stage(&target_path, "unchanged.glb", &crate::glb::test_triangle(1))
            .unwrap();
        let review = std::fs::read(target_path.join("review.json")).unwrap();
        let source_path = entry.images[0].path(root);
        let original = std::fs::read(&source_path).unwrap();
        std::fs::write(&source_path, b"wrong bytes").unwrap();
        assert!(run(&ready, &wanted, &a).is_err());
        assert_eq!(Catalog::open(root).unwrap(), catalog);
        std::fs::write(&source_path, &original).unwrap();
        let prepared = run(&ready, &wanted, &a).unwrap();
        assert!(prepared.added);
        assert_eq!(prepared.completed, 0);
        let prepared = prepared.catalog;
        assert_eq!(prepared.active.as_deref(), Some(wanted.as_str()));
        assert_eq!(prepared.get(&decoy), catalog.get(&decoy));
        let sources = &prepared.get(&wanted).unwrap().references;
        assert_eq!(sources.len(), 1);
        assert_eq!(
            std::fs::read(sources[0].source(&target_path)).unwrap(),
            original
        );
        assert_eq!(
            std::fs::read(target_path.join("review.json")).unwrap(),
            review
        );
        assert_eq!(Gallery::open(root).unwrap(), gallery);
        assert_eq!(Board::load(root).unwrap(), ready);
        assert_eq!(Route::open(&target_path).unwrap(), Route::default());
        let route = Route::open(&target_path)
            .unwrap()
            .advance(&target_path, &[a.clone()])
            .unwrap();
        let replay = run(&ready, &wanted, &a).unwrap();
        assert_eq!(replay.catalog, prepared);
        assert!(!replay.added);
        assert_eq!(
            (replay.route_revision, replay.completed),
            (route.revision, 1)
        );
        let switched = ready
            .update_source(root, ready.revision(), task_id, &concept, Some((&b, v)))
            .unwrap();
        assert!(
            run(&switched, &wanted, &b)
                .err()
                .unwrap()
                .contains("different source")
        );
        assert_eq!(Route::open(&target_path).unwrap(), route);
        assert_eq!(Catalog::open(root).unwrap(), prepared);
    }

    #[test]
    fn survives_reload_and_never_overwrites_a_newer_writer() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let empty = Board::load(root).unwrap();
        let (board, id) = empty
            .update(root, |board| task(board, "Build rig"))
            .unwrap();
        assert_eq!(
            Board::load(root).unwrap().task(id).unwrap().name,
            "Build rig"
        );
        assert!(
            empty
                .update(root, |board| task(board, "Stale edit"))
                .is_err()
        );
        assert_eq!(Board::load(root).unwrap(), board);
        let second = tempfile::tempdir().unwrap();
        assert!(Board::load(second.path()).unwrap().tasks.is_empty());
    }
    #[test]
    fn exact_character_link_keeps_existing_task_state_and_is_revision_guarded() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let catalog = crate::characters::Catalog::default()
            .create(root, "Atelier")
            .unwrap();
        let character = catalog.active.as_deref().unwrap();
        let (board, id) = Board::default()
            .update(root, |b| {
                let id = task(b, "Rerender models")?;
                let step = b.new_id()?;
                let task = b.task_mut(id)?;
                task.status = Status::InProgress;
                task.progress = 43;
                task.checklist.push(Step {
                    id: step,
                    name: "Keep original".into(),
                    done: true,
                });
                Ok(id)
            })
            .unwrap();
        let (next, ()) = board
            .update(root, |b| b.set_character_link(root, id, Some(character)))
            .unwrap();
        let mut expected = board.task(id).unwrap().clone();
        expected.character_id = Some(character.into());
        assert_eq!(next.task(id), Some(&expected));
        assert_eq!(Board::load(root).unwrap(), next);
        assert!(
            board
                .update(root, |b| b.set_character_link(root, id, None))
                .is_err()
        );
        let (same, ()) = next
            .update(root, |b| b.set_character_link(root, id, Some(character)))
            .unwrap();
        assert_eq!(same, next);
        let (unlinked, ()) = same
            .update(root, |b| b.set_character_link(root, id, None))
            .unwrap();
        assert_eq!(unlinked.task(id), board.task(id));
    }
    #[test]
    fn blocks_unfinished_children_and_prerequisites_and_rejects_cycles() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (board, (parent, child, dependency)) = Board::default()
            .update(root, |b| {
                let p = task(b, "Publish")?;
                let c = task(b, "Check materials")?;
                let d = task(b, "Approve mesh")?;
                b.task_mut(p)?.dependencies.push(d);
                b.task_mut(c)?.parent_id = Some(p);
                Ok((p, c, d))
            })
            .unwrap();
        let complete = |board: &mut Board| {
            board.task_mut(parent)?.status = Status::Done;
            Ok(())
        };
        assert!(board.update(root, complete).is_err());
        assert!(
            board
                .update(root, |b| {
                    b.task_mut(dependency)?.dependencies.push(child);
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(Board::load(root).unwrap(), board);
        let (board, ()) = board
            .update(root, |b| {
                b.task_mut(child)?.status = Status::Done;
                b.task_mut(dependency)?.status = Status::Done;
                Ok(())
            })
            .unwrap();
        let (next, ()) = board.update(root, complete).unwrap();
        assert_eq!(next.progress(None), (3, 3));
    }
    #[test]
    fn preserves_archive_search_and_groups() {
        let archived_done = Task {
            name: "Old export".into(),
            status: Status::Done,
            archived: true,
            plan_id: Some(12),
            ..Task::default()
        };
        assert!(!Board::matches(&archived_done, None, "", View::Completed));
        assert!(Board::matches(&archived_done, None, "EXPORT", View::Active));
        assert!(Board::matches(&archived_done, Some(12), "", View::Archive));
        assert!(!Board::matches(
            &archived_done,
            Some(13),
            "EXPORT",
            View::All
        ));
    }
    #[test]
    fn milestone_links_and_idempotency_survive_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (board, (plan, first, final_id)) = Board::default()
            .update(root, |b| {
                let plan = b.new_id()?;
                let first = b.new_id()?;
                let final_id = b.new_id()?;
                b.plans.push(Plan {
                    id: plan,
                    name: "Release".into(),
                    milestones: vec![
                        Milestone {
                            id: first,
                            name: "Check assets".into(),
                            ..Milestone::default()
                        },
                        Milestone {
                            id: final_id,
                            name: "Ship".into(),
                            dependencies: vec![first],
                            ..Milestone::default()
                        },
                    ],
                    ..Plan::default()
                });
                b.mcp_creates.insert("plan:retry-key".into(), plan);
                Ok((plan, first, final_id))
            })
            .unwrap();
        assert_eq!(board.revision(), 1);
        assert!(
            board
                .update(root, |b| {
                    b.milestone_mut(plan, final_id)?.progress = 100;
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(Board::load(root).unwrap(), board);
        let (changed, ()) = board
            .update(root, |b| {
                b.milestone_mut(plan, first)?.progress = 100;
                b.milestone_mut(plan, final_id)?.progress = 100;
                Ok(())
            })
            .unwrap();
        assert_eq!(changed.revision(), 2);
        let reloaded = Board::load(root).unwrap();
        assert_eq!(reloaded.mcp_creates.get("plan:retry-key"), Some(&plan));
        assert_eq!(reloaded.milestone(plan, final_id).unwrap().progress, 100);
    }

    #[test]
    fn date_validation_handles_leap_years_and_utf8() {
        assert!(date("2000-02-29").is_ok());
        assert!(date("1900-02-29").is_err());
        assert!(date("2026-04-31").is_err());
        assert!(date("dé-🤔-04").is_err());
        assert!(date("").is_ok());
    }
}
