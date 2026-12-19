mod asset_job;
use crate::gallery::{Concept, Gallery};
use crate::{
    BG, LINE, MUTED, PANEL, Page, Studio, WHITE, button, panel,
    plan::{Board, Id, Milestone, Plan, Priority, Status, Step, Task, View},
    small, title,
};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, Window, div, prelude::*, px, relative,
    rgb,
};
use std::{path::PathBuf, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inspect {
    Task(Id),
    Plan(Id),
    Milestone(Id, Id),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit {
    Find,
    FindLink,
    NewPlan,
    PlanName(Id),
    PlanDescription(Id),
    NewTask(Option<Id>),
    NewCharacter(Id, u64, u64),
    TaskName(Id),
    TaskDescription(Id),
    TaskDate(Id),
    TaskProgress(Id),
    NewStep(Id),
    StepName(Id, Id),
    NewMilestone(Id),
    MilestoneName(Id, Id),
    MilestoneDate(Id, Id),
    MilestoneProgress(Id, Id),
}
impl Edit {
    fn title(self, language: crate::locale::Language) -> &'static str {
        let t = |en, ru| language.text(en, ru);
        match self {
            Self::Find => t("Search tasks", "Поиск задач"),
            Self::FindLink => t("Find a link target", "Поиск задачи для связи"),
            Self::NewPlan => t("New plan", "Новый план"),
            Self::PlanName(_) => t("Plan name", "Название плана"),
            Self::PlanDescription(_) => t("Plan description", "Описание плана"),
            Self::NewTask(_) => t("New task", "Новая задача"),
            Self::NewCharacter(..) => t("New character name", "Имя нового персонажа"),
            Self::TaskName(_) => t("Task name", "Название задачи"),
            Self::TaskDescription(_) => t("Task description", "Описание задачи"),
            Self::TaskProgress(_) => t("Task progress (0–100)", "Прогресс задачи (0–100)"),
            Self::TaskDate(_) => t("Due date (YYYY-MM-DD, or empty)", "Срок (ГГГГ-ММ-ДД или пусто)"),
            Self::NewStep(_) => t("New checklist item", "Новый пункт списка"),
            Self::StepName(_, _) => t("Checklist item", "Пункт списка"),
            Self::NewMilestone(_) => t("New milestone", "Новый этап плана"),
            Self::MilestoneName(_, _) => t("Milestone name", "Название этапа"),
            Self::MilestoneDate(_, _) => t("Milestone due date (YYYY-MM-DD, or empty)", "Срок этапа (ГГГГ-ММ-ДД или пусто)"),
            Self::MilestoneProgress(_, _) => t("Milestone progress (0–100)", "Прогресс этапа (0–100)"),
        }
    }
    fn multiline(self) -> bool {
        matches!(self, Self::PlanDescription(_) | Self::TaskDescription(_))
    }
}
struct Editor {
    field: Edit,
    value: String,
    replace: bool,
}
impl Editor {
    fn insert(&mut self, text: &str) {
        if self.replace {
            self.value.clear();
            self.replace = false;
        }
        let remaining = 4000usize.saturating_sub(self.value.chars().count());
        self.value.extend(
            text.chars()
                .filter(|c| !c.is_control() || (self.field.multiline() && *c == '\n'))
                .take(remaining),
        );
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choose {
    TaskPlan(Id),
    TaskMilestone(Id),
    TaskParent(Id),
    TaskDependencies(Id),
    TaskCharacter(Id, u64),
    TaskConcept(Id, u64),
    TaskSource(Id, u64, u64),
    MilestoneDependencies(Id, Id),
}
struct VerifiedSource {
    task: Id,
    board_revision: u64,
    concept_revision: u64,
    result: Result<(), String>,
}

struct WorkbenchDraft {
    project: String,
    revision: u64,
    marks: Vec<crate::plan::WorkbenchEvidence>,
}

#[derive(Default)]
pub struct PlannerUi {
    watching: bool,
    root: Option<PathBuf>,
    board: Option<Board>,
    concepts: Option<Result<Gallery, String>>,
    source_check: Option<VerifiedSource>,
    create_character: Option<crate::plan::CharacterCreation>,
    workbench_draft: Option<WorkbenchDraft>,
    asset_job: asset_job::State,
    mark_book: Option<Result<crate::workbench_marks::Book, String>>,
    plan: Option<Id>,
    view: View,
    query: String,
    link_query: String,
    page: usize,
    inspected: Option<Inspect>,
    choose: Option<Choose>,
    editor: Option<Editor>,
    focus: Option<FocusHandle>,
    note: Option<String>,
}

impl PlannerUi {
    pub(crate) fn remote_navigation_blocked(&self) -> bool {
        self.create_character.is_some() || self.workbench_draft.is_some()
            || self.choose.is_some() || self.editor.is_some() || self.asset_job.remote_navigation_blocked()
    }
}

impl Studio {
    pub(crate) fn begin_workbench_task_link(
        &mut self,
        project: String,
        marks: Vec<crate::plan::WorkbenchEvidence>,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::Tasks, cx);
        if self.page != Page::Tasks {
            return;
        }
        self.ensure_planner();
        self.reload_plan();
        let Some(board) = &self.planner.board else {
            return;
        };
        self.planner.workbench_draft = Some(WorkbenchDraft {
            project,
            revision: board.revision(),
            marks,
        });
        self.planner.plan = None;
        self.planner.view = View::Active;
        self.planner.query.clear();
        self.planner.page = 0;
        self.set_plan_inspection(None);
        self.planner.choose = None;
        self.planner.editor = None;
        cx.notify();
    }

    pub(crate) fn clear_workbench_task_draft(&mut self) {
        self.planner.workbench_draft = None;
    }

    fn attach_workbench_task_marks(&mut self, task: Id, cx: &mut Context<Self>) {
        if self.page != Page::Tasks
            || self.import_busy
            || self.chat.busy()
            || self.planner.inspected != Some(Inspect::Task(task))
        {
            return;
        }
        let (Some(draft), Some(root)) = (&self.planner.workbench_draft, &self.planner.root) else {
            return;
        };
        if self.catalog_root.as_ref() != Some(root) {
            return;
        }
        match Board::attach_workbench(root, &draft.project, draft.revision, task, &draft.marks) {
            Ok((board, added)) => {
                self.planner.board = Some(board);
                self.planner.mark_book = Some(crate::workbench_marks::Book::load(root));
                self.planner.workbench_draft = None;
                self.planner.note = Some(if added == 0 {
                    "Those marks are already attached to this task.".into()
                } else {
                    format!("Attached {added} Workbench mark(s) to this task.")
                });
            }
            Err(e) => self.planner.note = Some(e),
        }
        cx.notify();
    }

    fn ensure_planner(&mut self) {
        if self.planner.root != self.catalog_root {
            self.planner = PlannerUi {
                watching: self.planner.watching,
                root: self.catalog_root.clone(),
                ..PlannerUi::default()
            };
            self.reload_plan();
        }
    }
    fn watch_plan(&mut self, cx: &mut Context<Self>) {
        if self.planner.watching {
            return;
        }
        self.planner.watching = true;
        let worker = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            loop {
                worker.timer(Duration::from_millis(1250)).await;
                let query = entity.update(cx, |studio, _| {
                    (studio.page == Page::Tasks
                        && studio.planner.editor.is_none()
                        && !studio.import_busy
                        && !studio.chat.busy())
                    .then(|| {
                        (
                            studio.planner.root.clone(),
                            studio.planner.board.as_ref().map(Board::revision),
                            matches!(studio.planner.inspected, Some(Inspect::Task(_))),
                            match studio.planner.inspected {
                                Some(Inspect::Task(id)) => studio
                                    .planner
                                    .board
                                    .as_ref()
                                    .and_then(|b| b.task(id))
                                    .is_some_and(|t| !t.workbench.is_empty()),
                                _ => false,
                            },
                        )
                    })
                });
                let Ok(query) = query else { break };
                let Some((Some(root), revision, read_gallery, read_marks)) = query else {
                    continue;
                };
                let read = root.clone();
                let (result, gallery, marks) = worker
                    .spawn(async move {
                        (
                            Board::load(&read),
                            read_gallery.then(|| Gallery::open(&read)),
                            read_marks.then(|| crate::workbench_marks::Book::load(&read)),
                        )
                    })
                    .await;
                if entity
                    .update(cx, |studio, cx| {
                        let state = &mut studio.planner;
                        if studio.page == Page::Tasks
                            && state.editor.is_none()
                            && state.root.as_ref() == Some(&root)
                            && state.board.as_ref().map(Board::revision) == revision
                        {
                            if let Some(gallery) = gallery
                                && state.concepts.as_ref() != Some(&gallery)
                            {
                                state.concepts = Some(gallery);
                                cx.notify();
                            }
                            if let Some(marks) = marks
                                && state.mark_book.as_ref() != Some(&marks)
                            {
                                state.mark_book = Some(marks);
                                cx.notify();
                            }
                            match result {
                                Ok(board) if state.board.as_ref() != Some(&board) => {
                                    state.plan = state.plan.filter(|id| board.plan(*id).is_some());
                                    state.board = Some(board);
                                    state.note = None;
                                    cx.notify();
                                }
                                Err(error) if state.note.as_deref() != Some(error.as_str()) => {
                                    state.board = None;
                                    state.note = Some(error);
                                    cx.notify();
                                }
                                _ => {}
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn reload_plan(&mut self) {
        self.planner.note = None;
        self.planner.mark_book = None;
        self.planner.board =
            self.planner
                .root
                .as_deref()
                .and_then(|path| match Board::load(path) {
                    Ok(board) => Some(board),
                    Err(err) => {
                        self.planner.note = Some(err);
                        None
                    }
                });
        if let Some(board) = &self.planner.board {
            self.planner.plan = self.planner.plan.filter(|id| board.plan(*id).is_some());
        }
    }
    fn plan_change<R>(
        &mut self,
        f: impl FnOnce(&mut Board) -> Result<R, String>,
        cx: &mut Context<Self>,
    ) -> Option<R> {
        if self.import_busy || self.chat.busy() {
            return None;
        }
        let (Some(root), Some(board)) = (&self.planner.root, &self.planner.board) else {
            return None;
        };
        match board.update(root, f) {
            Ok((next, result)) => {
                self.planner.board = Some(next);
                self.planner.note = None;
                cx.notify();
                Some(result)
            }
            Err(err) => {
                self.planner.note = Some(err);
                cx.notify();
                None
            }
        }
    }

    pub fn open_planner_task(&mut self, id: Id, cx: &mut Context<Self>) {
        self.navigate(Page::Tasks, cx);
        if self.page != Page::Tasks {
            return;
        }
        self.ensure_planner();
        self.reload_plan();
        if self
            .planner
            .board
            .as_ref()
            .and_then(|b| b.task(id))
            .is_some()
        {
            self.set_plan_inspection(Some(Inspect::Task(id)));
            self.planner.choose = None;
        } else {
            self.planner.note = Some("Task no longer exists in this project.".into());
        }
        cx.notify();
    }

    fn planner_entry(
        &mut self,
        field: Edit,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() || self.planner.board.is_none() {
            return;
        }
        self.planner.editor = Some(Editor {
            field,
            value,
            replace: false,
        });
        self.planner.note = None;
        let focus = self.planner.focus.get_or_insert_with(|| cx.focus_handle());
        window.focus(focus);
        cx.notify();
    }

    fn save_planner_entry(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.planner.editor else {
            return;
        };
        let field = editor.field;
        let value = editor.value.trim().to_owned();
        if let Edit::NewCharacter(task, revision, concept_revision) = field {
            self.begin_character_confirmation(task, revision, concept_revision, value, cx);
            return;
        }
        if matches!(field, Edit::Find | Edit::FindLink) {
            if field == Edit::Find {
                self.planner.query = value;
                self.planner.page = 0;
            } else {
                self.planner.link_query = value;
            }
            self.planner.editor = None;
            cx.notify();
            return;
        }
        let result = self.plan_change(
            move |b| {
                let mut inspect = None;
                match field {
                    Edit::Find | Edit::FindLink | Edit::NewCharacter(..) => {}
                    Edit::NewPlan => {
                        let id = b.new_id()?;
                        b.plans.push(Plan {
                            id,
                            name: value,
                            ..Plan::default()
                        });
                        inspect = Some(Inspect::Plan(id));
                    }
                    Edit::PlanName(id) => b.plan_mut(id)?.name = value,
                    Edit::PlanDescription(id) => b.plan_mut(id)?.description = value,
                    Edit::NewTask(plan_id) => {
                        let id = b.new_id()?;
                        b.tasks.push(Task {
                            id,
                            name: value,
                            plan_id,
                            ..Task::default()
                        });
                        inspect = Some(Inspect::Task(id));
                    }
                    Edit::TaskName(id) => b.task_mut(id)?.name = value,
                    Edit::TaskDescription(id) => b.task_mut(id)?.description = value,
                    Edit::TaskDate(id) => b.task_mut(id)?.due = value,
                    Edit::TaskProgress(id) => {
                        let task = b.task_mut(id)?;
                        task.progress = value
                            .parse::<u8>()
                            .map_err(|_| "Enter a whole number between 0 and 100.")?;
                    }
                    Edit::NewStep(task) => {
                        let id = b.new_id()?;
                        b.task_mut(task)?.checklist.push(Step {
                            id,
                            name: value,
                            done: false,
                        });
                    }
                    Edit::StepName(task, step) => {
                        b.task_mut(task)?
                            .checklist
                            .iter_mut()
                            .find(|v| v.id == step)
                            .ok_or("Checklist item no longer exists.")?
                            .name = value;
                    }
                    Edit::NewMilestone(plan) => {
                        let id = b.new_id()?;
                        b.plan_mut(plan)?.milestones.push(Milestone {
                            id,
                            name: value,
                            ..Milestone::default()
                        });
                        inspect = Some(Inspect::Milestone(plan, id));
                    }
                    Edit::MilestoneName(plan, id) => b.milestone_mut(plan, id)?.name = value,
                    Edit::MilestoneDate(plan, id) => b.milestone_mut(plan, id)?.due = value,
                    Edit::MilestoneProgress(plan, id) => {
                        b.milestone_mut(plan, id)?.progress = value
                            .parse::<u8>()
                            .map_err(|_| "Enter a whole number between 0 and 100.")?;
                    }
                }
                Ok(inspect)
            },
            cx,
        );
        if let Some(inspect) = result {
            self.planner.editor = None;
            if let Some(inspect) = inspect {
                self.set_plan_inspection(Some(inspect));
                self.planner.choose = None;
                if let Inspect::Plan(id) = inspect {
                    self.planner.plan = Some(id);
                    self.planner.page = 0;
                }
            }
            cx.notify();
        }
    }

    fn plan_editor(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = |en, ru| self.language.text(en, ru);
        let editor = self.planner.editor.as_ref()?;
        let focus = self.planner.focus.as_ref()?;
        let visible = if editor.value.is_empty() {
            t("Type a value…", "Введи значение…").to_owned()
        } else if editor.value.chars().count() > 420 {
            let tail: Vec<_> = editor.value.chars().rev().take(420).collect();
            format!("…{}", tail.into_iter().rev().collect::<String>())
        } else {
            editor.value.clone()
        };
        Some(
            panel()
                .p_3()
                .gap_2()
                .flex_shrink_0()
                .child(title(editor.field.title(self.language)))
                .child(
                    div()
                        .id("plan-editor-input")
                        .track_focus(focus)
                        .px_2()
                        .py_2()
                        .min_h(px(35.))
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(if editor.replace { 0x464646 } else { BG }))
                        .text_color(rgb(if editor.value.is_empty() {
                            MUTED
                        } else {
                            WHITE
                        }))
                        .child(visible)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, _| {
                                if let Some(focus) = &s.planner.focus {
                                    w.focus(focus);
                                }
                            }),
                        )
                        .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                            let k = &e.keystroke;
                            let ctrl = k.modifiers.control || k.modifiers.platform;
                            if k.key == "escape" {
                                s.planner.editor = None;
                                s.planner.note = None;
                            } else if k.key == "enter" && !k.modifiers.shift {
                                s.save_planner_entry(cx);
                            } else if let Some(editor) = &mut s.planner.editor {
                                if ctrl && k.key == "a" {
                                    editor.replace = true;
                                } else if ctrl && k.key == "v" {
                                    if let Some(paste) =
                                        cx.read_from_clipboard().and_then(|item| item.text())
                                    {
                                        editor.insert(&paste);
                                    }
                                } else if k.key == "backspace" {
                                    if editor.replace {
                                        editor.value.clear();
                                        editor.replace = false;
                                    } else {
                                        editor.value.pop();
                                    }
                                } else if k.key == "enter" && k.modifiers.shift {
                                    editor.insert("\n");
                                } else if !ctrl && !k.modifiers.alt {
                                    if let Some(ch) = &k.key_char {
                                        editor.insert(ch);
                                    } else if k.key == "space" {
                                        editor.insert(" ");
                                    }
                                }
                            }
                            cx.stop_propagation();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .flex_wrap()
                        .child(button("plan-input-save", t("Save", "Сохранить"), true, cx, |s, cx| {
                            s.save_planner_entry(cx)
                        }))
                        .child(button("plan-input-cancel", t("Cancel", "Отмена"), false, cx, |s, cx| {
                            s.planner.editor = None;
                            s.planner.note = None;
                            cx.notify();
                        }))
                        .child(small(if editor.field.multiline() {
                            t("Enter saves · Shift+Enter adds a line · Esc cancels", "Enter сохраняет, Shift+Enter добавляет строку, Esc отменяет")
                        } else {
                            t("Enter saves · Esc cancels", "Enter сохраняет, Esc отменяет")
                        })),
                ),
        )
    }

    pub fn plan_page(&mut self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        self.ensure_planner();
        self.maintain_planner_asset_job(cx);
        self.watch_plan(cx);
        let mut page = div().flex().flex_col().size_full().gap_3().child(
            panel()
                .p_3()
                .gap_2()
                .flex_shrink_0()
                .child(title(t("Planning", "План")))
                .child(small(
                    t("PROJECT TASKS / plans, milestones, checklists and dependencies", "ЗАДАЧИ ПРОЕКТА / планы, этапы, чек-листы и зависимости"),
                ))
                .children(self.planner.board.as_ref().map(|b| {
                    let filter = self.planner.plan;
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(edit_button(
                            "new-plan-task",
                            t("+ Task", "+ Задача"),
                            true,
                            Edit::NewTask(filter),
                            String::new(),
                            cx,
                        ))
                        .child(edit_button(
                            "new-plan-group",
                            t("+ Plan", "+ План"),
                            false,
                            Edit::NewPlan,
                            String::new(),
                            cx,
                        ))
                        .child(edit_button(
                            "find-plan-task",
                            if self.planner.query.is_empty() {
                                t("Search tasks…", "Поиск задач…").to_string()
                            } else {
                                format!("{}: {}", t("Search", "Поиск"), clip(&self.planner.query, 45))
                            },
                            false,
                            Edit::Find,
                            self.planner.query.clone(),
                            cx,
                        ))
                        .children((!self.planner.query.is_empty()).then(|| {
                            button("plan-search-clear", t("Clear", "Очистить"), false, cx, |s, cx| {
                                s.planner.query.clear();
                                s.planner.page = 0;
                                cx.notify();
                            })
                        }))
                        .child(button("plan-refresh", t("Reload", "Обновить"), false, cx, |s, cx| {
                            s.reload_plan();
                            cx.notify();
                        }))
                        .child(small(progress_text(b.progress(filter))))
                })),
        );
        if let Some(editor) = self.plan_editor(cx) {
            page = page.child(editor);
        }
        if let Some(note) = &self.planner.note {
            page = page.child(panel().p_3().flex_shrink_0().child(small(note.clone())));
        }
        let Some(board) = &self.planner.board else {
            return page.child(
                panel()
                    .p_4()
                    .gap_2()
                    .child(small(if self.planner.root.is_none() {
                        t("Open a project to use Planning.", "Открой проект, чтобы работать с планом.")
                    } else {
                        t("The saved plan could not be opened. Existing data has not been changed.", "Не удалось открыть сохранённый план. Данные не изменены.")
                    }))
                    .child(button("retry-load-plan", t("Reload", "Обновить"), false, cx, |s, cx| {
                        s.reload_plan();
                        cx.notify();
                    })),
            );
        };
        if let Some(draft) = &self.planner.workbench_draft {
            let stale = draft.revision != board.revision();
            page = page.child(
                panel()
                    .p_2()
                    .gap_1()
                    .flex_shrink_0()
                    .child(title(format!(
                        "Attach {} Workbench mark(s)",
                        draft.marks.len()
                    )))
                    .child(small(if stale {
                        t("The plan changed. Reload this selection, then choose the task again.", "План изменился. Обнови выбор и снова выбери задачу.")
                    } else {
                        t("Choose the task below, then confirm in its inspector. No model is changed.", "Выбери задачу ниже и подтверди в её карточке. Модель не изменится.")
                    }))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .children(stale.then(|| {
                                button(
                                    "refresh-workbench-draft",
                                    t("Reload selection", "Обновить выбор"),
                                    false,
                                    cx,
                                    |s, cx| {
                                        s.reload_plan();
                                        if let (Some(b), Some(d)) =
                                            (&s.planner.board, &mut s.planner.workbench_draft)
                                        {
                                            d.revision = b.revision();
                                        }
                                        s.set_plan_inspection(None);
                                        cx.notify();
                                    },
                                )
                            }))
                            .child(button(
                                "cancel-workbench-draft",
                                t("Cancel", "Отмена"),
                                false,
                                cx,
                                |s, cx| {
                                    s.clear_workbench_task_draft();
                                    cx.notify();
                                },
                            )),
                    ),
            );
        }
        let current = self.planner.plan;
        let mut groups = div()
            .id("plan-filter-scroll")
            .flex()
            .gap_2()
            .overflow_x_scroll()
            .child(button(
                "all-plan-groups",
                t("All plans", "Все планы"),
                current.is_none(),
                cx,
                |s, cx| {
                    s.planner.plan = None;
                    s.planner.page = 0;
                    s.planner.choose = None;
                    cx.notify();
                },
            ));
        for item in &board.plans {
            let id = item.id;
            groups = groups.child(button(
                ("plan-group", id as usize),
                clip(&item.name, 32),
                current == Some(id),
                cx,
                move |s, cx| {
                    s.planner.plan = Some(id);
                    s.planner.page = 0;
                    s.set_plan_inspection(Some(Inspect::Plan(id)));
                    s.planner.choose = None;
                    cx.notify();
                },
            ));
        }
        let mut views = div().flex().gap_2().items_center();
        for (index, (view, label)) in View::VALUES.into_iter().enumerate() {
            views = views.child(button(
                ("plan-view", index),
                label,
                self.planner.view == view,
                cx,
                move |s, cx| {
                    s.planner.view = view;
                    s.planner.page = 0;
                    cx.notify();
                },
            ));
        }
        let mut list = div()
            .id("plan-task-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll();
        const PAGE_SIZE: usize = 100;
        let tasks: Vec<_> = board
            .tasks
            .iter()
            .filter(|task| Board::matches(task, current, &self.planner.query, self.planner.view))
            .collect();
        let count = tasks.len();
        let pages = count.div_ceil(PAGE_SIZE).max(1);
        let page_index = self.planner.page.min(pages - 1);
        let mut pager = div().flex().gap_1().items_center();
        if pages > 1 {
            pager = pager
                .child(small(format!("{} {}/{}", t("Page", "Страница"), page_index + 1, pages)))
                .children((page_index > 0).then(|| {
                    button("plan-prev", t("Previous", "Назад"), false, cx, move |s, cx| {
                        s.planner.page = page_index - 1;
                        cx.notify();
                    })
                }))
                .children((page_index + 1 < pages).then(|| {
                    button("plan-next", t("Next", "Дальше"), false, cx, move |s, cx| {
                        s.planner.page = page_index + 1;
                        cx.notify();
                    })
                }));
        }
        for task in tasks
            .into_iter()
            .skip(page_index * PAGE_SIZE)
            .take(PAGE_SIZE)
        {
            let id = task.id;
            let done = task.status == Status::Done;
            let steps = task.checklist.iter().filter(|v| v.done).count();
            let line = format!(
                "{} · {}{}{}{}",
                task.status.label(),
                task.priority.label(),
                if task.due.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", task.due)
                },
                if task.checklist.is_empty() {
                    String::new()
                } else {
                    format!(" · {steps}/{} items", task.checklist.len())
                },
                if task.archived { " · Archived" } else { "" },
            );
            let line = if self.planner.workbench_draft.is_some() {
                let plan = task
                    .plan_id
                    .and_then(|id| board.plan(id))
                    .map(|p| p.name.as_str())
                    .unwrap_or("No plan");
                format!("{line} · {plan} · Task #{id}")
            } else {
                line
            };
            let selected = self.planner.inspected == Some(Inspect::Task(id));
            list = list.child(
                panel()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .flex_shrink_0()
                    .border_color(rgb(if selected { 0xa2a2a2 } else { LINE }))
                    .child(button(
                        ("task-done", id as usize),
                        if done { "[x]" } else { "[ ]" },
                        done,
                        cx,
                        move |s, cx| {
                            s.plan_change(
                                |b| {
                                    let task = b.task_mut(id)?;
                                    task.status = if done { Status::Todo } else { Status::Done };
                                    task.progress = if done { 0 } else { 100 };
                                    Ok(())
                                },
                                cx,
                            );
                        },
                    ))
                    .child(
                        div()
                            .id(("task-card", id as usize))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .p_1()
                            .cursor_pointer()
                            .child(div().text_size(px(14.)).child(task.name.clone()))
                            .child(small(line))
                            .children(
                                (!task.description.is_empty())
                                    .then(|| small(clip(&task.description, 120))),
                            )
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.set_plan_inspection(Some(Inspect::Task(id)));
                                s.planner.choose = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        if count == 0 {
            list = list.child(
                panel()
                    .p_4()
                    .gap_1()
                    .flex_shrink_0()
                    .child(title(if board.tasks.is_empty() {
                        "No tasks yet"
                    } else {
                        "No matching tasks"
                    }))
                    .child(small(if board.tasks.is_empty() {
                        "Create a task to start planning."
                    } else {
                        "Try another view, plan, or search."
                    })),
            );
        }
        page.child(
            panel()
                .p_2()
                .gap_2()
                .flex_shrink_0()
                .child(groups)
                .child(views.child(small(format!("{count} tasks"))).child(pager)),
        )
        .child(
            div()
                .flex()
                .gap_3()
                .flex_1()
                .min_h_0()
                .child(list)
                .children(self.plan_inspector(board, cx)),
        )
    }

    fn plan_inspector(&self, board: &Board, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        let inspect = self.planner.inspected?;
        let subject = match inspect {
            Inspect::Task(id) => board.task(id)?.name.clone(),
            Inspect::Plan(id) => board.plan(id)?.name.clone(),
            Inspect::Milestone(plan, milestone) => board.milestone(plan, milestone)?.name.clone(),
        };
        let id_label = match inspect {
            Inspect::Task(_) => "TASK",
            Inspect::Plan(_) => "PLAN",
            Inspect::Milestone(_, _) => "MILESTONE",
        };
        let mut body = panel()
            .w(px(450.))
            .max_w(relative(0.55))
            .flex_shrink_0()
            .min_h_0()
            .p_3()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(small(id_label))
                    .child(button(
                        "close-plan-inspector",
                        "Close",
                        false,
                        cx,
                        |s, cx| {
                            s.set_plan_inspection(None);
                            s.planner.choose = None;
                            cx.notify();
                        },
                    )),
            )
            .child(title(subject));
        if let Some(mode) = self.planner.choose {
            body = body.child(self.link_choices(board, mode, cx));
        }
        body = match inspect {
            Inspect::Task(id) => self.task_inspector(body, board, board.task(id)?, cx),
            Inspect::Plan(id) => self.group_inspector(body, board, board.plan(id)?, cx),
            Inspect::Milestone(plan, milestone) => {
                self.milestone_inspector(body, board, plan, board.milestone(plan, milestone)?, cx)
            }
        };
        Some(body.id("plan-inspector").overflow_y_scroll())
    }

    fn production_link_panel(&self, b: &Board, task: &Task, cx: &mut Context<Self>) -> Div {
        let id = task.id;
        let revision = b.revision();
        let card = task.character_id.as_deref();
        let linked = card.and_then(|id| self.catalog.get(id));
        let archived = card.and_then(|id| self.catalog.archived_entries().find(|c| c.id == id));
        let description = match (linked, archived, card) {
            (Some(card), _, _) => format!("{} · {}", card.name, card.id),
            (_, Some(card), _) => format!("Archived · {} · {}", card.name, card.id),
            (_, _, Some(id)) => format!("Linked card unavailable · {id}"),
            _ => "No character linked".into(),
        };
        let section = panel()
            .p_2()
            .gap_1()
            .child(small("CHARACTER PRODUCTION"))
            .child(small(description));
        if self.project.is_none() {
            return section.child(small("Open a managed project to link production."));
        }
        if archived.is_some() {
            return section.child(small("Restore this card from Characters to resume production. The task is still linked."));
        }
        if let Err(reason) = b.check_character_handoff(task) {
            return section.child(small(reason));
        }
        section.child(
            div()
                .flex()
                .gap_1()
                .flex_wrap()
                .children(linked.map(|card| {
                    let card = card.id.clone();
                    button(
                        "open-task-production",
                        "Open production",
                        true,
                        cx,
                        move |s, cx| {
                            s.open_task_production(id, revision, &card, cx);
                        },
                    )
                }))
                .child(choose_button(
                    "choose-task-character",
                    if card.is_some() {
                        "Change character…"
                    } else {
                        "Link character…"
                    },
                    Choose::TaskCharacter(id, revision),
                    cx,
                )),
        )
    }

    fn set_task_character(
        &mut self,
        task: Id,
        revision: u64,
        card: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.page != Page::Tasks
            || self.planner.root.as_ref() != Some(&root)
            || self.planner.inspected != Some(Inspect::Task(task))
            || self.planner.choose != Some(Choose::TaskCharacter(task, revision))
        {
            return;
        }
        if self
            .plan_change(
                |b| {
                    if b.revision() != revision {
                        return Err("Plan changed. Close the picker and choose again.".into());
                    }
                    b.set_character_link(&root, task, card)
                },
                cx,
            )
            .is_some()
        {
            self.planner.choose = None;
            cx.notify();
        }
    }

    fn open_task_production(
        &mut self,
        task: Id,
        revision: u64,
        card: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.page != Page::Tasks
            || self.planner.root.as_ref() != Some(&root)
            || self.planner.inspected != Some(Inspect::Task(task))
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        let result = (|| {
            let b = Board::load(&root)?;
            let task = b.task(task).ok_or("Task no longer exists.")?;
            if b.revision() != revision || task.character_id.as_deref() != Some(card) {
                return Err("Plan changed. Reload the task before opening production.".into());
            }
            b.check_character_handoff(task)?;
            crate::characters::check_link_target(&root, card)
        })();
        match result {
            Ok(catalog) => {
                self.catalog = catalog;
                self.activate_character_from_plan(card, cx);
                if self.page == Page::Characters
                    && self.in_character_scope()
                    && self.catalog.active.as_deref() == Some(card)
                {
                    self.open_production(cx);
                } else {
                    self.planner.note = self
                        .status
                        .take()
                        .or_else(|| Some("Could not open the linked character.".into()));
                }
            }
            Err(err) => self.planner.note = Some(err),
        }
        cx.notify();
    }

    fn concept_link_panel(&self, b: &Board, task: &Task, cx: &mut Context<Self>) -> Div {
        let task_id = task.id;
        let revision = b.revision();
        let gallery = self.planner.concepts.as_ref();
        let linked = task.concept_id.as_deref();
        let mut active = false;
        let label = match (linked, gallery) {
            (None, _) => "No Gallery concept linked".into(),
            (Some(id), Some(Ok(book))) => match book.get(id) {
                Some(c) if c.archived => format!("Archived concept: {} · {id}", clip(&c.name, 40)),
                Some(c) => {
                    active = true;
                    format!("{} · {id}", clip(&c.name, 40))
                }
                None => format!("Linked concept missing · {id}"),
            },
            (Some(id), Some(Err(_))) => format!("Gallery unavailable · {id}"),
            (Some(id), None) => format!("Checking linked concept · {id}"),
        };
        let mut actions = div().flex().gap_1().flex_wrap();
        if let Some(key) = linked.filter(|_| active).map(str::to_owned) {
            actions = actions.child(button(
                "open-task-concept",
                "Open in Gallery",
                true,
                cx,
                move |s, cx| s.open_task_concept(task_id, revision, &key, cx),
            ));
        }
        if self.project.is_some()
            && !task.archived
            && !matches!(task.status, Status::Done | Status::Cancelled)
        {
            actions = actions.child(choose_button(
                "choose-task-concept",
                if linked.is_some() {
                    "Change concept…"
                } else {
                    "Link concept…"
                },
                Choose::TaskConcept(task_id, revision),
                cx,
            ));
        }
        let concept = gallery
            .and_then(|g| g.as_ref().ok())
            .and_then(|g| linked.and_then(|id| g.get(id)));
        panel()
            .p_2()
            .gap_1()
            .child(small("GALLERY CONCEPT"))
            .child(small(label))
            .child(actions)
            .children(linked.map(|_| self.task_source_panel(b, task, concept, cx)))
    }

    fn task_source_panel(
        &self,
        b: &Board,
        t: &Task,
        concept: Option<&Concept>,
        cx: &mut Context<Self>,
    ) -> Div {
        let task = t.id;
        let board_revision = b.revision();
        let image = t.source.as_ref().and_then(|p| {
            concept
                .filter(|c| !c.archived)?
                .images
                .iter()
                .find(|i| i.sha256 == p.image_sha256)
        });
        let checked = self
            .planner
            .source_check
            .as_ref()
            .filter(|check| {
                check.task == task
                    && check.board_revision == board_revision
                    && concept.is_some_and(|c| !c.archived && c.revision == check.concept_revision)
            })
            .map(|check| &check.result);
        let label = match (t.source.as_ref(), image, checked) {
            (None, _, _) => "No source image selected".into(),
            (Some(p), None, _) => format!("Pinned source unavailable · {}…", &p.image_sha256[..12]),
            (_, Some(i), Some(Ok(()))) => format!(
                "Verified at last check · {} · {}…",
                clip(&i.name, 32),
                &i.sha256[..12]
            ),
            (_, Some(i), Some(Err(e))) => {
                format!("Source failed verification · {} · {e}", clip(&i.name, 32))
            }
            (_, Some(i), None) => format!(
                "Not verified this session · {} · {}…",
                clip(&i.name, 32),
                &i.sha256[..12]
            ),
        };
        let mut actions = div().flex().gap_1().flex_wrap();
        if let Some(c) = concept.filter(|c| !c.archived) {
            let version = c.revision;
            if !t.archived
                && !matches!(t.status, Status::Done | Status::Cancelled)
                && !c.images.is_empty()
            {
                actions = actions.child(choose_button(
                    "choose-task-source",
                    if t.source.is_some() {
                        "Change source…"
                    } else {
                        "Choose source…"
                    },
                    Choose::TaskSource(task, board_revision, version),
                    cx,
                ));
            }
            if image.is_some() {
                actions = actions.child(button(
                    "verify-task-source",
                    "Verify source",
                    true,
                    cx,
                    move |s, cx| s.check_task_source(task, board_revision, version, cx),
                ));
            }
        }
        if t.source.is_some()
            && !t.archived
            && !matches!(t.status, Status::Done | Status::Cancelled)
        {
            actions = actions.child(button(
                "clear-task-source",
                "Clear source",
                false,
                cx,
                move |s, cx| s.write_task_source(task, board_revision, None, cx),
            ));
        }
        let handoff = if b.check_character_handoff(t).is_ok() {
            if let (Some(c), Some(image), Some(card)) = (
                concept,
                image,
                t.character_id
                    .as_deref()
                    .and_then(|id| self.catalog.get(id)),
            ) {
                let key = card.id.clone();
                let concept_id = c.id.clone();
                let revision = c.revision;
                let digest = image.sha256.clone();
                Some(
                    button(
                        "prepare-task-character",
                        "Use source & open production",
                        true,
                        cx,
                        move |s, cx| {
                            s.prepare_task_character(
                                task,
                                board_revision,
                                &key,
                                &concept_id,
                                revision,
                                &digest,
                                cx,
                            );
                        },
                    )
                    .into_any_element(),
                )
            } else {
                None
            }
        } else {
            None
        };
        let archived_creation = self.catalog.archived_entries().any(|c| {
            c.planner_origin.as_ref().is_some_and(|origin| origin.task_id == task)
        });
        if t.character_id.is_none() && archived_creation {
            actions = actions.child(small("A card was already created for this task and archived. Restore it instead of creating another."));
        }
        let create = if t.character_id.is_none() && !archived_creation && b.check_character_handoff(t).is_ok() {
            if let (Some(c), Some(image)) = (concept, image) {
                let receipt = self
                    .catalog
                    .planner_card_for(task)
                    .and_then(|c| c.planner_origin.as_ref());
                let name = receipt
                    .map(|r| r.requested_name.clone())
                    .unwrap_or_else(|| t.name.chars().take(64).collect());
                let pending = self.planner.create_character.as_ref().filter(|p| {
                    p.task_id == task
                        && p.board_revision == board_revision
                        && p.concept_id == c.id
                        && p.concept_revision == c.revision
                        && p.image_sha256 == image.sha256
                });
                if let Some(p) = pending {
                    let request = p.clone();
                    Some(
                        panel()
                            .p_2()
                            .gap_1()
                            .child(small(format!("Create character: {}", p.name)))
                            .child(small(format!(
                                "From {} · {}…",
                                clip(&image.name, 32),
                                &image.sha256[..12]
                            )))
                            .child(small(
                                "Opens Source artwork. No generation or automatic approval.",
                            ))
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .child(button(
                                        "confirm-new-task-character",
                                        if receipt.is_some() {
                                            "Recover & open"
                                        } else {
                                            "Create & open"
                                        },
                                        true,
                                        cx,
                                        move |s, cx| {
                                            s.confirm_new_task_character(request.clone(), cx)
                                        },
                                    ))
                                    .child(button(
                                        "cancel-new-task-character",
                                        "Cancel",
                                        false,
                                        cx,
                                        |s, cx| {
                                            s.planner.create_character = None;
                                            cx.notify();
                                        },
                                    )),
                            ),
                    )
                } else {
                    let label = if receipt.is_some() {
                        "Finish creating character…"
                    } else {
                        "Create character from source…"
                    };
                    Some(panel().p_1().child(edit_button(
                        "new-character-from-task",
                        label,
                        true,
                        Edit::NewCharacter(task, board_revision, c.revision),
                        name,
                        cx,
                    )))
                }
            } else {
                None
            }
        } else {
            None
        };
        let blocker = b
            .check_character_handoff(t)
            .err()
            .map(|reason| format!("Start blocked: {reason}"));
        let source_missing = if t.source.is_some() && image.is_none() {
            Some("The pinned frame no longer belongs to an active linked concept.")
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .child(small(label))
            .children(source_missing.map(small))
            .children(blocker.map(small))
            .child(actions)
            .children(handoff)
            .children(create)
    }

    fn plan_source_scope(&self, task: Id, revision: u64) -> Option<(PathBuf, &Board)> {
        let root = self.project.as_ref()?.root.clone();
        let board = self.planner.board.as_ref()?;
        (self.page == Page::Tasks
            && self.planner.root.as_ref() == Some(&root)
            && self.planner.inspected == Some(Inspect::Task(task))
            && board.revision() == revision
            && !self.import_busy
            && !self.chat.busy())
        .then_some((root, board))
    }

    fn begin_character_confirmation(
        &mut self,
        task: Id,
        revision: u64,
        concept_revision: u64,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if name.trim().is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control)
        {
            self.planner.note = Some("Use a character name of 1–64 visible characters.".into());
            cx.notify();
            return;
        }
        let result = (|| {
            let (_, board) = self
                .plan_source_scope(task, revision)
                .ok_or("The task changed. Reopen it.")?;
            let item = board.task(task).ok_or("Task no longer exists.")?;
            if item.character_id.is_some() {
                return Err("The task already has a character.".into());
            }
            board.check_character_handoff(item)?;
            let id = item
                .concept_id
                .as_deref()
                .ok_or("Link a Gallery concept first.")?;
            let digest = &item
                .source
                .as_ref()
                .ok_or("Choose a Gallery source first.")?
                .image_sha256;
            let concept = self
                .planner
                .concepts
                .as_ref()
                .and_then(|g| g.as_ref().ok())
                .and_then(|g| g.get(id))
                .ok_or("The linked concept is no longer available.")?;
            if concept.archived
                || concept.revision != concept_revision
                || !concept.images.iter().any(|i| i.sha256 == *digest)
            {
                return Err("The linked Gallery source changed. Reopen the confirmation.".into());
            }
            Ok(crate::plan::CharacterCreation {
                task_id: task,
                board_revision: revision,
                concept_id: id.into(),
                concept_revision,
                image_sha256: digest.clone(),
                name,
            })
        })();
        self.planner.editor = None;
        self.planner.create_character = None;
        match result {
            Ok(request) => {
                self.planner.note = None;
                self.planner.create_character = Some(request);
            }
            Err(error) => self.planner.note = Some(error),
        }
        cx.notify();
    }

    fn confirm_new_task_character(
        &mut self,
        request: crate::plan::CharacterCreation,
        cx: &mut Context<Self>,
    ) {
        if self.planner.create_character.as_ref() != Some(&request) {
            return;
        }
        let Some((root, _)) = self.plan_source_scope(request.task_id, request.board_revision)
        else {
            return;
        };
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let project_id = project.info.id.clone();
        let scope = root.clone();
        self.planner.create_character = None;
        self.import_busy = true;
        self.status = None;
        self.planner.note = Some("Verifying the source and preparing the character…".into());
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let result = Board::create_character_from_task(&root, &project_id, &request);
            let fresh = if result.is_err() {
                crate::characters::Catalog::open(&root).ok()
            } else {
                None
            };
            (result, fresh)
        });
        cx.spawn(async move |entity, cx| {
            let (result, fresh) = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() != Some(&scope) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(saved) => {
                        s.planner.board = Some(saved.board);
                        s.planner.note = None;
                        s.catalog = saved.catalog;
                        s.activate_character_from_plan(&saved.card_id, cx);
                        if s.page == Page::Characters
                            && s.in_character_scope()
                            && s.catalog.active.as_deref() == Some(&saved.card_id)
                        {
                            s.open_production(cx);
                            s.status = Some(
                                if saved.created {
                                    "Character created and linked. Opened Source artwork."
                                } else {
                                    "Recovered the existing character and linked the task."
                                }
                                .into(),
                            );
                        } else {
                            s.planner.note =
                                Some("Character linked, but the route view could not open.".into());
                        }
                    }
                    Err(error) => {
                        if let Some(catalog) = fresh {
                            s.catalog = catalog;
                        }
                        s.planner.note = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_task_character(
        &mut self,
        task: Id,
        revision: u64,
        card_id: &str,
        concept_id: &str,
        version: u64,
        digest: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((root, _)) = self.plan_source_scope(task, revision) else {
            return;
        };
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let project_id = project.info.id.clone();
        let card = card_id.to_owned();
        let chosen = card.clone();
        let concept = concept_id.to_owned();
        let digest = digest.to_owned();
        let scope = root.clone();
        self.import_busy = true;
        self.status = None;
        self.planner.note = Some("Verifying and preparing the source for this character…".into());
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            Board::prepare_character(
                &root,
                &project_id,
                crate::plan::CharacterPreparation {
                    task_id: task,
                    board_revision: revision,
                    card_id: &card,
                    concept_id: &concept,
                    concept_revision: version,
                    source_digest: &digest,
                },
                true,
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() != Some(&scope) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(prepared) => {
                        let added = prepared.added;
                        s.catalog = prepared.catalog;
                        s.planner.note = None;
                        s.activate_character_from_plan(&chosen, cx);
                        if s.page == Page::Characters
                            && s.in_character_scope()
                            && s.catalog.active.as_deref() == Some(&chosen)
                        {
                            s.open_production(cx);
                            s.status = Some(if added {
                                "Verified source added. Opened the saved production stage."
                            } else {
                                "Verified source already on this character. Opened the saved stage."
                            }.into());
                        } else {
                            s.planner.note = Some(
                                "Source prepared, but the character view could not open.".into(),
                            );
                        }
                    }
                    Err(error) => s.planner.note = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn check_task_source(&mut self, task: Id, revision: u64, version: u64, cx: &mut Context<Self>) {
        let Some((root, _)) = self.plan_source_scope(task, revision) else {
            return;
        };
        let scope = root.clone();
        self.import_busy = true;
        self.planner.note = Some("Verifying source image and preview…".into());
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let b = Board::load(&root)?;
            if b.revision() != revision {
                return Err("Plan changed. Reload the task.".into());
            }
            let t = b.task(task).ok_or("Task no longer exists.")?;
            let r = t.verify_source(&root)?;
            if r.concept_revision != version {
                return Err("Gallery changed during verification. Verify again.".into());
            }
            Ok(())
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.plan_source_scope(task, revision)
                    .is_some_and(|(root, _)| root == scope)
                {
                    s.planner.note = None;
                    s.planner.source_check = Some(VerifiedSource {
                        task,
                        board_revision: revision,
                        concept_revision: version,
                        result,
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn write_task_source(
        &mut self,
        task: Id,
        revision: u64,
        selection: Option<(String, u64)>,
        cx: &mut Context<Self>,
    ) {
        let Some((root, board)) = self.plan_source_scope(task, revision) else {
            return;
        };
        let Some(id) = board.task(task).and_then(|t| t.concept_id.clone()) else {
            return;
        };
        if let Some((_, version)) = &selection
            && self.planner.choose != Some(Choose::TaskSource(task, revision, *version))
        {
            return;
        }
        let version = selection.as_ref().map(|(_, v)| *v);
        let board = board.clone();
        let scope = root.clone();
        self.import_busy = true;
        self.planner.note = Some("Checking the exact Gallery source…".into());
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            board.update_source(
                &root,
                revision,
                task,
                &id,
                selection.as_ref().map(|(sha, v)| (sha.as_str(), *v)),
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.plan_source_scope(task, revision)
                    .is_some_and(|(root, _)| root == scope)
                {
                    match result {
                        Ok(next) => {
                            s.planner.source_check = version.map(|v| VerifiedSource {
                                task,
                                board_revision: next.revision(),
                                concept_revision: v,
                                result: Ok(()),
                            });
                            s.planner.board = Some(next);
                            s.planner.choose = None;
                            s.planner.note = None;
                        }
                        Err(e) => s.planner.note = Some(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_task_concept(
        &mut self,
        task: Id,
        revision: u64,
        concept: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.page != Page::Tasks
            || self.import_busy
            || self.chat.busy()
            || self.planner.root.as_ref() != Some(&root)
            || self.planner.inspected != Some(Inspect::Task(task))
            || self.planner.choose != Some(Choose::TaskConcept(task, revision))
        {
            return;
        }
        let Some(board) = &self.planner.board else {
            return;
        };
        match board.update_concept_link(&root, revision, task, concept) {
            Ok(next) => {
                self.planner.board = Some(next);
                self.planner.note = None;
                self.planner.choose = None;
            }
            Err(error) => self.planner.note = Some(error),
        }
        self.planner.concepts = Some(Gallery::open(&root));
        cx.notify();
    }

    fn open_task_concept(&mut self, task: Id, revision: u64, id: &str, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.page != Page::Tasks
            || self.import_busy
            || self.chat.busy()
            || self.planner.root.as_ref() != Some(&root)
            || self.planner.inspected != Some(Inspect::Task(task))
        {
            return;
        }
        let result = (|| {
            let board = Board::load(&root)?;
            if board.revision() != revision
                || board.task(task).and_then(|t| t.concept_id.as_deref()) != Some(id)
            {
                return Err("Plan changed. Reload the task before opening Gallery.".into());
            }
            let book = Gallery::open(&root)?;
            match book.get(id) {
                Some(c) if !c.archived => Ok(book),
                Some(_) => Err("The linked concept is archived.".into()),
                None => Err("The linked concept is missing.".into()),
            }
        })();
        match result {
            Ok(book) => {
                self.planner.choose = None;
                self.open_exact_gallery_concept(&root, id, book, cx);
            }
            Err(error) => {
                self.planner.concepts = Some(Gallery::open(&root));
                self.planner.note = Some(error);
            }
        }
        cx.notify();
    }

    fn workbench_task_panel(
        &self,
        board: &Board,
        task: &Task,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let draft = self.planner.workbench_draft.as_ref();
        if draft.is_none() && task.workbench.is_empty() {
            return None;
        }
        let id = task.id;
        let mut panel = panel().p_2().gap_2().child(small("WORKBENCH MARKS"));
        if let Some(draft) = draft {
            let first = &draft.marks[0];
            panel = panel.child(small(format!(
                "Task #{id} · {} · {}",
                first.source_name,
                workbench_pose(first)
            )));
            for mark in &draft.marks {
                panel = panel.child(small(format!("#{} · {}", mark.mark_id, mark.text)));
            }
            if task.archived || matches!(task.status, Status::Done | Status::Cancelled) {
                panel = panel.child(small("Choose an active task."));
            } else if draft.revision == board.revision() {
                panel = panel.child(button(
                    "attach-workbench-confirm",
                    "Attach to this task",
                    true,
                    cx,
                    move |s, cx| s.attach_workbench_task_marks(id, cx),
                ));
            }
        }
        if draft.is_none()
            && !task.workbench.is_empty()
            && !task.archived
            && !matches!(task.status, Status::Done | Status::Cancelled)
        {
            if let (Some(project), Some(target)) = (&self.project, self.workbench_packet_target())
                && task.workbench.iter().any(|e| e.target == target)
            {
                let request = crate::workbench_packet::TaskScope {
                    project_id: project.info.id.clone(),
                    task_id: id,
                    board_revision: board.revision(),
                    task_name: task.name.clone(),
                    target,
                };
                panel = panel.child(button(
                    "prepare-task-packet",
                    "Prepare task packet…",
                    true,
                    cx,
                    move |s, cx| s.prepare_workbench_task_packet(request.clone(), cx),
                ));
            } else {
                panel = panel.child(small(
                    "Open the exact model and pose in 3D Workbench to prepare this task packet.",
                ));
            }
        }
        for mark in &task.workbench {
            let mark_id = mark.mark_id;
            let state = match self.planner.mark_book.as_ref() {
                Some(Ok(book)) if mark.present(book) => "Saved mark",
                Some(Ok(_)) => "Stale · mark removed or changed",
                Some(Err(_)) => "Could not verify the saved mark",
                None => "Checking saved mark…",
            };
            let ids = format!(
                "Source SHA-256: {}\nGeometry SHA-256: {}",
                mark.target.source, mark.target.geometry
            );
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(format!("#{} · {} · {}", mark_id, state, mark.text)))
                    .child(small(format!(
                        "{} · {}",
                        mark.source_name,
                        workbench_pose(mark)
                    )))
                    .child(small(format!(
                        "Source {} · Geometry {}",
                        &mark.target.source[..12],
                        &mark.target.geometry[..12]
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(button(
                                ("copy-workbench-shas", mark_id),
                                "Copy hashes",
                                false,
                                cx,
                                move |_, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        ids.clone(),
                                    ))
                                },
                            ))
                            .child(button(
                                ("unlink-workbench-mark", mark_id),
                                "Unlink mark",
                                false,
                                cx,
                                move |s, cx| {
                                    s.plan_change(
                                        |b| {
                                            b.task_mut(id)?
                                                .workbench
                                                .retain(|e| e.mark_id != mark_id);
                                            Ok(())
                                        },
                                        cx,
                                    );
                                },
                            )),
                    ),
            );
        }
        Some(panel)
    }

    fn task_inspector(&self, mut body: Div, b: &Board, task: &Task, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let id = task.id;
        let done = task.status == Status::Done;
        let archived = task.archived;
        let mut metadata = div()
            .flex()
            .gap_2()
            .flex_wrap()
            .child(edit_button(
                "task-title",
                t("Rename", "Переименовать"),
                false,
                Edit::TaskName(id),
                task.name.clone(),
                cx,
            ))
            .child(edit_button(
                "task-description",
                t("Edit description", "Изменить описание"),
                false,
                Edit::TaskDescription(id),
                task.description.clone(),
                cx,
            ))
            .child(edit_button(
                "task-date",
                t("Due date…", "Срок…"),
                false,
                Edit::TaskDate(id),
                task.due.clone(),
                cx,
            ))
            .child(edit_button(
                "task-progress-input",
                format!("{}: {}%", t("Progress", "Прогресс"), if done { 100 } else { task.progress }),
                false,
                Edit::TaskProgress(id),
                task.progress.to_string(),
                cx,
            ));
        if !task.due.is_empty() {
            metadata = metadata.child(small(task.due.clone()));
        }
        body = body
            .child(small(task.description.clone()))
            .children(self.workbench_task_panel(b, task, cx))
            .child(self.production_link_panel(b, task, cx))
            .children(self.planner_asset_job_panel(b, task, cx))
            .child(self.concept_link_panel(b, task, cx))
            .child(metadata);
        let mut status = div().flex().gap_1().flex_wrap();
        for (index, (value, label)) in Status::EDITABLE.into_iter().enumerate() {
            status = status.child(button(
                ("task-status", index),
                label,
                task.status == value,
                cx,
                move |s, cx| {
                    s.plan_change(
                        |b| {
                            {
                                let task = b.task_mut(id)?;
                                task.status = value;
                                if task.progress == 100 {
                                    task.progress = 0;
                                }
                            }
                            Ok(())
                        },
                        cx,
                    );
                },
            ));
        }
        let mut priority = div().flex().gap_1().flex_wrap();
        for (index, (value, label)) in Priority::VALUES.into_iter().enumerate() {
            priority = priority.child(button(
                ("task-priority", index),
                label,
                task.priority == value,
                cx,
                move |s, cx| {
                    s.plan_change(
                        |b| {
                            b.task_mut(id)?.priority = value;
                            Ok(())
                        },
                        cx,
                    );
                },
            ));
        }
        body = body
            .child(small(t("STATUS", "СТАТУС")))
            .child(status)
            .child(small(t("PRIORITY", "ПРИОРИТЕТ")))
            .child(priority);
        let group = task.plan_id.and_then(|id| b.plan(id));
        let milestone = group.and_then(|g| task.milestone_id.and_then(|m| b.milestone(g.id, m)));
        let parent = task.parent_id.and_then(|p| b.task(p));
        body = body
            .child(small(t("LINKS", "СВЯЗИ")))
            .child(small(format!(
                "{}: {} · {}: {} · {}: {}",
                t("Plan", "План"), group.map_or(t("None", "Нет"), |g| g.name.as_str()),
                t("Milestone", "Этап"), milestone.map_or(t("None", "Нет"), |m| m.name.as_str()),
                t("Parent", "Родительская задача"), parent.map_or(t("None", "Нет"), |p| p.name.as_str())
            )))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .flex_wrap()
                    .child(choose_button(
                        "task-plan-link",
                        t("Plan…", "План…"),
                        Choose::TaskPlan(id),
                        cx,
                    ))
                    .children(group.is_some().then(|| {
                        choose_button(
                            "task-milestone-link",
                            t("Milestone…", "Этап…"),
                            Choose::TaskMilestone(id),
                            cx,
                        )
                    }))
                    .child(choose_button(
                        "task-parent-link",
                        t("Parent…", "Родительская задача…"),
                        Choose::TaskParent(id),
                        cx,
                    ))
                    .child(choose_button(
                        "task-dependency-link",
                        format!("{} ({})", t("Dependencies", "Зависимости"), task.dependencies.len()),
                        Choose::TaskDependencies(id),
                        cx,
                    )),
            );
        let blockers = b.blockers(task);
        if !blockers.is_empty() && !done {
            body = body.child(small(format!(
                "{}: {}", t("Completion blocked by", "Нельзя завершить до выполнения"),
                blockers
                    .iter()
                    .take(5)
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(small(format!(
                    "{} · {}/{}", t("CHECKLIST", "ЧЕК-ЛИСТ"),
                    task.checklist.iter().filter(|step| step.done).count(),
                    task.checklist.len()
                )))
                .child(edit_button(
                    "task-new-step",
                    t("+ Item", "+ Пункт"),
                    false,
                    Edit::NewStep(id),
                    String::new(),
                    cx,
                )),
        );
        for (index, item) in task.checklist.iter().enumerate() {
            let sid = item.id;
            let checked = item.done;
            let has_next = index + 1 < task.checklist.len();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_wrap()
                    .child(button(
                        ("checklist-done", sid as usize),
                        if checked { "[x]" } else { "[ ]" },
                        checked,
                        cx,
                        move |s, cx| {
                            s.plan_change(
                                |b| {
                                    b.task_mut(id)?
                                        .checklist
                                        .iter_mut()
                                        .find(|v| v.id == sid)
                                        .ok_or("Checklist item no longer exists.")?
                                        .done = !checked;
                                    Ok(())
                                },
                                cx,
                            );
                        },
                    ))
                    .child(edit_button(
                        ("edit-checklist-item", sid as usize),
                        clip(&item.name, 38),
                        false,
                        Edit::StepName(id, sid),
                        item.name.clone(),
                        cx,
                    ))
                    .children((index > 0).then(|| {
                        button(
                            ("checklist-up", sid as usize),
                            "↑",
                            false,
                            cx,
                            move |s, cx| {
                                s.plan_change(
                                    |b| {
                                        b.task_mut(id)?.checklist.swap(index, index - 1);
                                        Ok(())
                                    },
                                    cx,
                                );
                            },
                        )
                    }))
                    .children(has_next.then(|| {
                        button(
                            ("checklist-down", sid as usize),
                            "↓",
                            false,
                            cx,
                            move |s, cx| {
                                s.plan_change(
                                    |b| {
                                        b.task_mut(id)?.checklist.swap(index, index + 1);
                                        Ok(())
                                    },
                                    cx,
                                );
                            },
                        )
                    }))
                    .child(button(
                        ("checklist-remove", sid as usize),
                        "Remove",
                        false,
                        cx,
                        move |s, cx| {
                            s.plan_change(
                                |b| {
                                    b.task_mut(id)?.checklist.retain(|v| v.id != sid);
                                    Ok(())
                                },
                                cx,
                            );
                        },
                    )),
            );
        }
        body.child(
            div()
                .flex()
                .gap_2()
                .flex_wrap()
                .child(button(
                    "plan-inspector-complete",
                    if done { "Reopen task" } else { "Complete task" },
                    true,
                    cx,
                    move |s, cx| {
                        s.plan_change(
                            |b| {
                                let task = b.task_mut(id)?;
                                task.status = if done { Status::Todo } else { Status::Done };
                                task.progress = if done { 0 } else { 100 };
                                Ok(())
                            },
                            cx,
                        );
                    },
                ))
                .child(button(
                    "plan-inspector-archive",
                    if archived {
                        "Restore from archive"
                    } else {
                        "Archive task"
                    },
                    false,
                    cx,
                    move |s, cx| {
                        s.plan_change(
                            |b| {
                                b.task_mut(id)?.archived = !archived;
                                Ok(())
                            },
                            cx,
                        );
                    },
                )),
        )
    }

    fn group_inspector(
        &self,
        mut body: Div,
        board: &Board,
        plan: &Plan,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = plan.id;
        body = body
            .child(small(plan.description.clone()))
            .child(small(progress_text(board.progress(Some(id)))))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(edit_button(
                        "plan-rename",
                        "Rename plan",
                        false,
                        Edit::PlanName(id),
                        plan.name.clone(),
                        cx,
                    ))
                    .child(edit_button(
                        "plan-description",
                        "Edit description",
                        false,
                        Edit::PlanDescription(id),
                        plan.description.clone(),
                        cx,
                    ))
                    .child(edit_button(
                        "plan-add-milestone",
                        "+ Milestone",
                        true,
                        Edit::NewMilestone(id),
                        String::new(),
                        cx,
                    )),
            );
        for item in &plan.milestones {
            let mid = item.id;
            body = body.child(button(
                ("inspect-plan-milestone", mid as usize),
                format!(
                    "{} · {}%{}",
                    clip(&item.name, 33),
                    item.progress,
                    if item.due.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", item.due)
                    }
                ),
                item.progress == 100,
                cx,
                move |s, cx| {
                    s.set_plan_inspection(Some(Inspect::Milestone(id, mid)));
                    s.planner.choose = None;
                    cx.notify();
                },
            ));
        }
        body
    }

    fn milestone_inspector(
        &self,
        mut body: Div,
        b: &Board,
        plan: Id,
        item: &Milestone,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = item.id;
        let complete = item.progress == 100;
        let mut priority = div().flex().flex_wrap().gap_1();
        for (index, (value, label)) in Priority::VALUES.into_iter().enumerate() {
            priority = priority.child(button(
                ("milestone-priority", index),
                label,
                item.priority == value,
                cx,
                move |s, cx| {
                    s.plan_change(
                        |b| {
                            b.milestone_mut(plan, id)?.priority = value;
                            Ok(())
                        },
                        cx,
                    );
                },
            ));
        }
        body = body
            .child(small(format!(
                "{}% complete{}",
                item.progress,
                if item.due.is_empty() {
                    String::new()
                } else {
                    format!(" · Due {}", item.due)
                }
            )))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(edit_button(
                        "milestone-rename",
                        "Rename",
                        false,
                        Edit::MilestoneName(plan, id),
                        item.name.clone(),
                        cx,
                    ))
                    .child(edit_button(
                        "milestone-date",
                        "Due date…",
                        false,
                        Edit::MilestoneDate(plan, id),
                        item.due.clone(),
                        cx,
                    ))
                    .child(edit_button(
                        "milestone-progress",
                        "Progress…",
                        false,
                        Edit::MilestoneProgress(plan, id),
                        item.progress.to_string(),
                        cx,
                    )),
            )
            .child(small("PRIORITY"))
            .child(priority)
            .child(choose_button(
                "milestone-dependencies",
                format!("Dependencies ({})", item.dependencies.len()),
                Choose::MilestoneDependencies(plan, id),
                cx,
            ));
        let tasks = b
            .tasks
            .iter()
            .filter(|t| t.plan_id == Some(plan) && t.milestone_id == Some(id));
        for task in tasks {
            let task_id = task.id;
            body = body.child(button(
                ("milestone-task", task_id as usize),
                clip(&task.name, 38),
                false,
                cx,
                move |s, cx| {
                    s.set_plan_inspection(Some(Inspect::Task(task_id)));
                    s.planner.choose = None;
                    cx.notify();
                },
            ));
        }
        body.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(button(
                    "milestone-complete",
                    if complete {
                        "Reopen milestone"
                    } else {
                        "Complete milestone"
                    },
                    true,
                    cx,
                    move |s, cx| {
                        s.plan_change(
                            |b| {
                                b.milestone_mut(plan, id)?.progress =
                                    if complete { 0 } else { 100 };
                                Ok(())
                            },
                            cx,
                        );
                    },
                ))
                .child(button(
                    "milestone-back",
                    "Back to plan",
                    false,
                    cx,
                    move |s, cx| {
                        s.set_plan_inspection(Some(Inspect::Plan(plan)));
                        s.planner.choose = None;
                        cx.notify();
                    },
                )),
        )
    }

    fn link_choices(&self, b: &Board, mode: Choose, cx: &mut Context<Self>) -> Div {
        let header = match mode {
            Choose::TaskPlan(_) => "SELECT PLAN",
            Choose::TaskMilestone(_) => "SELECT MILESTONE",
            Choose::TaskParent(_) => "SELECT PARENT",
            Choose::TaskCharacter(..) => "SELECT EXISTING CHARACTER",
            Choose::TaskConcept(..) => "SELECT ACTIVE GALLERY CONCEPT",
            Choose::TaskSource(..) => "SELECT ONE SOURCE IMAGE",
            Choose::TaskDependencies(_) | Choose::MilestoneDependencies(_, _) => {
                "TOGGLE DEPENDENCIES"
            }
        };
        let mut rows = panel().p_2().gap_1().child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .justify_between()
                .child(small(header))
                .child(button("plan-chooser-close", "Close", false, cx, |s, cx| {
                    s.planner.choose = None;
                    cx.notify();
                })),
        );
        if let Choose::TaskSource(task, revision, concept_revision) = mode {
            if revision != b.revision() {
                return rows.child(small("Plan changed. Close the picker and choose again."));
            }
            let Some(t) = b.task(task) else { return rows };
            let concept = self
                .planner
                .concepts
                .as_ref()
                .and_then(|g| g.as_ref().ok())
                .and_then(|g| g.get(t.concept_id.as_deref()?));
            let Some(c) = concept.filter(|c| !c.archived && c.revision == concept_revision) else {
                return rows.child(small(
                    "The linked concept changed. Close the picker and choose again.",
                ));
            };
            let q = self.planner.link_query.trim().to_lowercase();
            rows = rows.child(edit_button(
                "find-task-source",
                "Find image by name or SHA-256…",
                false,
                Edit::FindLink,
                self.planner.link_query.clone(),
                cx,
            ));
            let mut matching = c
                .images
                .iter()
                .filter(|i| i.name.to_lowercase().contains(&q) || i.sha256.contains(&q))
                .peekable();
            if matching.peek().is_none() {
                rows = rows.child(small("No matching images in the linked concept."));
            }
            for i in matching.by_ref().take(24) {
                let key = i.sha256.clone();
                let preview = self
                    .planner
                    .root
                    .as_deref()
                    .and_then(|r| Gallery::preview_path(r, i));
                let selected = t.source.as_ref().is_some_and(|p| p.image_sha256 == key);
                rows = rows.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .w(px(42.))
                                .h(px(38.))
                                .flex_shrink_0()
                                .child(Self::photo(preview, "", true)),
                        )
                        .child(button(
                            gpui::SharedString::from(format!("task-source-{key}")),
                            format!("{} · {}…", clip(&i.name, 30), &key[..12]),
                            selected,
                            cx,
                            move |s, cx| {
                                s.write_task_source(
                                    task,
                                    revision,
                                    Some((key.clone(), concept_revision)),
                                    cx,
                                )
                            },
                        )),
                );
            }
            if matching.next().is_some() {
                rows = rows.child(small("Showing 24 matches. Narrow the search."));
            }
            return rows;
        }
        if let Choose::TaskConcept(task, revision) = mode {
            if revision != b.revision() {
                return rows.child(small("Plan changed. Close the picker and choose again."));
            }
            let current = b.task(task).and_then(|t| t.concept_id.as_deref());
            if current.is_some() {
                rows = rows.child(button(
                    "unlink-task-concept",
                    "Remove concept link",
                    false,
                    cx,
                    move |s, cx| s.set_task_concept(task, revision, None, cx),
                ));
            }
            let query = self.planner.link_query.trim().to_lowercase();
            rows = rows.child(edit_button(
                "find-task-concept",
                if query.is_empty() {
                    "Find concept…".to_owned()
                } else {
                    format!("Find: {}", clip(&self.planner.link_query, 30))
                },
                false,
                Edit::FindLink,
                self.planner.link_query.clone(),
                cx,
            ));
            let book = match self.planner.concepts.as_ref() {
                Some(Ok(book)) => book,
                Some(Err(_)) => {
                    return rows.child(small("Gallery is unavailable in this project."));
                }
                None => return rows.child(small("Reading Gallery…")),
            };
            let mut matches = book
                .concepts
                .iter()
                .filter(|c| {
                    !c.archived
                        && (c.name.to_lowercase().contains(&query)
                            || c.id.to_lowercase().contains(&query))
                })
                .peekable();
            if matches.peek().is_none() {
                return rows.child(small("No matching active concepts in this project."));
            }
            for c in matches.by_ref().take(24) {
                let key = c.id.clone();
                let preview = self.planner.root.as_deref().and_then(|root| {
                    c.images
                        .first()
                        .and_then(|image| Gallery::preview_path(root, image))
                });
                let caption = c
                    .description
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| clip(line.trim(), 46))
                    .unwrap_or_else(|| format!("{} image(s)", c.images.len()));
                rows = rows.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .w(px(42.))
                                .h(px(38.))
                                .flex_shrink_0()
                                .child(Self::photo(preview, "", true)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .flex_1()
                                .gap_1()
                                .child(button(
                                    gpui::SharedString::from(format!("task-concept-{key}")),
                                    format!("{} · {}", clip(&c.name, 32), c.id),
                                    current == Some(&c.id),
                                    cx,
                                    move |s, cx| s.set_task_concept(task, revision, Some(&key), cx),
                                ))
                                .child(small(caption)),
                        ),
                );
            }
            if matches.next().is_some() {
                rows = rows.child(small("Showing 24 matches. Narrow the search."));
            }
            return rows;
        }
        if let Choose::TaskCharacter(task, revision) = mode {
            if revision != b.revision() {
                return rows.child(small("Plan changed. Close the picker and choose again."));
            }
            let current = b.task(task).and_then(|t| t.character_id.as_deref());
            if current.is_some() {
                rows = rows.child(button(
                    "unlink-task-character",
                    "Remove link",
                    false,
                    cx,
                    move |s, cx| s.set_task_character(task, revision, None, cx),
                ));
            }
            let query = self.planner.link_query.trim().to_lowercase();
            rows = rows.child(edit_button(
                "find-task-character",
                if query.is_empty() {
                    "Find character…".to_owned()
                } else {
                    format!("Find: {}", clip(&self.planner.link_query, 30))
                },
                false,
                Edit::FindLink,
                self.planner.link_query.clone(),
                cx,
            ));
            let mut cards = self
                .catalog
                .active_entries()
                .filter(|c| {
                    c.name.to_lowercase().contains(&query) || c.id.to_lowercase().contains(&query)
                })
                .peekable();
            if cards.peek().is_none() {
                return rows.child(small("No matching characters in this project."));
            }
            for card in cards.by_ref().take(24) {
                let key = card.id.clone();
                rows = rows.child(button(
                    gpui::SharedString::from(format!("task-link-{key}")),
                    format!("{} · {}", clip(&card.name, 32), card.id),
                    current == Some(&card.id),
                    cx,
                    move |s, cx| s.set_task_character(task, revision, Some(&key), cx),
                ));
            }
            if cards.next().is_some() {
                rows = rows.child(small("Showing 24 matches. Narrow the search."));
            }
            return rows;
        }
        if matches!(
            mode,
            Choose::TaskPlan(_) | Choose::TaskMilestone(_) | Choose::TaskParent(_)
        ) {
            rows = rows.child(button(
                "clear-planner-link",
                "None",
                false,
                cx,
                move |s, cx| {
                    s.set_plan_link(mode, None, cx);
                },
            ));
        }
        let options: Vec<(Id, &str, bool)> = match mode {
            Choose::TaskCharacter(..) | Choose::TaskConcept(..) | Choose::TaskSource(..) => {
                unreachable!()
            }
            Choose::TaskPlan(id) => b
                .task(id)
                .map(|t| {
                    b.plans
                        .iter()
                        .map(|plan| (plan.id, plan.name.as_str(), t.plan_id == Some(plan.id)))
                        .collect()
                })
                .unwrap_or_default(),
            Choose::TaskMilestone(id) => b
                .task(id)
                .and_then(|t| {
                    t.plan_id.and_then(|pid| b.plan(pid)).map(|p| {
                        p.milestones
                            .iter()
                            .map(|m| (m.id, m.name.as_str(), t.milestone_id == Some(m.id)))
                            .collect()
                    })
                })
                .unwrap_or_default(),
            Choose::TaskParent(id) => b
                .task(id)
                .map(|t| {
                    b.tasks
                        .iter()
                        .filter(|o| o.id != id)
                        .map(|o| (o.id, o.name.as_str(), t.parent_id == Some(o.id)))
                        .collect()
                })
                .unwrap_or_default(),
            Choose::TaskDependencies(id) => b
                .task(id)
                .map(|t| {
                    b.tasks
                        .iter()
                        .filter(|o| o.id != id)
                        .map(|o| (o.id, o.name.as_str(), t.dependencies.contains(&o.id)))
                        .collect()
                })
                .unwrap_or_default(),
            Choose::MilestoneDependencies(pid, id) => b
                .milestone(pid, id)
                .zip(b.plan(pid))
                .map(|(m, p)| {
                    p.milestones
                        .iter()
                        .filter(|o| o.id != id)
                        .map(|o| (o.id, o.name.as_str(), m.dependencies.contains(&o.id)))
                        .collect()
                })
                .unwrap_or_default(),
        };
        let query = self.planner.link_query.trim().to_lowercase();
        rows = rows.child(edit_button(
            "planner-link-search",
            if query.is_empty() {
                "Find a record…".to_string()
            } else {
                format!("Find: {}", clip(&self.planner.link_query, 30))
            },
            false,
            Edit::FindLink,
            self.planner.link_query.clone(),
            cx,
        ));
        let mut options = options
            .into_iter()
            .filter(|(_, name, _)| name.to_lowercase().contains(&query))
            .peekable();
        if options.peek().is_none() {
            return rows.child(small("No matching records."));
        }
        for (id, name, selected) in options.by_ref().take(24) {
            rows = rows.child(button(
                ("planner-link-option", id as usize),
                format!(
                    "{} {} · #{}",
                    if selected { "[x]" } else { "[ ]" },
                    clip(name, 37),
                    id
                ),
                selected,
                cx,
                move |s, cx| {
                    s.set_plan_link(mode, Some(id), cx);
                },
            ));
        }
        if options.next().is_some() {
            rows = rows.child(small(
                "Showing 24 matches. Narrow the search to find other records.",
            ));
        }
        rows
    }

    fn set_plan_link(&mut self, mode: Choose, id: Option<Id>, cx: &mut Context<Self>) {
        let keep_open = matches!(
            mode,
            Choose::TaskDependencies(_) | Choose::MilestoneDependencies(_, _)
        );
        if self
            .plan_change(
                |b| {
                    match mode {
                        Choose::TaskCharacter(..)
                        | Choose::TaskConcept(..)
                        | Choose::TaskSource(..) => unreachable!(),
                        Choose::TaskPlan(task) => {
                            let t = b.task_mut(task)?;
                            if t.plan_id != id {
                                t.plan_id = id;
                                t.milestone_id = None;
                            }
                        }
                        Choose::TaskMilestone(task) => b.task_mut(task)?.milestone_id = id,
                        Choose::TaskParent(task) => b.task_mut(task)?.parent_id = id,
                        Choose::TaskDependencies(task) => {
                            if let Some(id) = id {
                                toggle_link(&mut b.task_mut(task)?.dependencies, id);
                            }
                        }
                        Choose::MilestoneDependencies(plan, milestone) => {
                            if let Some(id) = id {
                                toggle_link(
                                    &mut b.milestone_mut(plan, milestone)?.dependencies,
                                    id,
                                );
                            }
                        }
                    }
                    Ok(())
                },
                cx,
            )
            .is_some()
            && !keep_open
        {
            self.planner.choose = None;
            cx.notify();
        }
    }
}

fn toggle_link(links: &mut Vec<Id>, id: Id) {
    if let Some(index) = links.iter().position(|v| *v == id) {
        links.remove(index);
    } else {
        links.push(id);
    }
}

fn choose_button(
    id: &'static str,
    text: impl Into<gpui::SharedString>,
    mode: Choose,
    cx: &mut Context<Studio>,
) -> impl IntoElement {
    button(id, text, false, cx, move |s, cx| {
        s.planner.choose = if s.planner.choose == Some(mode) {
            None
        } else {
            Some(mode)
        };
        s.planner.link_query.clear();
        cx.notify();
    })
}

fn edit_button(
    id: impl Into<gpui::ElementId>,
    text: impl Into<gpui::SharedString>,
    selected: bool,
    edit: Edit,
    value: String,
    cx: &mut Context<Studio>,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_1()
        .border_color(rgb(if selected { WHITE } else { LINE }))
        .text_size(px(12.))
        .bg(rgb(if selected { WHITE } else { PANEL }))
        .text_color(rgb(if selected { BG } else { WHITE }))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(if selected { 0xc6c6c6 } else { 0x272727 })))
        .child(text.into())
        .on_click(cx.listener(move |s, _, w, cx| s.planner_entry(edit, value.clone(), w, cx)))
}

fn clip(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut next = chars.by_ref().take(max).collect::<String>();
    if chars.next().is_some() {
        next.push('…');
    }
    next
}
fn progress_text((done, all): (usize, usize)) -> String {
    let percent = if all == 0 { 0 } else { done * 100 / all };
    let filled = percent / 10;
    format!(
        "{}{}  {percent}% · {done}/{all} complete",
        "▓".repeat(filled),
        "░".repeat(10 - filled)
    )
}

fn workbench_pose(mark: &crate::plan::WorkbenchEvidence) -> String {
    match (mark.clip.as_deref(), mark.target.frame) {
        (Some(clip), Some((index, frame))) => {
            format!("{clip} (clip #{}) · frame {frame}", index + 1)
        }
        _ => "Rest pose".into(),
    }
}
