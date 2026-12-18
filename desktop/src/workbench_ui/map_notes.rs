use super::*;
mod audit;
pub(super) mod brush;
mod crop;
mod request;
use crate::workbench_map_notes::{Book, Edit, Fit, ImagePoint};
use gpui::{Bounds, canvas, fill, point, size};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct MapNotes {
    fitted: Rc<Cell<Option<Fit>>>,
    book: Option<Book>,
    managed_book: Option<Arc<crate::workbench_asset_notes::Book>>,
    issue: Option<String>,
    armed: bool,
    pending: Option<ImagePoint>,
    focused: Option<u64>,
    writing: bool,
    crop: Option<crop::CropView>,
    brush: brush::Brush,
    character_book: Option<Arc<crate::production::character_brush_book::CharacterBrushBook>>,
    texture_copy_audit: Option<Arc<crate::production::AssetCopyTextureAudit>>,
    repair_issue: String,
    repair_request: Option<Arc<crate::workbench_markup_export::PreparedRequest>>,
    character_repair_request: Option<Arc<crate::production::prepared_character_request::PreparedCharacterRequest>>,
    character_batch_selection: Option<(Arc<crate::production::character_brush_book::CharacterBrushBook>,Vec<usize>)>,
    character_batch_excluded: std::collections::BTreeSet<usize>,
}
impl MapNotes {
    pub(super) fn take_brush_overlay(&mut self) -> Option<Arc<RenderImage>> {
        self.brush.overlay.take()
    }

    pub(super) fn load(&mut self, selection: &MapSelection, managed: Option<brush::Load>,
        character:Option<brush::CharacterLoad>) {
        if let Some(result)=character {
            match result {
                Ok((book,overlay))=>{
                    self.character_book=Some(book);
                    self.brush.overlay=overlay;
                    self.brush.radius=(selection.request.width.max(selection.request.height)/96).clamp(1,16) as u16;
                }
                Err(e)=>{self.character_book=None;self.issue=Some(e);}
            }
        }
        if let Some(result) = managed {
            match result {
                Ok((book, overlay)) => {
                    self.managed_book = Some(book);
                    self.brush.overlay = overlay;
                    self.brush.radius = (selection.request.width.max(selection.request.height) / 96)
                        .clamp(1, 16) as u16;
                }
                Err(e) => self.issue = Some(e),
            }
        } else if let Some(root) = &selection.project {
            match Book::load(root) {
                Ok(book) => self.book = Some(book),
                Err(e) => self.issue = Some(e),
            }
        }
    }

    fn available(&self) -> bool {
        self.book.is_some() || self.managed_book.is_some()
    }

    fn rows<'a>(&'a self, selection: &'a MapSelection) -> Vec<(u64, ImagePoint, &'a str)> {
        if let Some((origin, map)) = &selection.managed {
            self.managed_book
                .iter()
                .flat_map(|b| b.matching(origin, map))
                .map(|n| (n.id, n.point(), n.text.as_str()))
                .collect()
        } else {
            self.book
                .iter()
                .flat_map(|b| b.matching(&selection.request))
                .map(|n| (n.id, n.point, n.text.as_str()))
                .collect()
        }
    }
}

impl Studio {
    fn active_map_notes(&mut self) -> Option<&mut MapView> {
        let ui = &self.workbench_ui;
        let view = ui.map_view.as_ref()?;
        if self.page != Page::Workbench
            || ui.details != Details::Materials
            || self.import_busy
            || self.chat.busy()
            || ui.motion.is_some()
            || ui.target()? != view.selection.target
            || !self.map_source_matches(&view.selection)
            || (view.selection.managed.is_none() && view.selection.project.is_none())
            || !matches!(view.result, Some(Ok(_)))
        {
            return None;
        }
        self.workbench_ui.map_view.as_mut()
    }

    fn arm_map_note(&mut self, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let n = &mut view.notes;
        if n.available() && !n.writing {
            n.armed = !n.armed;
            n.brush.mode = None;
            n.brush.cancel();
            n.pending = None;
            n.issue = None;
            cx.notify();
        }
    }

