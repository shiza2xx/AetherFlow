use super::*;
use crate::{
    workbench_asset_notes,
    workbench_brush::{self, Mode, Pixel, Stroke},
};
use gpui::{MouseMoveEvent, MouseUpEvent, PathBuilder, Window};

pub(in crate::workbench_ui) type Load =
    Result<(Arc<workbench_asset_notes::Book>, Option<Arc<RenderImage>>), String>;

pub(in crate::workbench_ui) fn load_managed(
    selection: &MapSelection,
    shown: (u32, u32),
) -> Option<Load> {
    let (origin, map) = selection.managed.as_ref()?;
    Some((|| {
        let book = workbench_asset_notes::Book::load(origin)?;
        let overlay = workbench_brush::overlay(
            (map.request.width, map.request.height),
            shown,
            book.strokes(origin, map),
        )?;
        Ok((Arc::new(book), overlay.map(image)))
    })())
}

fn image(pixels: image::RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

pub(super) struct Brush {
    pub mode: Option<Mode>,
    pub radius: u16,
    path: Option<Stroke>,
    outside: bool,
    pub overlay: Option<Arc<RenderImage>>,
}
impl Default for Brush {
    fn default() -> Self {
        Self {
            mode: None,
            radius: 4,
            path: None,
            outside: false,
            overlay: None,
        }
    }
}

impl Brush {
    pub fn path(&self) -> Option<Stroke> {
        self.path.clone()
    }
    pub fn cancel(&mut self) {
        self.path = None;
        self.outside = false;
    }
    pub fn start(&mut self, p: Pixel) {
        if let Some(mode) = self.mode {
            self.path = Some(Stroke {
                mode,
                radius: self.radius,
                points: vec![p],
            });
            self.outside = false;
        }
    }

    fn extend(&mut self, p: Option<Pixel>) -> bool {
        let Some(stroke) = &mut self.path else {
            return false;
        };
        if self.outside {
            return false;
        }
        let Some(p) = p else {
            // Don't bridge two portions after the cursor leaves the image.
            self.outside = true;
            return false;
        };
        if stroke.points.len() < workbench_brush::MAX_POINTS && stroke.points.last() != Some(&p) {
            stroke.points.push(p);
            return true;
        }
        false
    }
}

fn pick(n: &MapNotes, pos: gpui::Point<gpui::Pixels>, size: (u32, u32)) -> Option<Pixel> {
    let at = n.fitted.get()?.pick(pos.x.into(), pos.y.into())?;
    Some(Pixel::from_pick(at, size))
}

pub(super) fn live_path(window: &mut Window, fit: Fit, size: (u32, u32), stroke: &Stroke) {
    let color = match stroke.mode {
        Mode::Paint => 0xff532d88,
        Mode::Erase => 0xffdb8870,
    };
    let diameter = 2. * f32::from(stroke.radius) * fit.width / size.0 as f32;
    let mut path = PathBuilder::stroke(px(diameter.max(1.)));
    for (i, p) in stroke.points.iter().enumerate() {
        let (x, y) = fit.project(p.center(size));
        if i == 0 {
            path.move_to(point(px(x), px(y)));
        } else {
            path.line_to(point(px(x), px(y)));
        }
    }
    if let [p] = stroke.points.as_slice() {
        let (x, y) = fit.project(p.center(size));
        path.line_to(point(px(x + 0.1), px(y)));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, gpui::rgba(color));
    }
}

