//! User-only capture and checked Open in the Character Model Review dock.
use crate::{
    LINE, MUTED, PANEL, Page, Studio, Tab, WHITE, button, glb,
    model_surface::ModelSurface,
    viewer_capture::{self, Owner, Source},
};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px, rgb};
use std::sync::Arc;

const VIEW_CHANGED: &str = "The viewport changed. Save the settled Material view again.";
const WAIT: &str = "Wait for the Material viewport to finish before saving.";

#[derive(Default)]
pub(crate) struct Ui {
    ticket: Option<Arc<()>>,
    running: bool,
    note: Option<String>,
}

impl Ui {
    pub(crate) fn retire(&mut self) {
        self.ticket = None;
        self.note = None;
    }

    fn begin(&mut self, note: &str) -> Arc<()> {
        let ticket = Arc::new(());
        self.ticket = Some(ticket.clone());
        self.running = true;
        self.note = Some(note.into());
        ticket
    }

    fn matches(&self, ticket: &Arc<()>) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, ticket))
    }

    fn finish(&mut self, ticket: &Arc<()>) -> bool {
        self.running = false;
        if self.matches(ticket) {
            self.ticket = None;
            self.note = None;
            true
        } else {
            false
        }
    }
}

impl Studio {
    fn capture_owner(&self) -> Option<Owner> {
        if self.page != Page::Review
            || self.tab != Tab::Review
            || self.archive_ui.open
            || self.entry.is_some()
            || self.import_busy
            || self.chat.busy()
            || !self.in_character_scope()
        {
            return None;
        }
        let project = self.project.as_ref()?;
        if self.catalog_root.as_ref()? != &project.root {
            return None;
        }
        Some(Owner {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: self.catalog.selected()?.id.clone(),
        })
    }

    fn capture_source(&self) -> Option<(Source, Entity<ModelSurface>, Arc<glb::Scene>)> {
        let owner = self.capture_owner()?;
        let slot = self.slot?;
        let revision = self.review_state.get(slot)?.clone();
        Some((
            Source {
                owner,
                slot,
                revision,
            },
            self.surface.clone()?,
            self.glb.clone()?,
        ))
    }

    pub(crate) fn sync_viewport_capture(&mut self) {
        if self.capture_owner().is_none() {
            self.viewport_capture.retire();
        }
    }

    fn save_viewport_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewport_capture.running {
            return;
        }
        let Some((source, surface, model)) = self.capture_source() else {
            return;
        };
        let Some(frame) = surface.read(cx).capture_frame(window) else {
            self.viewport_capture.note = Some(WAIT.into());
            cx.notify();
            return;
        };
        let source_seal = match source.clone().seal() {
            Ok(seal) => seal,
            Err(error) => {
                self.viewport_capture.note = Some(error);
                cx.notify();
                return;
            }
        };
        let stamp = frame.stamp;
        let surface_id = surface.entity_id();
        let ticket = self
            .viewport_capture
            .begin("Checking and saving the painted frame…");
        let resize_ticket = ticket.clone();
        let resize = cx.observe_window_bounds(window, move |s, _, cx| {
            if s.viewport_capture.matches(&resize_ticket) {
                s.viewport_capture.ticket = None;
                s.viewport_capture.note = Some(VIEW_CHANGED.into());
                cx.notify();
            }
        });
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let pixels = frame
                .image
                .as_bytes(0)
                .ok_or("The painted frame is unavailable.")?;
            source_seal.prepare(&model, pixels, frame.size(), frame.view())
        });
        cx.spawn_in(window, async move |entity, cx| {
            let _resize = resize;
            let prepared = task.await;
            let _ = cx.update(|window, app| {
                let _ = entity.update(app, |s, cx| {
                    if !s.viewport_capture.finish(&ticket) {
                        cx.notify();
                        return;
                    }
                    let exact_surface = s.capture_source().and_then(|(now, surface, _)| {
                        (now == source && surface.entity_id() == surface_id).then_some(surface)
                    });
                    let result = match exact_surface {
                        None => Err(viewer_capture::STALE.into()),
                        Some(surface)
                            if !surface
                                .read(cx)
                                .capture_frame(window)
                                .is_some_and(|f| f.stamp == stamp) =>
                        {
                            Err(VIEW_CHANGED.into())
                        }
                        Some(_) => prepared.and_then(|p| p.publish()),
                    };
                    s.viewport_capture.note = Some(match result {
                        Ok((width, height)) => {
                            format!("Saved to this character: {width} × {height} pixels.")
                        }
                        Err(error) => error,
                    });
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn open_viewport_capture(&mut self, cx: &mut Context<Self>) {
        if self.viewport_capture.running {
            return;
        }
        let Some(owner) = self.capture_owner() else {
            return;
        };
        let ticket = self
            .viewport_capture
            .begin("Checking the latest saved viewport PNG…");
        let scope = owner.clone();
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { viewer_capture::latest(owner) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.viewport_capture.finish(&ticket) || s.capture_owner().as_ref() != Some(&scope)
                {
                    cx.notify();
                    return;
                }
                s.viewport_capture.note = Some(match result.and_then(|r| r.path_for_dispatch()) {
                    Ok(path) => {
                        cx.open_with_system(&path);
                        "Opened this character’s saved viewport PNG.".into()
                    }
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn viewport_capture_controls(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.capture_owner()?;
        let has_source = self.capture_source().is_some();
        let material = self.look == crate::raster::Look::Material;
        let advise_material = has_source && !material && !self.viewport_capture.running;
        let material_hint = "Switch to Material to save this viewport.";
        let status = match (self.viewport_capture.note.as_deref(), advise_material) {
            (None | Some(WAIT | VIEW_CHANGED), true) => material_hint.into(),
            (Some(note), true) => format!("{note} {material_hint}"),
            (Some(note), false) => note.into(),
            (None, false) => "Saves only the settled Material viewport.".into(),
        };
        let mut controls = div().min_w_0().flex().flex_col().gap_1();
        if !self.viewport_capture.running {
            let mut buttons = div().flex().flex_wrap().gap_1();
            if has_source {
                let save = div()
                    .id(if material {
                        "review-capture-save"
                    } else {
                        "review-capture-save-unavailable"
                    })
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .border_1()
                    .border_color(rgb(if material { LINE } else { 0x303030 }))
                    .text_size(px(12.))
                    .bg(rgb(PANEL))
                    .text_color(rgb(if material { WHITE } else { 0x808080 }))
                    .child("Save viewport PNG");
                // As with other Review buttons, but the window is also part
                // of this gesture: pin its backing viewport across the worker.
                buttons = if material {
                    buttons.child(
                        save.cursor_pointer()
                            .hover(|d| d.bg(rgb(0x272727)))
                            .on_click(
                                cx.listener(|s, _, window, cx| s.save_viewport_capture(window, cx)),
                            ),
                    )
                } else {
                    buttons.child(save)
                };
            }
            controls = controls.child(buttons.child(button(
                "review-capture-open",
                "Open latest saved PNG",
                false,
                cx,
                |s, cx| s.open_viewport_capture(cx),
            )));
        }
        controls = controls.child(
            div()
                .id("review-capture-status")
                .min_w_0()
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .child(status),
        );
        Some(controls)
    }
}
