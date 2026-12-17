use super::*;
use crate::{
    asset_studio_jobs::{
        Mode,
        planner_link::{self, LinkedJob, Prepared, Scope},
    },
    asset_studio_ui::LinkedView,
    notebook_ui::Editor,
};
use gpui::{Entity, RenderImage, Subscription, img};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const CANCELLED: &str = "The task changed before the job was saved.";

#[derive(Default)]
pub(super) struct State {
    scope: Option<Scope>,
    linked: Option<Result<Option<LinkedJob>, String>>,
    lookup: Option<Arc<()>>,
    action: Option<Action>,
    form: Option<Form>,
    note: Option<String>,
}

struct Action {
    alive: Arc<AtomicBool>,
    label: &'static str,
}

impl Drop for Action {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

struct Form {
    prepared: Prepared,
    preview: Arc<RenderImage>,
    mode: Option<Mode>,
    name: Entity<Editor>,
    brief: Entity<Editor>,
    _edit_observers: [Subscription; 2],
}

impl State {
    pub(super) fn remote_navigation_blocked(&self) -> bool {
        self.action.is_some() || self.form.is_some()
    }

    fn after_character_entry(&mut self, page: Page) {
        if page != Page::Tasks {
            *self = Self::default();
        }
    }
}

impl Studio {
    pub(super) fn activate_character_from_plan(&mut self, card: &str, cx: &mut Context<Self>) {
        // The existing direct Planner→Character paths don't use navigate().
        // Retire a mounted asset ticket only when that transition succeeds.
        self.activate_character(card, cx);
        self.planner.asset_job.after_character_entry(self.page);
    }

    pub(super) fn set_plan_inspection(&mut self, value: Option<Inspect>) {
        if self.planner.inspected != value {
            self.clear_planner_asset_job();
            self.planner.inspected = value;
        }
    }

    pub(crate) fn clear_planner_asset_job(&mut self) {
        self.planner.asset_job = State::default();
    }

    fn planner_asset_scope(&self) -> Option<Scope> {
        if self.page != Page::Tasks
            || self.planner.editor.is_some()
            || self.planner.choose.is_some()
            || self.planner.create_character.is_some()
            || self.planner.workbench_draft.is_some()
        {
            return None;
        }
        let Some(Inspect::Task(task)) = self.planner.inspected else {
            return None;
        };
        self.planner.board.as_ref()?.task(task)?;
        let project = self.project.as_ref()?;
        if self.planner.root.as_ref() != Some(&project.root)
            || self.catalog_root.as_ref() != Some(&project.root)
        {
            return None;
        }
        Some(Scope {
            root: project.root.clone(),
            project: project.info.id.clone(),
            task,
        })
    }

    fn planner_asset_matches(&self, scope: &Scope) -> bool {
        self.planner.asset_job.scope.as_ref() == Some(scope)
            && self.planner_asset_scope().as_ref() == Some(scope)
    }

    pub(super) fn maintain_planner_asset_job(&mut self, cx: &mut Context<Self>) {
        let scope = self.planner_asset_scope();
        if self.planner.asset_job.scope == scope {
            return;
        }
        self.clear_planner_asset_job();
        if let Some(scope) = scope {
            self.planner.asset_job.scope = Some(scope.clone());
            self.find_planner_asset_job(scope, cx);
        }
    }