impl Studio {
    fn brush_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(v) = self.active_map_notes() else {
            return;
        };
        let n = &mut v.notes;
        if n.writing || n.managed_book.is_none() {
            return;
        }
        n.brush.mode = (n.brush.mode != Some(mode)).then_some(mode);
        n.brush.cancel();
        n.armed = false;
        n.issue = None;
        cx.notify();
    }

    fn brush_radius(&mut self, larger: bool, cx: &mut Context<Self>) {
        if let Some(v) = self.active_map_notes()
            && !v.notes.writing
            && v.notes.brush.path.is_none()
        {
            let r = v.notes.brush.radius;
            v.notes.brush.radius = if larger {
                (r * 2).min(256)
            } else {
                (r / 2).max(1)
            };
            cx.notify();
        }
    }

    pub(super) fn brush_controls(&self, v: &MapView, cx: &mut Context<Self>) -> Option<Div> {
        let n = &v.notes;
        let book = n.managed_book.as_ref()?;
        let (origin, map) = v.selection.managed.as_ref()?;
        let count = book.strokes(origin, map).len();
        let mut row = div().flex().flex_wrap().gap_1().items_center();
        if !n.writing && self.entry.is_none() {
            for (id, label, mode) in [
                ("asset-brush-paint", "Paint area", Mode::Paint),
                ("asset-brush-erase", "Erase area", Mode::Erase),
            ] {
                row = row.child(button(
                    id,
                    label,
                    n.brush.mode == Some(mode),
                    cx,
                    move |s, cx| s.brush_mode(mode, cx),
                ));
            }
            if n.brush.mode.is_some() {
                row = row
                    .child(button(
                        "asset-brush-smaller",
                        "Smaller",
                        false,
                        cx,
                        |s, cx| s.brush_radius(false, cx),
                    ))
                    .child(small(format!("Radius: {} px", n.brush.radius)))
                    .child(button(
                        "asset-brush-larger",
                        "Larger",
                        false,
                        cx,
                        |s, cx| s.brush_radius(true, cx),
                    ));
            }
        }
        Some(row.child(small(format!("Area strokes: {count}"))))
    }

    pub(super) fn markup_export_controls(
        &self,
        v: &MapView,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let n = &v.notes;
        let (origin, map) = v.selection.managed.as_ref()?;
        let book = n.managed_book.as_ref()?;
        if n.writing || self.import_busy || self.chat.busy() || self.entry.is_some() {
            return None;
        }
        let count = book.marked_map_count(origin);
        let selected = !book.strokes(origin, map).is_empty() && n.brush.overlay.is_some();
        let mut row = div().flex().flex_wrap().gap_1().items_center();
        if selected {
            row = row.child(button(
                "asset-export-map-markup",
                "Export marked map",
                false,
                cx,
                |s, cx| s.open_markup_destination(false, cx),
            ));
        }
        if count > 1 {
            row = row.child(button(
                "asset-export-revision-markup",
                "Export all marked maps",
                false,
                cx,
                |s, cx| s.open_markup_destination(true, cx),
            ));
        }
        (selected || count > 1).then_some(row)
    }

    fn open_markup_destination(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(v) = self.active_map_notes() else {
            return;
        };
        let Some((origin, map)) = v.selection.managed.as_ref() else {
            return;
        };
        let Some(book) = v.notes.managed_book.as_ref() else {
            return;
        };
        if v.notes.writing
            || v.notes.brush.path.is_some()
            || (if all {
                book.marked_map_count(origin) == 0
            } else {
                book.strokes(origin, map).is_empty()
            })
        {
            return;
        }
        self.show_path(PathAction::WorkbenchMarkupExport(all), cx);
    }

    pub(crate) fn export_workbench_markup(
        &mut self,
        destination: std::path::PathBuf,
        all: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if v.notes.writing {
            return;
        }
        let (Some((origin, map)), Some(book)) =
            (v.selection.managed.clone(), v.notes.managed_book.clone())
        else {
            return;
        };
        self.import_busy = true;
        self.status = Some("Rendering and verifying original-size texture masks…".into());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            crate::workbench_markup_export::export(&origin, &book, &map, all, &destination)
        });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = Some(match result {
                    Ok(package) => format!(
                        "Verified texture markup: {} map(s) · {}",
                        package.count,
                        package.folder.display()
                    ),
                    Err(e) => format!("Texture markup not exported: {e}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn brush_move(
        &mut self,
        selected: &Arc<MapSelection>,
        e: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if !Arc::ptr_eq(selected, &v.selection) || v.notes.brush.path.is_none() {
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            v.notes.brush.cancel();
            cx.notify();
            return;
        }
        let size = (selected.request.width, selected.request.height);
        let at = pick(&v.notes, e.position, size);
        if v.notes.brush.extend(at) {
            cx.notify();
        }
    }

    pub(super) fn brush_end(
        &mut self,
        selected: &Arc<MapSelection>,
        e: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if !Arc::ptr_eq(selected, &v.selection) || v.notes.brush.path.is_none() || v.notes.writing {
            return;
        }
        let size = (selected.request.width, selected.request.height);
        let at = pick(&v.notes, e.position, size);
        v.notes.brush.extend(at);
        let Some(stroke) = v.notes.brush.path.take() else {
            return;
        };
        let (Some(book), Some(Ok(pixels))) = (v.notes.managed_book.clone(), v.result.as_ref())
        else {
            return;
        };
        let shown = pixels.dimensions;
        v.notes.writing = true;
        v.notes.issue = None;
        let selection = selected.clone();
        let job = selection.clone();
        let task = cx.background_executor().spawn(async move {
            let (origin, map) = job.managed.as_ref().ok_or("Missing asset map scope.")?;
            book.write_stroke(origin, map, stroke, shown)
                .map(|(book, overlay)| (Arc::new(book), overlay.map(image)))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                let fresh = s.map_delivery_check(&selection);
                let ui = &mut s.workbench_ui;
                let Some(v) = &mut ui.map_view else { return };
                if !Arc::ptr_eq(&v.selection, &selection) {
                    return;
                }
                v.notes.writing = false;
                match result.and_then(|r| fresh.map(|_| r)) {
                    Ok((book, overlay)) => {
                        v.notes.managed_book = Some(book);
                        if let Some(old) = std::mem::replace(&mut v.notes.brush.overlay, overlay) {
                            ui.retired_map_images.push(old);
                        }
                    }
                    Err(e) => v.notes.issue = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