    fn pick_map_note(
        &mut self,
        selected: &Arc<MapSelection>,
        click: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if self.entry.is_some() {
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let n = &mut view.notes;
        if !Arc::ptr_eq(selected, &view.selection) || n.writing {
            return;
        }
        if n.brush.mode.is_some() && (selected.managed.is_some() || n.character_book.is_some()) {
            n.brush.cancel();
            if let Some(p) = n
                .fitted
                .get()
                .and_then(|r| r.pick(click.position.x.into(), click.position.y.into()))
            {
                n.brush.start(crate::workbench_brush::Pixel::from_pick(
                    p,
                    (selected.request.width, selected.request.height),
                ));
            }
            cx.notify();
            return;
        }
        if !n.armed {
            if selected.managed.is_some() {
                self.pick_managed_pixel(selected, click, cx);
            }
            return;
        }
        if !n.available() {
            return;
        }
        let Some(p) = n
            .fitted
            .get()
            .and_then(|r| r.pick(click.position.x.into(), click.position.y.into()))
        else {
            // Letterbox pixels are not image pixels.
            return;
        };
        n.pending = Some(p);
        n.armed = false;
        n.focused = None;
        self.show_path(PathAction::WorkbenchMapNote, cx);
        cx.notify();
    }

    pub(crate) fn cancel_pending_map_note(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &mut self.workbench_ui.map_view {
            view.notes.pending = None;
        }
        cx.notify();
    }

    pub(crate) fn save_workbench_map_note(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let Some(point) = view.notes.pending.take() else {
            return;
        };
        let text = text.trim();
        if !crate::workbench_marks::text_shape(text) {
            view.notes.pending = Some(point);
            view.notes.issue =
                Some("Enter a short, single-line note (up to 240 characters).".into());
            self.show_path(PathAction::WorkbenchMapNote, cx);
            if let Some(entry) = &mut self.entry {
                entry.value = text.to_owned();
            }
            return;
        }
        self.write_map_note(Edit::Add(point, text.into()), cx);
    }

    fn focus_map_note(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(v) = self.active_map_notes()
            && v.notes.focused != Some(id)
            && v.notes
                .rows(&v.selection)
                .iter()
                .any(|(note, _, _)| *note == id)
        {
            v.notes.focused = Some(id);
            self.close_map_crop();
            cx.notify();
        }
    }

    fn write_map_note(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        if !view.notes.available() || view.notes.writing {
            return;
        }
        view.notes.writing = true;
        view.notes.issue = None;
        view.notes.armed = false;
        let selection = view.selection.clone();
        let job = selection.clone();
        if let Some(book) = view.notes.managed_book.clone() {
            let adding = matches!(edit, Edit::Add(..));
            let task = cx.background_executor().spawn(async move {
                let (origin, map) = job.managed.as_ref().ok_or("Missing asset map scope.")?;
                book.write(origin, map, edit)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |s, cx| {
                    let Some(v) = &mut s.workbench_ui.map_view else {
                        return;
                    };
                    if !Arc::ptr_eq(&v.selection, &selection) {
                        return;
                    }
                    v.notes.writing = false;
                    let Some((origin, map)) = &selection.managed else {
                        return;
                    };
                    match result {
                        Ok(book) => {
                            v.notes.focused = adding
                                .then(|| book.matching(origin, map).last().map(|n| n.id))
                                .flatten();
                            v.notes.managed_book = Some(Arc::new(book));
                            v.notes.repair_request = None;
                        }
                        Err(e) => v.notes.issue = Some(e),
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let task = cx
            .background_executor()
            .spawn(async move { workbench::verify_map_source(&job.source, &job.request) });
        cx.spawn(async move |this, cx| {
            let freshness = task.await;
            let _ = this.update(cx, |s, cx| {
                let Some(v) = s.active_map_notes() else {
                    if let Some(v) = &mut s.workbench_ui.map_view
                        && Arc::ptr_eq(&v.selection, &selection)
                    {
                        v.notes.writing = false;
                    }
                    cx.notify();
                    return;
                };
                if !Arc::ptr_eq(&v.selection, &selection) {
                    return;
                }
                let n = &mut v.notes;
                n.writing = false;
                let Some((book, root)) = n.book.as_ref().zip(selection.project.as_deref()) else {
                    cx.notify();
                    return;
                };
                let adding = matches!(edit, Edit::Add(..));
                let result = freshness.and_then(|stamp| {
                    book.write(root, &selection.request, edit, || {
                        stamp.check(&selection.source)
                    })
                });
                match result {
                    Ok(book) => {
                        n.focused = adding
                            .then(|| book.matching(&selection.request).last().map(|n| n.id))
                            .flatten();
                        n.book = Some(book);
                    }
                    Err(e) => n.issue = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn workbench_map_image(
        &self,
        view: &MapView,
        pixels: &MapPixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let image = pixels.image.clone();
        let shown = pixels.dimensions;
        let notes = &view.notes;
        let pts: Vec<_> = notes
            .rows(&view.selection)
            .into_iter()
            .map(|(id, point, _)| (point, notes.focused == Some(id)))
            .collect();
        let pending = notes.pending;
        let fitted = notes.fitted.clone();
        let target = view.selection.clone();
        let moving = target.clone();
        let ending = target.clone();
        let ending_out = target.clone();
        let texture_size = (target.request.width, target.request.height);
        let overlay = notes.brush.overlay.clone();
        let live_stroke = notes.brush.path();
        let outside_owner = cx.entity().downgrade();
        let outside_selection = target.clone();
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .bg(rgb(0x161616))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let fit = Fit::contain(
                            bounds.origin.x.into(),
                            bounds.origin.y.into(),
                            bounds.size.width.into(),
                            bounds.size.height.into(),
                            shown,
                        );
                        fitted.set(None);
                        let Some(fit) = fit else { return };
                        if live_stroke.is_some() {
                            let owner = outside_owner.clone();
                            let selected = outside_selection.clone();
                            window.on_mouse_event(
                                move |e: &gpui::MouseMoveEvent, phase, _, app| {
                                    if phase == gpui::DispatchPhase::Capture
                                        && fit
                                            .pick(e.position.x.into(), e.position.y.into())
                                            .is_none()
                                    {
                                        let _ = owner
                                            .update(app, |s, cx| s.brush_move(&selected, e, cx));
                                    }
                                },
                            );
                        }
                        let rect = Bounds::new(
                            point(px(fit.x), px(fit.y)),
                            size(px(fit.width), px(fit.height)),
                        );
                        window.with_content_mask(
                            Some(gpui::ContentMask { bounds: rect }),
                            |window| {
                                if window
                                    .paint_image(rect, Default::default(), image.clone(), 0, false)
                                    .is_err()
                                {
                                    return;
                                }
                                fitted.set(Some(fit));
                                if let Some(image) = &overlay {
                                    let _ = window.paint_image(
                                        rect,
                                        Default::default(),
                                        image.clone(),
                                        0,
                                        false,
                                    );
                                }
                                if let Some(stroke) = &live_stroke {
                                    brush::live_path(window, fit, texture_size, stroke);
                                }
                                for (p, focused) in
                                    pts.iter().copied().chain(pending.map(|p| (p, true)))
                                {
                                    let (x, y) = fit.project(p);
                                    let square = |d: f32| {
                                        Bounds::new(
                                            point(px(x - d / 2.), px(y - d / 2.)),
                                            size(px(d), px(d)),
                                        )
                                    };
                                    window.paint_quad(fill(square(15.), rgb(0x121212)));
                                    window.paint_quad(fill(
                                        square(11.),
                                        rgb(if focused { 0xf3cb67 } else { 0x37e8df }),
                                    ));
                                    window.paint_quad(fill(square(5.), rgb(0x121212)));
                                }
                            },
                        );
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e, _, cx| s.pick_map_note(&target, e, cx)),
            )
            .on_mouse_move(cx.listener(move |s, e, _, cx| s.brush_move(&moving, e, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |s, e, _, cx| s.brush_end(&ending, e, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |s, e, _, cx| s.brush_end(&ending_out, e, cx)),
            )
    }

    pub(super) fn workbench_map_controls(&self, v: &MapView, cx: &mut Context<Self>) -> Div {
        let n = &v.notes;
        let mut controls = div().flex().flex_none().flex_col().gap_1();
        if v.selection.managed.is_none() && v.selection.project.is_none() {
            return controls.child(small("Open a project to save texture notes."));
        }
        let mut row = div().flex().flex_wrap().gap_1().items_center();
        if n.available() {
            if n.writing {
                row = row.child(small(
                    "Rechecking source before saving texture annotations…",
                ));
            } else if self.entry.is_none() {
                row = row.child(button(
                    "texture-note-arm",
                    if n.armed {
                        "Cancel marking"
                    } else {
                        "Mark texture"
                    },
                    n.armed,
                    cx,
                    |s, cx| s.arm_map_note(cx),
                ));
                if let Some(id) = n.focused {
                    if !n.armed {
                        row = row.child(button(
                            "inspect-map-note-pixels",
                            "Inspect pixels",
                            false,
                            cx,
                            |s, cx| s.open_map_crop(cx),
                        ));
                    }
                    row = row.child(button(
                        "texture-note-delete",
                        "Remove selected note",
                        false,
                        cx,
                        move |s, cx| s.write_map_note(Edit::Remove(id), cx),
                    ));
                }
            }
        }
        controls = controls.child(row);
        if let Some(brush) = self.brush_controls(v, cx) {
            controls = controls.child(brush);
        }
        if let Some(exports) = self.markup_export_controls(v, cx) {
            controls = controls.child(exports);
        }
        if let Some(request) = self.texture_request_controls(v, cx) {
            controls = controls.child(request);
        }
        if let Some(audit) = self.texture_audit_controls(v, cx) {
            controls = controls.child(audit);
        }
        if n.armed {
            controls = controls.child(small(
                "Click a point on the image. Blank margins are ignored.",
            ));
        } else if n.brush.mode.is_some() {
            controls = controls.child(small(if v.selection.character.is_some() {
                "Drag on the image. Character brush drafts are saved on release."
            } else {
                "Drag on the image. Each stroke is saved on release."
            }));
        } else if v.selection.managed.is_some() {
            controls = controls.child(small("Click the image to inspect original pixels."));
        }
        if let Some(issue) = &n.issue {
            controls = controls.child(small(issue.clone()));
        }
        if n.available() {
            let items = n.rows(&v.selection);
            controls = controls.child(small(format!("Texture notes: {}", items.len())));
            if !items.is_empty() {
                let mut list = div()
                    .id("map-notes-list")
                    .max_h(px(68.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1();
                for (id, _, text) in items {
                    list = list.child(div().flex_shrink_0().overflow_hidden().child(button(
                        ("map-note", id),
                        text.to_owned(),
                        n.focused == Some(id),
                        cx,
                        move |s, cx| s.focus_map_note(id, cx),
                    )));
                }
                controls = controls.child(list);
            }
        }
        controls
    }
}
