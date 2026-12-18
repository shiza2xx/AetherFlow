//! Deliberate local edit of one exact approved Module in Geometry.
use super::*;
use crate::{
    asset_studio_jobs::catalog::image_roles::module_return::workbench::{
        self, Key, WorkbenchScope,
    },
    notebook_ui::Editor,
    production::{
        EditorOpen, MODULE_NOTE_BYTES, ModuleEditor, ModuleWorkDestination, ModuleWorkTarget,
        ModuleWorkingCopy, module_work_note,
    },
};
use gpui::{Entity, Subscription};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const LIVE: u8 = 0;
const ADMITTED: u8 = 1;
const CLOSED: u8 = 2;
const STOPPED: &str = "The Module Workbench was closed before saving.";
const BUSY: &str =
    "Another Module Workbench check is still running. Wait for it to finish, then try again.";
const TARGETS_PER_PAGE: usize = 8;

// This is not a view ticket. Closing a panel retires admission, but does not
// kill the already-owned verifier or free its memory budget for another one.
static HEADLESS_BUSY: AtomicBool = AtomicBool::new(false);

struct HeadlessPermit;

impl HeadlessPermit {
    fn take() -> Option<Self> {
        HEADLESS_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for HeadlessPermit {
    fn drop(&mut self) {
        HEADLESS_BUSY.store(false, Ordering::Release);
    }
}

struct Action {
    token: Arc<AtomicU8>,
    label: &'static str,
}

impl Drop for Action {
    fn drop(&mut self) {
        let _ = self
            .token
            .compare_exchange(LIVE, CLOSED, Ordering::AcqRel, Ordering::Acquire);
    }
}

fn admit(token: &AtomicU8) -> Result<(), String> {
    token
        .compare_exchange(LIVE, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| STOPPED.into())
}

#[derive(Clone, PartialEq)]
struct ContextKey {
    root: PathBuf,
    project: String,
    draft: Draft,
}

pub(super) struct Panel {
    context: ContextKey,
    session: Arc<()>,
    scope: Option<Arc<WorkbenchScope>>,
    action: Option<Action>,
    picked: Option<usize>,
    target_page: usize,
    pub(super) note_field: Entity<Editor>,
    _note_observer: Subscription,
    note: Option<String>,
    pub(super) copy: Option<Arc<ModuleWorkingCopy>>,
}

enum FolderIntent {
    Create {
        target: ModuleWorkTarget,
        note: String,
    },
    Select,
}

enum Work {
    Inspect(Key, bool, Option<crate::ui_context_live::ModuleManagedSelection>),
    Create(
        Arc<WorkbenchScope>,
        ModuleWorkTarget,
        String,
        ModuleWorkDestination,
    ),
    Select(Arc<WorkbenchScope>, PathBuf),
    Open(Arc<WorkbenchScope>, Arc<ModuleWorkingCopy>),
    Submit(Arc<WorkbenchScope>, Arc<ModuleWorkingCopy>),
}

enum Output {
    Scope(WorkbenchScope),
    Managed(WorkbenchScope, ModuleWorkingCopy),
    Copy(ModuleWorkingCopy),
    Open(ModuleEditor),
    Saved(Draft),
}

impl Work {
    fn headless(&self) -> bool {
        matches!(self, Self::Create(..) | Self::Submit(..))
    }

    fn run(self, context: &ContextKey, token: &AtomicU8) -> Result<Output, String> {
        if token.load(Ordering::Acquire) != LIVE {
            return Err(STOPPED.into());
        }
        match self {
            Self::Inspect(key, reread, managed) => {
                if reread {
                    let latest = asset_studio_jobs::open_drafts(&context.root, &context.project)?;
                    if latest.iter().find(|job| job.id == context.draft.id) != Some(&context.draft) {
                        return Err("The exact approved job changed. Reopen Geometry.".into());
                    }
                }
                let scope = workbench::inspect(&context.root, &context.project, &context.draft, &key)?;
                if let Some(managed) = managed {
                    let copy = scope.select_managed(&managed)?;
                    Ok(Output::Managed(scope, copy))
                } else {
                    Ok(Output::Scope(scope))
                }
            }
            Self::Create(scope, target, note, folder) => scope
                .create(&target, &note, folder, || admit(token))
                .map(Output::Copy),
            Self::Select(scope, folder) => scope.select(&folder).map(Output::Copy),
            Self::Open(scope, copy) => scope.check_editor(&copy).map(Output::Open),
            Self::Submit(scope, copy) => scope.submit(&copy, || admit(token)).map(Output::Saved),
        }
    }
}

impl Studio {
    fn module_workbench_context(&self) -> Option<ContextKey> {
        let project = self.project.as_ref()?;
        let draft = self.asset_studio_ui.selected.as_ref()?;
        (self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && self.asset_studio_ui.archive_panel.is_none()
            && self.catalog_root.as_ref() == Some(&project.root)
            && self.scope_matches(&project.root, &project.info.id, draft))
        .then(|| ContextKey {
            root: project.root.clone(),
            project: project.info.id.clone(),
            draft: draft.clone(),
        })
    }

    fn module_workbench_matches(&self, session: &Arc<()>, token: &Arc<AtomicU8>) -> bool {
        let Some(panel) = &self.asset_studio_ui.module_workbench else {
            return false;
        };
        Arc::ptr_eq(&panel.session, session)
            && panel
                .action
                .as_ref()
                .is_some_and(|action| Arc::ptr_eq(&action.token, token))
            && self.module_workbench_context().as_ref() == Some(&panel.context)
    }

    pub(crate) fn remote_module_geometry(&self) -> Option<(String, u64)> {
        let ui = &self.asset_studio_ui;
        if self.page != Page::Assets || self.import_busy || self.chat.busy()
            || self.entry.is_some() || self.drag.is_some() || self.archive_ui.open
            || ui.new_job.is_some() || ui.archive_panel.is_some() || ui.picker.is_some()
            || ui.brief.is_some() || ui.reference_preview.is_some() || ui.composition_preview.is_some()
            || ui.image_request_preview.is_some() || ui.depth_request_preview.is_some()
            || ui.image_prompt_batch.is_some() || ui.image_review_queue.is_some()
            || ui.image_prompt_editor.is_some() || ui.image_candidate_card.is_some()
            || ui.depth_review.is_some() || ui.module_preview.is_some() || ui.foliage_atlas.is_some()
            || ui.module_workbench.is_some() || ui.material_editor.is_some() || ui.shared_model_action.is_some()
            || ui.material_action.is_some() || ui.handoff_action.is_some()
        {
            return None;
        }
        let context = self.module_workbench_context()?;
        (context.draft.stage == Stage::Geometry).then(|| (
            context.draft.id.clone(), context.draft.exact_view_revision(&context.project)
        ))
    }

    pub(crate) fn open_remote_module_panel(
        &mut self, item: uuid::Uuid, artifact: &str, managed: Option<crate::ui_context_live::ModuleManagedSelection>, cx: &mut Context<Self>,
    ) -> Option<Arc<()>> {
        self.remote_module_geometry()?;
        let key = self.asset_studio_ui.module_rows.iter().filter_map(|row| row.workbench.as_ref())
            .find(|key| key.item_id() == item && key.source_sha256() == artifact)?.clone();
        self.mount_module_workbench(key, true, managed, cx);
        Some(self.asset_studio_ui.module_workbench.as_ref()?.session.clone())
    }

    pub(super) fn open_module_workbench(&mut self, key: Key, cx: &mut Context<Self>) {
        self.mount_module_workbench(key, false, None, cx);
    }

    fn mount_module_workbench(&mut self, key: Key, reread: bool, managed: Option<crate::ui_context_live::ModuleManagedSelection>, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.asset_studio_ui.module_workbench.is_some()
            || !self
                .asset_studio_ui
                .module_rows
                .iter()
                .any(|r| r.workbench.as_ref() == Some(&key))
        {
            return;
        }
        let Some(context) = self.module_workbench_context() else {
            return;
        };
        let note_field = cx.new(|cx| {
            let mut field = Editor::plain_field(String::new(), MODULE_NOTE_BYTES, true, cx);
            field.width = px(400.);
            field
        });
        let edit_observer = cx.observe(&note_field, |_, _, cx| cx.notify());
        self.asset_studio_ui.module_preview = None;
        self.asset_studio_ui.foliage_atlas = None;
        self.asset_studio_ui.cancel_texture_actions();
        self.asset_studio_ui.module_workbench = Some(Panel {
            context,
            session: Arc::new(()),
            scope: None,
            action: None,
            picked: None,
            target_page: 0,
            note_field,
            _note_observer: edit_observer,
            note: None,
            copy: None,
        });
        self.start_module_work(
            "Checking the exact approved Module…",
            Work::Inspect(key, reread, managed),
            cx,
        );
    }

    fn begin_module_work(
        &mut self,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<(ContextKey, Arc<()>, Arc<AtomicU8>)> {
        if self.import_busy || self.chat.busy() || self.asset_studio_ui.picker.is_some() {
            return None;
        }
        let context = self.module_workbench_context()?;
        let panel = self.asset_studio_ui.module_workbench.as_mut()?;
        if panel.context != context || panel.action.is_some() {
            return None;
        }
        let token = Arc::new(AtomicU8::new(LIVE));
        panel.action = Some(Action {
            token: token.clone(),
            label,
        });
        panel.note = None;
        cx.notify();
        Some((context, panel.session.clone(), token))
    }

    fn start_module_work(&mut self, label: &'static str, work: Work, cx: &mut Context<Self>) {
        if let Some(ticket) = self.begin_module_work(label, cx) {
            self.spawn_module_work(ticket, work, cx);
        }
    }

    fn spawn_module_work(
        &mut self,
        ticket: (ContextKey, Arc<()>, Arc<AtomicU8>),
        work: Work,
        cx: &mut Context<Self>,
    ) {
        let (context, session, token) = ticket;
        let permit = if work.headless() {
            let Some(permit) = HeadlessPermit::take() else {
                if self.module_workbench_matches(&session, &token) {
                    let panel = self.asset_studio_ui.module_workbench.as_mut().unwrap();
                    panel.action = None;
                    panel.note = Some(BUSY.into());
                    cx.notify();
                }
                return;
            };
            Some(permit)
        } else {
            None
        };
        let background_token = token.clone();
        let task = cx.background_executor().spawn(async move {
            let _permit = permit;
            work.run(&context, &background_token)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.module_workbench_matches(&session, &token) {
                    return;
                }
                let result = match result {
                    Ok(Output::Open(editor)) => {
                        #[cfg(test)]
                        let dispatched = if let Some(capture) = &s.asset_studio_ui.module_workbench_editor_capture {
                            editor.test_handoff().map(|request| {
                                capture.lock().expect("workbench capture lock").push(request);
                                EditorOpen::Started
                            })
                        } else {
                            editor.launch()
                        };
                        #[cfg(not(test))]
                        let dispatched = editor.launch();
                        // Dispatch happens only while the same panel/action is still mounted.
                        let notice = match dispatched {
                            Ok(EditorOpen::Started) => "Blender started for working.blend. Edit only the chosen mesh positions, save, then submit for review.".into(),
                            Ok(EditorOpen::AlreadyRunning) => "Blender is already running for this working copy.".into(),
                            Err(error) => error,
                        };
                        let panel = s.asset_studio_ui.module_workbench.as_mut().unwrap();
                        panel.action = None;
                        panel.note = Some(notice);
                        cx.notify();
                        return;
                    }
                    other => other,
                };
                let panel = s.asset_studio_ui.module_workbench.as_mut().unwrap();
                panel.action = None;
                match result {
                    Ok(Output::Scope(scope)) => {
                        if let [only] = &scope.targets[..] {
                            panel.picked = Some(only.node);
                        }
                        panel.scope = Some(Arc::new(scope));
                    }
                    Ok(Output::Managed(scope, copy)) => {
                        panel.picked = Some(copy.target().node);
                        panel.scope = Some(Arc::new(scope));
                        panel.copy = Some(Arc::new(copy));
                        panel.note = Some("Verified managed copy. Click Open in Blender to launch it.".into());
                    }
                    Ok(Output::Copy(copy)) => {
                        let fresh = copy.can_open();
                        panel.picked = Some(copy.target().node);
                        panel.copy = Some(Arc::new(copy));
                        panel.note = Some(if fresh {
                            "Working copy saved. Open in Blender, or keep it for later."
                        } else {
                            "Exact saved copy checked. Submit working.blend after your Blender edit."
                        }.into());
                    }
                    Ok(Output::Saved(saved)) => {
                        s.asset_studio_ui.module_workbench = None;
                        if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id) {
                            *row = saved.clone();
                        }
                        s.asset_studio_ui.selected = Some(saved);
                        s.reload_studio_photo_export(cx);
                        s.asset_studio_ui.error = Some("Audited correction saved for review. The approved Module is unchanged.".into());
                    }
                    Ok(Output::Open(_)) => unreachable!("checked editor handled before updating the panel"),
                    Err(error) => panel.note = Some(error),
                }
                cx.notify();
            });
        }).detach();
    }

