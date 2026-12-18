//! The existing Character Source screen's local plan panel; no tool or agent launch.
use super::*;
use production::{character_reference_plan::{self as plan, PlanStatus, SourceScope},
    production_session::{DraftKey,Owner,Store}};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct State {
    action: Option<Action>,
    status: Option<PlanStatus>,
    preview: Option<Preview>,
    draft: Option<Draft>,
    note: Option<String>,
}

struct Action(Arc<AtomicBool>);
impl Drop for Action {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Draft {
    scope: SourceScope,
    editor: Entity<Editor>,
    _subscription: Subscription,
    original: String,
}

enum Preview {
    Art(usize, Arc<RenderImage>),
    Markdown(usize, String),
}

pub(super) enum Job {
    Status,
    Art(usize),
    History(usize),
    Edit,
    Returned(Store,Owner,DraftKey),
    Enable(bool),
    Save(String),
}

enum ResultRow {
    Status(PlanStatus),
    Art(usize, image::RgbaImage),
    History(usize, String),
    Editor{draft:String, original:String},
    Saved(Route, String),
}

impl ProductionUi {
    pub(super) fn close_character_plan_preview(&mut self) {
        if let Some(Preview::Art(_, image)) = self.character_plan.preview.take() {
            self.retired_view_images.push(image);
        }
    }

    pub(super) fn clear_character_plan(&mut self) {
        self.close_character_plan_preview();
        self.character_plan = State::default();
    }

    pub(super) fn character_plan_can_continue(&self) -> bool {
        self.character_plan.action.is_none()
            && self.character_plan.draft.is_none()
            && (!self.route.character_plan_enabled()
                || matches!(self.character_plan.status, Some(PlanStatus::Current(_))))
    }
}

impl Studio {
    pub(super) fn character_plan_scope(&self) -> Option<SourceScope> {
        let ui = &self.production_ui;
        if self.page != Page::Production || ui.chosen != 0 {
            return None;
        }
        let (project, card) = self.project.as_ref().zip(self.catalog.selected())?;
        if ui.root.as_ref() != Some(&card.path(&project.root)) {
            return None;
        }
        SourceScope::new(&project.root, &project.info.id, card, ui.route.revision).ok()
    }

    pub(crate) fn character_plan_source_changed(&mut self, cx: &mut Context<Self>) {
        if self.character_plan_scope().is_none() {
            return;
        }
        let ui = &mut self.production_ui;
        ui.close_character_plan_preview();
        ui.character_plan.action = None;
        ui.character_plan.status = None;
        ui.character_plan.note = ui.character_plan.draft.as_ref().map(|_| {
            "Source artwork changed during this edit. Cancel this draft and reopen the plan for the new artwork.".into()
        });
        self.character_plan_job(Job::Status, cx);
    }

