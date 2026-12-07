use super::*;
mod crop;
use crate::workbench_map_notes::{Book, Edit, Fit, ImagePoint};
use gpui::{Bounds, canvas, fill, point, size};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct MapNotes {
    fitted: Rc<Cell<Option<Fit>>>,
    book: Option<Book>,
    issue: Option<String>,
    armed: bool,
    pending: Option<ImagePoint>,
    focused: Option<u64>,
    writing: bool,
    crop: Option<crop::CropView>,
}
impl MapNotes {
    pub fn load(&mut self, root: Option<&std::path::Path>) {
        if let Some(root) = root {
            match Book::load(root) {
                Ok(book) => self.book = Some(book),
                Err(e) => self.issue = Some(e),
            }
        }
    }
}

impl Studio {
    fn active_map_notes(&mut self) -> Option<&mut MapView> {
        let ui = &mut self.workbench_ui;
        let target = ui.target()?;
        let root = self.catalog_root.as_ref()?;
        let view = ui.map_view.as_mut()?;
        (self.page == Page::Workbench
            && ui.details == Details::Materials
            && !self.import_busy
            && !self.chat.busy()
            && ui.motion.is_none()
            && ui.source.as_ref() == Some(&view.selection.source)
            && target == view.selection.target
            && view.selection.project.as_ref() == Some(root)
            && matches!(view.result, Some(Ok(_))))
        .then_some(view)
    }

    fn arm_map_note(&mut self, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let n = &mut view.notes;
        if n.book.is_some() && !n.writing {
            n.armed = !n.armed;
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
        if selected.managed.is_some() {
            self.pick_managed_pixel(selected, click, cx);
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let n = &mut view.notes;
        if !Arc::ptr_eq(selected, &view.selection) || !n.armed || n.writing || n.book.is_none() {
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
                .book
                .as_ref()
                .is_some_and(|b| b.matching(&v.selection.request).any(|n| n.id == id))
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
        if view.notes.book.is_none() || view.notes.writing {
            return;
        }
        view.notes.writing = true;
        view.notes.issue = None;
        view.notes.armed = false;
        let selection = view.selection.clone();
        let job = selection.clone();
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
        let pts = notes
            .book
            .as_ref()
            .map(|b| {
                b.matching(&view.selection.request)
                    .map(|p| (p.point, notes.focused == Some(p.id)))
                    .collect()
            })
            .unwrap_or_else(Vec::new);
        let pending = notes.pending;
        let fitted = notes.fitted.clone();
        let target = view.selection.clone();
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
    }

    pub(super) fn workbench_map_controls(&self, v: &MapView, cx: &mut Context<Self>) -> Div {
        let n = &v.notes;
        let mut controls = div().flex().flex_none().flex_col().gap_1();
        if v.selection.managed.is_some() {
            return controls.child(small(
                "Click the image to inspect original pixels. No notes are recorded.",
            ));
        }
        if v.selection.project.is_none() {
            return controls.child(small("Open a project to save texture notes."));
        }
        let mut row = div().flex().flex_wrap().gap_1().items_center();
        if n.book.is_some() {
            if n.writing {
                row = row.child(small("Rechecking source before saving texture notes…"));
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
        if n.armed {
            controls = controls.child(small(
                "Click a point on the image. Blank margins are ignored.",
            ));
        }
        if let Some(issue) = &n.issue {
            controls = controls.child(small(issue.clone()));
        }
        if let Some(book) = &n.book {
            let items = book.matching(&v.selection.request).collect::<Vec<_>>();
            controls = controls.child(small(format!("Texture notes: {}", items.len())));
            if !items.is_empty() {
                let mut list = div()
                    .id("map-notes-list")
                    .max_h(px(68.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1();
                for note in items {
                    let id = note.id;
                    list = list.child(div().flex_shrink_0().overflow_hidden().child(button(
                        ("map-note", id),
                        note.text.clone(),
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