    fn choose_module_workbench_folder(&mut self, create: bool, cx: &mut Context<Self>) {
        if create && self.note_module_worker_busy(cx) {
            return;
        }
        let Some(panel) = &self.asset_studio_ui.module_workbench else {
            return;
        };
        let Some(scope) = &panel.scope else { return };
        if panel.copy.is_some() {
            return;
        }
        let intent = if create {
            let Some(target) = scope.targets.iter().find(|t| Some(t.node) == panel.picked) else {
                return;
            };
            let Ok(note) = module_work_note(&panel.note_field.read(cx).text) else {
                return;
            };
            FolderIntent::Create {
                target: target.clone(),
                note: note.into(),
            }
        } else {
            FolderIntent::Select
        };
        let scope = scope.clone();
        let Some(ticket) = self.begin_module_work("Choose one folder…", cx) else {
            return;
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if create {
                    "Choose a parent folder for a new Module working copy"
                } else {
                    "Choose the exact saved Module working-copy folder"
                }
                .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let choice = picker.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.module_workbench_matches(&ticket.1, &ticket.2) {
                    return;
                }
                let panel = s.asset_studio_ui.module_workbench.as_mut().unwrap();
                match choice {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        let path = items.remove(0);
                        let work = match intent {
                            FolderIntent::Create { target, note } => {
                                match ModuleWorkDestination::choose(&ticket.0.root, &path) {
                                    Ok(destination) => {
                                        Work::Create(scope, target, note, destination)
                                    }
                                    Err(error) => {
                                        panel.action = None;
                                        panel.note = Some(error);
                                        cx.notify();
                                        return;
                                    }
                                }
                            }
                            FolderIntent::Select => Work::Select(scope, path),
                        };
                        panel.action.as_mut().unwrap().label = if create {
                            "Blender is building and reopening the approved copy…"
                        } else {
                            "Checking the exact saved Module copy…"
                        };
                        s.spawn_module_work(ticket, work, cx);
                    }
                    other => {
                        panel.action = None;
                        panel.note = match other {
                            Ok(Ok(None)) => None,
                            Ok(Ok(Some(_))) => Some("Choose exactly one folder.".into()),
                            _ => Some("Cannot open the local Module folder chooser.".into()),
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn use_module_working_copy(&mut self, open: bool, cx: &mut Context<Self>) {
        if !open && self.note_module_worker_busy(cx) {
            return;
        }
        let Some(panel) = &self.asset_studio_ui.module_workbench else {
            return;
        };
        let (Some(scope), Some(copy)) = (&panel.scope, &panel.copy) else {
            return;
        };
        if open && !copy.can_open() {
            return;
        }
        let (scope, copy) = (scope.clone(), copy.clone());
        if open {
            self.start_module_work(
                "Checking the fresh working copy and Blender…",
                Work::Open(scope, copy),
                cx,
            );
        } else {
            self.start_module_work(
                "Blender is auditing saved positions and reopening the correction…",
                Work::Submit(scope, copy),
                cx,
            );
        }
    }

    fn note_module_worker_busy(&mut self, cx: &mut Context<Self>) -> bool {
        if !HEADLESS_BUSY.load(Ordering::Acquire) {
            return false;
        }
        if let Some(panel) = &mut self.asset_studio_ui.module_workbench
            && panel.action.is_none()
        {
            panel.note = Some(BUSY.into());
            cx.notify();
        }
        true
    }

    fn close_module_workbench(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.asset_studio_ui.module_workbench.take()
            && panel
                .action
                .as_ref()
                .is_some_and(|action| action.token.load(Ordering::Acquire) == ADMITTED)
            && self.module_workbench_context().as_ref() == Some(&panel.context)
        {
            // If Close arrives after writer admission, don't pretend to roll back.
            self.select_studio_draft_for(&panel.context.draft.id, Some(&panel.context.draft), cx);
        }
        cx.notify();
    }

    pub(super) fn studio_module_workbench(
        &self,
        panel: &Panel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut body = div().id("studio-module-workbench").w_full().flex().flex_col().gap_2()
            .child(title("Module Workbench"))
            .child(small("Correct positions on one mesh. Keep its topology, UVs and packed materials as they are."))
            .child(div().flex().child(button("studio-module-workbench-close", "Close", false, cx,
                |s, cx| s.close_module_workbench(cx))))
            .children(panel.note.as_ref().map(|note| small(note.clone())));
        if let Some(action) = &panel.action {
            return body.child(small(action.label));
        }
        let Some(scope) = &panel.scope else {
            return body;
        };
        let paint_scope = self.entry.is_none() && self.drag.is_none() && !self.archive_ui.open
            && self.asset_studio_ui.picker.is_none()
            && self.scope_matches(&scope.root,&scope.project,&scope.draft);
        let operation = panel.copy.as_ref().and_then(|copy| copy.managed_operation());
        let painted = (paint_scope && operation.is_none())
            .then(|| self.live_ui_context.module_paint(&panel.session, None)).flatten();
        body = body.child(div().relative().flex()
            .child(small(format!("Module: {}", scope.module_name)))
            .children(painted));

        let mut actions = div().flex().flex_wrap().gap_2();
        if let Some(copy) = &panel.copy {
            body = body
                .child(small(format!("Selected mesh: {}", copy.target().name)))
                .child(small(format!("Edit note: {}", copy.note())))
                .child(small(copy.directory.display().to_string()))
                .child(small(
                    "Edit only working.blend. Leave every other file in the folder unchanged.",
                ));
            if copy.can_open() {
                let confirm = button(
                    "studio-module-workbench-open",
                    "Open in Blender",
                    false,
                    cx,
                    |s, cx| s.use_module_working_copy(true, cx),
                );
                let observed = (paint_scope && operation.is_some())
                    .then(||self.live_ui_context.module_paint(&panel.session, operation)).flatten();
                actions = if operation.is_some() {
                    actions.child(div().relative().child(confirm).children(observed))
                } else {
                    actions.child(confirm)
                };
            }
            actions = actions.child(button(
                "studio-module-workbench-submit",
                "Submit saved edit for review",
                true,
                cx,
                |s, cx| s.use_module_working_copy(false, cx),
            ));
        } else {
            body = body.child(small("Choose the exact mesh to correct."));
            let start = panel.target_page * TARGETS_PER_PAGE;
            for target in scope.targets.iter().skip(start).take(TARGETS_PER_PAGE) {
                let node = target.node;
                let session = panel.session.clone();
                body = body.child(div().flex().child(button(
                    SharedString::from(format!("studio-module-workbench-object-{node}")),
                    SharedString::from(format!("{} · node {}", target.name, node)),
                    panel.picked == Some(node),
                    cx,
                    move |s, cx| {
                        if let Some(panel) = &mut s.asset_studio_ui.module_workbench
                            && Arc::ptr_eq(&session, &panel.session)
                            && panel.action.is_none()
                            && panel.copy.is_none()
                        {
                            panel.picked = Some(node);
                            cx.notify();
                        }
                    },
                )));
            }
            if scope.targets.len() > TARGETS_PER_PAGE {
                let session = panel.session.clone();
                let pages = scope.targets.len().div_ceil(TARGETS_PER_PAGE);
                let mut nav = div().flex().gap_2().items_center().child(small(format!(
                    "Mesh page {} of {pages}",
                    panel.target_page + 1
                )));
                for (id, label, page) in [
                    (
                        "studio-module-workbench-previous",
                        "Previous",
                        panel.target_page.checked_sub(1),
                    ),
                    (
                        "studio-module-workbench-next",
                        "Next",
                        (panel.target_page + 1 < pages).then_some(panel.target_page + 1),
                    ),
                ] {
                    if let Some(page) = page {
                        let session = session.clone();
                        nav = nav.child(button(id, label, false, cx, move |s, cx| {
                            if let Some(panel) = &mut s.asset_studio_ui.module_workbench
                                && Arc::ptr_eq(&session, &panel.session)
                                && panel.action.is_none()
                                && panel.copy.is_none()
                            {
                                panel.target_page = page;
                                cx.notify();
                            }
                        }));
                    }
                }
                body = body.child(nav);
            }
            let note_focus = panel.note_field.read(cx).focus.clone();
            body = body.child(small("What needs to change?")).child(
                div()
                    .id("studio-module-workbench-note")
                    .h(px(96.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(gpui::rgb(crate::LINE))
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                        if !note_focus.is_focused(window) {
                            window.focus(&note_focus);
                        }
                    })
                    .child(panel.note_field.clone()),
            );
            if panel.picked.is_some() && module_work_note(&panel.note_field.read(cx).text).is_ok() {
                actions = actions.child(button(
                    "studio-module-workbench-create",
                    "Create working copy",
                    true,
                    cx,
                    |s, cx| s.choose_module_workbench_folder(true, cx),
                ));
            } else {
                body = body.child(small(
                    "Select a mesh and enter a short edit note to create a copy.",
                ));
            }
            actions = actions.child(button(
                "studio-module-workbench-select",
                "Select saved copy",
                false,
                cx,
                |s, cx| s.choose_module_workbench_folder(false, cx),
            ));
        }
        body.child(actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_workbench_worker_permit_outlives_retired_view_ticket() {
        let permit = HeadlessPermit::take().unwrap();
        let main = Arc::new(AtomicU8::new(LIVE));
        let view = Action {
            token: main.clone(),
            label: "Checking",
        };
        drop(view);
        assert_eq!(main.load(Ordering::Acquire), CLOSED);
        assert!(HeadlessPermit::take().is_none());
        drop(permit);
        assert!(HeadlessPermit::take().is_some());
    }
}