    fn find_planner_asset_job(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let token = Arc::new(());
        let ui = &mut self.planner.asset_job;
        ui.lookup = Some(token.clone());
        ui.linked = None;
        let read = scope.clone();
        let task = cx
            .background_executor()
            .spawn(async move { planner_link::linked_job(&read) });
        cx.spawn(async move |entity, cx| {
            let linked = task.await;
            let _ = entity.update(cx, |s, cx| {
                if s.planner_asset_matches(&scope)
                    && s.planner
                        .asset_job
                        .lookup
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &token))
                {
                    s.planner.asset_job.lookup = None;
                    s.planner.asset_job.linked = Some(linked);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn begin_planner_asset_job(
        &mut self,
        scope: &Scope,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<Arc<AtomicBool>> {
        if self.import_busy
            || self.chat.busy()
            || !self.planner_asset_matches(scope)
            || self.planner.asset_job.action.is_some()
            || self.planner.asset_job.lookup.is_some()
        {
            return None;
        }
        let alive = Arc::new(AtomicBool::new(true));
        self.planner.asset_job.action = Some(Action {
            alive: alive.clone(),
            label,
        });
        self.planner.asset_job.note = None;
        cx.notify();
        Some(alive)
    }

    fn finish_planner_asset_job(&mut self, scope: &Scope, alive: &Arc<AtomicBool>) -> bool {
        if !self.planner_asset_matches(scope)
            || !self
                .planner
                .asset_job
                .action
                .as_ref()
                .is_some_and(|a| Arc::ptr_eq(&a.alive, alive))
        {
            return false;
        }
        self.planner.asset_job.action = None;
        true
    }

    fn prepare_planner_asset_job(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if !matches!(self.planner.asset_job.linked, Some(Ok(None))) {
            return;
        }
        let Some(board) = self.planner.board.clone() else {
            return;
        };
        let Some(task) = board.task(scope.task) else {
            return;
        };
        let (name, brief) = (task.name.clone(), task.description.clone());
        let Some(alive) =
            self.begin_planner_asset_job(&scope, "Checking the pinned Gallery image…", cx)
        else {
            return;
        };
        let read = scope.clone();
        let revision = board.revision();
        let task = cx.background_executor().spawn(async move {
            let (prepared, png) = planner_link::prepare(read, &board)?;
            let mut rgba = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .map_err(|_| "Cannot show the verified Gallery preview.")?
                .to_rgba8();
            for pixel in rgba.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Ok::<_, String>((
                prepared,
                Arc::new(RenderImage::new([image::Frame::new(rgba)])),
            ))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.finish_planner_asset_job(&scope, &alive) {
                    return;
                }
                match result {
                    Ok((prepared, preview))
                        if s.planner.board.as_ref().map(Board::revision) == Some(revision) =>
                    {
                        let name = cx.new(|cx| Editor::plain_field(name, 4 * 240, false, cx));
                        let brief = cx.new(|cx| Editor::plain_field(brief, 4 * 4000, true, cx));
                        let edit_observers =
                            [&name, &brief].map(|field| cx.observe(field, |_, _, cx| cx.notify()));
                        s.planner.asset_job.form = Some(Form {
                            prepared,
                            preview,
                            mode: None,
                            name,
                            brief,
                            _edit_observers: edit_observers,
                        });
                    }
                    Ok(_) => {
                        s.planner.asset_job.note =
                            Some("The Planner changed. Prepare the job again.".into())
                    }
                    Err(error) => {
                        s.planner.asset_job.note = Some(error);
                        // Another window may have committed while we were preparing.
                        s.find_planner_asset_job(scope, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_planner_asset_job(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let Some(form) = self.planner.asset_job.form.as_ref() else {
            return;
        };
        if form.prepared.scope() != &scope {
            return;
        }
        let (name, brief) = (form.name.read(cx), form.brief.read(cx));
        let Some(mode) = form.mode else { return };
        if name.is_composing()
            || brief.is_composing()
            || name.text.trim().is_empty()
            || brief.text.trim().is_empty()
        {
            return;
        }
        let (name, brief) = (name.text.to_string(), brief.text.to_string());
        let prepared = form.prepared.clone();
        let Some(alive) = self.begin_planner_asset_job(&scope, "Saving the linked draft…", cx)
        else {
            return;
        };
        let read = scope.clone();
        let admitted = alive.clone();
        let task = cx.background_executor().spawn(async move {
            let active = || {
                admitted
                    .load(Ordering::Acquire)
                    .then_some(())
                    .ok_or_else(|| CANCELLED.into())
            };
            active()?;
            let id = planner_link::confirm(&prepared, mode, &name, &brief, active)?;
            let opened = LinkedView::read(&read, &id);
            Ok::<_, String>((id, opened))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.finish_planner_asset_job(&scope, &alive) {
                    return;
                }
                match result {
                    Ok((id, opened)) => {
                        s.planner.asset_job.linked = Some(Ok(Some(LinkedJob {
                            id,
                            archived: false,
                        })));
                        s.planner.asset_job.form = None;
                        if let Err(error) =
                            opened.and_then(|view| s.install_planner_asset_job(&scope, view, cx))
                        {
                            s.planner.asset_job.note =
                                Some(format!("The linked job is saved. {error}"));
                            s.find_planner_asset_job(scope, cx);
                        }
                    }
                    Err(error) => {
                        s.planner.asset_job.note = Some(error);
                        // Give an explicit Open path after a competing commit,
                        // rather than leaving an obsolete confirmation in view.
                        s.find_planner_asset_job(scope, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_planner_asset_job(
        &mut self,
        scope: Scope,
        expected_id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.planner.asset_job.linked.as_ref().is_some_and(
            |record| matches!(record, Ok(Some(row)) if row.id == expected_id && !row.archived),
        ) {
            return;
        }
        let Some(alive) = self.begin_planner_asset_job(&scope, "Checking the linked draft…", cx)
        else {
            return;
        };
        let read = scope.clone();
        let task = cx
            .background_executor()
            .spawn(async move { LinkedView::read(&read, &expected_id) });
        cx.spawn(async move |entity, cx| {
            let opened = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.finish_planner_asset_job(&scope, &alive) {
                    return;
                }
                if let Err(error) =
                    opened.and_then(|view| s.install_planner_asset_job(&scope, view, cx))
                {
                    s.planner.asset_job.note = Some(error);
                    s.find_planner_asset_job(scope, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_planner_asset_mode(&mut self, scope: &Scope, mode: Mode, cx: &mut Context<Self>) {
        if self.planner_asset_matches(scope)
            && self.planner.asset_job.action.is_none()
            && let Some(form) = self.planner.asset_job.form.as_mut()
        {
            form.mode = Some(mode);
            cx.notify();
        }
    }

    pub(crate) fn sync_planner_asset_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.planner.asset_job.form else {
            return;
        };
        let width = (((window.viewport_size().width - px(240.)) * 0.55).min(px(450.)) - px(60.))
            .clamp(px(170.), px(400.));
        for field in [&form.name, &form.brief] {
            if field.read(cx).width != width {
                field.update(cx, |editor, _| editor.width = width);
            }
        }
    }

    pub(super) fn planner_asset_job_panel(
        &self,
        board: &Board,
        task: &Task,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let scope = self.planner.asset_job.scope.clone()?;
        if scope.task != task.id || !self.planner_asset_matches(&scope) {
            return None;
        }
        let ui = &self.planner.asset_job;
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(rgb(LINE))
            .child(small("ASSET STUDIO"))
            .children(ui.note.as_ref().map(|note| small(note.clone())));
        if let Some(action) = &ui.action {
            return Some(card.child(small(action.label)));
        }
        match &ui.linked {
            None => Some(card.child(small("Checking for a linked job…"))),
            Some(Err(error)) => Some(card.child(small(error.clone())).child(button(
                "check-task-asset-studio",
                "Check link again",
                false,
                cx,
                move |s, cx| {
                    if s.planner_asset_matches(&scope) {
                        s.find_planner_asset_job(scope.clone(), cx);
                        cx.notify();
                    }
                },
            ))),
            Some(Ok(Some(row))) if row.archived => Some(
                card.child(small(format!("Linked job: {}", row.id)))
                    .child(small(planner_link::ARCHIVED))
                    .child(button(
                        "check-task-archived-asset-studio",
                        "Check link again",
                        false,
                        cx,
                        move |s, cx| {
                            if s.planner_asset_matches(&scope) {
                                s.find_planner_asset_job(scope.clone(), cx);
                                cx.notify();
                            }
                        },
                    )),
            ),
            Some(Ok(Some(row))) => {
                let id = row.id.clone();
                Some(card.child(small(format!("Linked job: {id}"))).child(button(
                    "open-task-asset-studio",
                    "Open linked Asset Studio job",
                    true,
                    cx,
                    move |s, cx| {
                        s.open_planner_asset_job(scope.clone(), id.clone(), cx);
                    },
                )))
            }
            Some(Ok(None)) => {
                if let Some(form) = &ui.form {
                    return Some(card.child(self.planner_asset_job_form(board, scope, form, cx)));
                }
                if let Err(error) = board.check_production_handoff(task) {
                    return Some(card.child(small(error)));
                }
                if task.concept_id.is_none() || task.source.is_none() {
                    return Some(card.child(small(
                        "Link a Gallery concept and pin its PNG to prepare a job.",
                    )));
                }
                card = card.child(small(
                    "Use this task’s pinned Gallery image to start a manual draft.",
                ));
                Some(card.child(button(
                    "prepare-task-asset-studio",
                    "Prepare Asset Studio job",
                    false,
                    cx,
                    move |s, cx| {
                        s.prepare_planner_asset_job(scope.clone(), cx);
                    },
                )))
            }
        }
    }

    fn planner_asset_job_form(
        &self,
        board: &Board,
        scope: Scope,
        form: &Form,
        cx: &mut Context<Self>,
    ) -> Div {
        let source = &form.prepared.reference;
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Confirm a manual draft"))
            .child(small(format!(
                "{} · {}",
                source.concept_name, source.concept_id
            )))
            .child(small(source.image.name.clone()))
            .child(
                div().id("task-asset-preview").child(
                    img(form.preview.clone())
                        .w_full()
                        .h(px(145.))
                        .object_fit(gpui::ObjectFit::Contain),
                ),
            )
            .child(small("Source opens first. Nothing is generated or sent."));
        let composite = scope.clone();
        let props = scope.clone();
        card = card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(button(
                    "task-asset-mode-composite",
                    "Composite",
                    form.mode == Some(Mode::Composite),
                    cx,
                    move |s, cx| s.set_planner_asset_mode(&composite, Mode::Composite, cx),
                ))
                .child(button(
                    "task-asset-mode-prop-set",
                    "Prop Set",
                    form.mode == Some(Mode::PropSet),
                    cx,
                    move |s, cx| s.set_planner_asset_mode(&props, Mode::PropSet, cx),
                )),
        );
        for (id, label, field, height) in [
            ("task-asset-name", "Job name", &form.name, 34.),
            ("task-asset-brief", "Brief", &form.brief, 74.),
        ] {
            let editor = field.read(cx);
            let focus = editor.focus.clone();
            card = card.child(small(label)).child(
                div()
                    .id(id)
                    .p_1()
                    .w_full()
                    .h(px(height))
                    .border_1()
                    .border_color(rgb(LINE))
                    .overflow_y_scroll()
                    .track_scroll(&editor.scroll)
                    .on_mouse_down(MouseButton::Left, move |_, window, _| window.focus(&focus))
                    .child(field.clone()),
            );
        }
        let stale = form.prepared.board_revision() != board.revision();
        let ready = !stale
            && form.mode.is_some()
            && [&form.name, &form.brief].iter().all(|f| {
                let editor = f.read(cx);
                !editor.is_composing() && !editor.text.trim().is_empty()
            });
        if stale {
            card = card.child(small(
                "The Planner changed. Cancel and prepare the job again.",
            ));
        } else if !ready {
            card = card.child(small("Choose a mode and enter a job name and brief."));
        }
        let reset_scope = scope.clone();
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(ready.then(|| {
                    button(
                        "confirm-task-asset-studio",
                        "Create linked Asset Studio job",
                        true,
                        cx,
                        move |s, cx| {
                            s.confirm_planner_asset_job(scope.clone(), cx);
                        },
                    )
                }))
                .child(button(
                    "cancel-task-asset-studio",
                    "Cancel",
                    false,
                    cx,
                    move |s, cx| {
                        if s.planner_asset_matches(&reset_scope) {
                            s.planner.asset_job.form = None;
                            s.planner.asset_job.note = None;
                            cx.notify();
                        }
                    },
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_asset_character_entry_retires_only_the_foreground_ticket() {
        let alive = Arc::new(AtomicBool::new(true));
        let scope = Scope {
            root: PathBuf::from("/exact/project"),
            project: "project-A".into(),
            task: 7,
        };
        let mut state = State {
            scope: Some(scope.clone()),
            linked: Some(Ok(Some(LinkedJob {
                id: "asset-studio-job-saved".into(),
                archived: false,
            }))),
            action: Some(Action {
                alive: alive.clone(),
                label: "Saved before UI dispatch",
            }),
            ..State::default()
        };
        state.after_character_entry(Page::Tasks); // the Character action was refused
        assert_eq!(state.scope.as_ref(), Some(&scope));
        assert!(alive.load(Ordering::Acquire));
        state.after_character_entry(Page::Characters);
        state.after_character_entry(Page::Tasks); // same inspected task on return
        assert!(state.scope.is_none() && state.action.is_none() && state.linked.is_none());
        assert!(!alive.load(Ordering::Acquire));
    }
}