    pub(super) fn character_plan_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let Some(scope) = self.character_plan_scope() else {
            return;
        };
        let ui = &mut self.production_ui;
        if self.import_busy || self.chat.busy() || ui.character_plan.action.is_some() {
            return;
        }
        if matches!(&job,Job::Returned(..)) && ui.character_plan.draft.is_some() {
            ui.character_plan.note=Some("Finish or cancel the open edit before reviewing the returned draft.".into());
            cx.notify();
            return;
        }
        if matches!(&job, Job::Save(_))
            && ui
                .character_plan
                .draft
                .as_ref()
                .is_none_or(|d| d.scope != scope)
        {
            ui.character_plan.note = Some(
                "Source artwork changed during this edit. Cancel this draft and reopen the plan for the new artwork.".into()
            );
            cx.notify();
            return;
        }
        if matches!(&job, Job::Art(_) | Job::History(_) | Job::Edit | Job::Returned(..)) {
            ui.close_character_plan_preview();
        }
        let state = &mut ui.character_plan;
        state.action = Some(Action(Arc::new(AtomicBool::new(true))));
        if !matches!(&job, Job::Status) {
            state.note = None;
        }
        let ticket = state.action.as_ref().unwrap().0.clone();
        let permit = ticket.clone();
        let work = scope.clone();
        let task = cx.background_executor().spawn(async move {
            let live = || permit.load(Ordering::Acquire);
            if !live() {
                return Err("The reference plan panel was closed.".into());
            }
            match job {
                Job::Status => work.status().map(ResultRow::Status),
                Job::Art(i) => work.artwork(i).map(|image| ResultRow::Art(i, image)),
                Job::History(i) => work.history(i).map(|text| ResultRow::History(i, text)),
                Job::Edit => work.edit().map(|text|ResultRow::Editor{draft:text.clone(),original:text}),
                Job::Returned(store,owner,key) => store.open_source_draft(&owner,&key)
                    .and_then(|markdown|work.review_returned(&markdown))
                    .map(|(draft,original)|ResultRow::Editor{draft,original}),
                Job::Enable(enabled) => work.set_enabled(enabled, live).map(|route| {
                    ResultRow::Saved(route, if enabled {
                        "Reference plan enabled. Inspect the artwork, then write and save a plan."
                    } else {
                        "Reference plan disabled. Saved versions are kept."
                    }.into())
                }),
                Job::Save(text) => work.save(&text, live).map(|route| {
                    let version = route.character_plan_versions();
                    ResultRow::Saved(
                        route,
                        format!("Version {version} saved. Source artwork has not advanced."),
                    )
                }),
            }
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |s, cx| {
                if s.character_plan_scope().as_ref() != Some(&scope) {
                    return;
                }
                let ui = &mut s.production_ui;
                let state = &mut ui.character_plan;
                if state
                    .action
                    .as_ref()
                    .is_none_or(|a| !Arc::ptr_eq(&ticket, &a.0))
                {
                    return;
                }
                state.action = None;
                match result {
                    Err(error) => state.note = Some(error),
                    Ok(ResultRow::Status(status)) => state.status = Some(status),
                    Ok(ResultRow::Art(i, mut image)) => {
                        for pixel in image.pixels_mut() {
                            pixel.0.swap(0, 2);
                        }
                        state.preview = Some(Preview::Art(
                            i,
                            Arc::new(RenderImage::new([image::Frame::new(image)])),
                        ));
                    }
                    Ok(ResultRow::History(i, text)) => {
                        state.preview = Some(Preview::Markdown(i, text))
                    }
                    Ok(ResultRow::Editor{draft,original}) => {
                        let editor = cx.new(|cx| {
                            let mut editor =
                                Editor::plain_field(draft, plan::EDIT_BYTES, true, cx);
                            editor.width = px(482.);
                            editor
                        });
                        let subscription = cx.observe(&editor, |_, _, cx| cx.notify());
                        state.draft = Some(Draft {
                            scope,
                            editor,
                            _subscription: subscription,
                            original,
                        });
                    }
                    Ok(ResultRow::Saved(route, note)) => {
                        ui.route = route;
                        state.note = Some(note);
                        state.draft = None;
                        state.status = None;
                        s.refresh_session_header();
                        s.character_plan_job(Job::Status, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn character_reference_plan_panel(
        &self,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let current = self.character_plan_scope()?;
        let card = self.catalog.selected()?;
        let ui = &self.production_ui;
        let state = &ui.character_plan;
        let enabled = ui.route.character_plan_enabled();
        let actions = state.action.is_none() && !self.import_busy && !self.chat.busy();
        let mut root = panel().id("character-reference-plan").p_2().gap_2().flex_shrink_0()
            .child(title("Reference plan"))
            .child(small("Optional. Write local guidance or review an explicitly requested Codex draft. Save and Continue are separate."))
            .child(small(state.status.as_ref().map_or_else(|| {
                if enabled && card.references.is_empty() { "Add source artwork before writing the reference plan.".into() }
                else if enabled { "Checking the current reference plan…".into() }
                else { PlanStatus::Disabled.note() }
            }, PlanStatus::note)).id("character-plan-status"));
        if let Some(note) = &state.note {
            root = root.child(small(note.clone()).id("character-plan-note"));
        }
        if let Some(draft) = &state.draft {
            let focus = draft.editor.read(cx).focus.clone();
            let scroll = draft.editor.read(cx).scroll.clone();
            let editable = draft.scope == current && !draft.editor.read(cx).is_composing();
            let changed = draft.editor.read(cx).text.as_ref() != draft.original.as_str();
            root = root.child(small("Fill the nine sections. Mark inferred details with “Assumption:” or “Допущение:”."))
                .child(
                    div().id("character-plan-editor").w_full().min_w_0().h(px(190.))
                        .border_1().border_color(rgb(LINE)).overflow_y_scroll().track_scroll(&scroll)
                        .cursor(gpui::CursorStyle::IBeam)
                        .on_mouse_down(gpui::MouseButton::Left, move |_, w, _| {
                            if !focus.is_focused(w) { w.focus(&focus); }
                        })
                        .child(draft.editor.clone())
                )
                .child(div().flex().flex_wrap().gap_2()
                    .children((actions && changed && editable).then(|| button(
                        "character-plan-save", "Save new version", true, cx, |s, cx| {
                            let Some(d) = s.production_ui.character_plan.draft.as_ref() else { return; };
                            if d.editor.read(cx).is_composing() { return; }
                            let text = d.editor.read(cx).text.to_string();
                            s.character_plan_job(Job::Save(text), cx);
                        },
                    )))
                    .children(actions.then(|| button("character-plan-cancel", "Cancel edit", false, cx, |s, cx| {
                        s.production_ui.character_plan.draft = None;
                        s.production_ui.character_plan.note = None;
                        cx.notify();
                    }))));
            return Some(root);
        }
        if active && actions {
            let mut buttons = div().flex().flex_wrap().gap_2().child(button(
                if enabled {
                    "character-plan-disable"
                } else {
                    "character-plan-enable"
                },
                if enabled {
                    "Turn plan off"
                } else {
                    "Use a reference plan"
                },
                false,
                cx,
                move |s, cx| s.character_plan_job(Job::Enable(!enabled), cx),
            ));
            if enabled && !card.references.is_empty() {
                buttons = buttons.child(button(
                    "character-plan-edit",
                    "Write or edit plan",
                    true,
                    cx,
                    |s, cx| s.character_plan_job(Job::Edit, cx),
                ));
            }
            root = root.child(buttons);
        }
        if actions && !card.references.is_empty() {
            let mut choices = div().flex().flex_wrap().gap_2();
            for (i, _) in card.references.iter().enumerate() {
                choices = choices.child(button(
                    SharedString::from(format!("character-plan-art-{i}")),
                    format!("Artwork {}", i + 1),
                    false,
                    cx,
                    move |s, cx| s.character_plan_job(Job::Art(i), cx),
                ));
            }
            root = root
                .child(small("Inspect a saved original before writing."))
                .child(choices);
        }
        if actions && ui.route.character_plan_versions() > 0 {
            let mut versions = div().flex().flex_wrap().gap_2();
            for v in (1..=ui.route.character_plan_versions()).rev() {
                versions = versions.child(button(
                    SharedString::from(format!("character-plan-history-{v}")),
                    format!("Version {v}"),
                    false,
                    cx,
                    move |s, cx| s.character_plan_job(Job::History(v), cx),
                ));
            }
            root = root
                .child(small("Saved versions · read-only"))
                .child(versions);
        }
        if let Some(preview) = &state.preview {
            let mut view = panel()
                .id("character-plan-preview")
                .p_2()
                .gap_2()
                .flex_shrink_0()
                .child(button(
                    "character-plan-close",
                    "Close preview",
                    false,
                    cx,
                    |s, cx| {
                        s.production_ui.close_character_plan_preview();
                        cx.notify();
                    },
                ));
            match preview {
                Preview::Art(i, pixels) => {
                    let name = &card.references.get(*i)?.name;
                    view = view
                        .child(small(format!(
                            "Artwork {} · {name} · verified original",
                            i + 1
                        )))
                        .child(
                            div()
                                .id("character-plan-artwork-preview")
                                .relative()
                                .w_full()
                                .h(px(224.))
                                .overflow_hidden()
                                .bg(rgb(0x191919))
                                .child(
                                    img(pixels.clone())
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .w_full()
                                        .h(px(224.))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        );
                }
                Preview::Markdown(v, text) => {
                    view = view
                        .child(small(format!(
                            "Version {v} · exact saved Markdown · read-only"
                        )))
                        .child(
                            div()
                                .id("character-plan-markdown")
                                .h(px(218.))
                                .overflow_y_scroll()
                                .child(small(text.clone()).flex_shrink_0()),
                        );
                }
            }
            root = root.child(view);
        }
        Some(root)
    }
}
