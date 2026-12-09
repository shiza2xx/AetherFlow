use super::*;
use crate::asset_studio_jobs::Rect;
use gpui::{Bounds, MouseButton, Pixels, Point, Stateful, Window, canvas, fill, point, rgb, size};
use std::{cell::Cell, rc::Rc};

pub(super) struct Prepared {
    size: (u32, u32),
    preview: Arc<RenderImage>,
}

impl Prepared {
    pub(super) fn load(root: &std::path::Path, job: &Draft) -> Result<Option<Self>, String> {
        let Some(source) = &job.source else {
            return Ok(None);
        };
        let (size, png) = source.inspect_crop_input(root, &job.id)?;
        if job.crop.as_ref().is_some_and(|c| !c.rect.fits(size)) {
            return Err("Saved crop is outside its original image.".into());
        }
        let mut pixels = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|_| "Cannot display the saved reference thumbnail.")?
            .to_rgba8();
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Ok(Some(Self {
            size,
            preview: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        }))
    }
}

pub(super) struct View {
    prepared: Prepared,
    fit: Rc<Cell<Option<Fit>>>,
    focus: gpui::FocusHandle,
}

impl View {
    pub(super) fn new(prepared: Prepared, cx: &mut Context<Studio>) -> Self {
        Self {
            prepared,
            fit: Rc::new(Cell::new(None)),
            focus: cx.focus_handle(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Fit {
    x: f32,
    y: f32,
    scale: f32,
    w: u32,
    h: u32,
}

impl Fit {
    fn new(bounds: Bounds<Pixels>, (w, h): (u32, u32)) -> Option<Self> {
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let scale = (width / w as f32).min(height / h as f32);
        if w == 0 || h == 0 || !scale.is_finite() || scale <= 0. {
            return None;
        }
        Some(Self {
            x: f32::from(bounds.origin.x) + (width - w as f32 * scale) / 2.,
            y: f32::from(bounds.origin.y) + (height - h as f32 * scale) / 2.,
            scale,
            w,
            h,
        })
    }

    fn source(self, p: Point<Pixels>, inside: bool) -> Option<(u32, u32)> {
        let x = (f32::from(p.x) - self.x) / self.scale;
        let y = (f32::from(p.y) - self.y) / self.scale;
        if !x.is_finite()
            || !y.is_finite()
            || (inside && (x < 0. || y < 0. || x > self.w as f32 || y > self.h as f32))
        {
            return None;
        }
        Some((
            x.round().clamp(0., self.w as f32) as u32,
            y.round().clamp(0., self.h as f32) as u32,
        ))
    }

    fn project(self, rect: Rect) -> Bounds<Pixels> {
        Bounds::new(
            point(
                px(self.x + rect.x as f32 * self.scale),
                px(self.y + rect.y as f32 * self.scale),
            ),
            size(
                px(rect.width as f32 * self.scale),
                px(rect.height as f32 * self.scale),
            ),
        )
    }

    fn bounds(self) -> Bounds<Pixels> {
        self.project(Rect {
            x: 0,
            y: 0,
            width: self.w,
            height: self.h,
        })
    }

    fn draw_crop(self, rect: Rect, window: &mut Window) {
        let rect = self.project(rect);
        let (x, y) = (rect.origin.x, rect.origin.y);
        let (w, h) = (rect.size.width, rect.size.height);
        let line = px(2.).min(w / 2.).min(h / 2.);
        let white = rgb(0xfafafa);
        for b in [
            Bounds::new(point(x, y), size(w, line)),
            Bounds::new(point(x, y + h - line), size(w, line)),
            Bounds::new(point(x, y), size(line, h)),
            Bounds::new(point(x + w - line, y), size(line, h)),
        ] {
            window.paint_quad(fill(b, white));
        }
    }
}

fn between(a: (u32, u32), b: (u32, u32)) -> Option<Rect> {
    let (width, height) = (a.0.abs_diff(b.0), a.1.abs_diff(b.1));
    (width >= 2 && height >= 2).then_some(Rect {
        x: a.0.min(b.0),
        y: a.1.min(b.1),
        width,
        height,
    })
}

pub(super) struct Drag {
    view: Rc<Cell<Option<Fit>>>,
    fit: Fit,
    expected: Draft,
    start: (u32, u32),
    live: Option<Rect>,
}

impl Studio {
    fn crop_is_editable(&self) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && self.asset_studio_ui.picker.is_none()
            && !self.import_busy
            && !self.chat.busy()
            && self.entry.is_none()
    }

    pub(super) fn crop_canvas(
        &self,
        view: &View,
        draft: &Draft,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let measured = view.fit.clone();
        let image = view.prepared.preview.clone();
        let dimensions = view.prepared.size;
        let saved = draft.crop.as_ref().map(|c| c.rect);
        let live = self
            .asset_studio_ui
            .crop_drag
            .as_ref()
            .filter(|d| Rc::ptr_eq(&d.view, &view.fit) && &d.expected == draft)
            .map(|d| (d.fit, d.live));
        let focus = view.focus.clone();
        let down = view.fit.clone();
        let moving = view.fit.clone();
        let up = view.fit.clone();
        let expected = draft.clone();
        div()
            .id("asset-studio-crop-canvas")
            .relative()
            .w(px(600.))
            .max_w_full()
            .h(px(400.))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(0x171717))
            .track_focus(&view.focus)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let fit = Fit::new(bounds, dimensions);
                        measured.set(fit);
                        if let Some(fit) = fit {
                            let _ = window.paint_image(
                                fit.bounds(),
                                Default::default(),
                                image.clone(),
                                0,
                                false,
                            );
                            let rect = live
                                .filter(|(start, _)| *start == fit)
                                .and_then(|(_, rect)| rect)
                                .or(saved);
                            if let Some(rect) = rect {
                                fit.draw_crop(rect, window);
                            }
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &gpui::MouseDownEvent, w, cx| {
                    if !s.crop_is_editable()
                        || s.asset_studio_ui.selected.as_ref() != Some(&expected)
                    {
                        return;
                    }
                    s.asset_studio_ui.crop_drag = down.get().and_then(|fit| {
                        fit.source(e.position, true).map(|start| Drag {
                            view: down.clone(),
                            fit,
                            expected: expected.clone(),
                            start,
                            live: None,
                        })
                    });
                    if s.asset_studio_ui.crop_drag.is_some() {
                        w.focus(&focus);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |s, e: &gpui::MouseMoveEvent, _, cx| {
                if let Some(drag) = &mut s.asset_studio_ui.crop_drag
                    && Rc::ptr_eq(&drag.view, &moving)
                {
                    drag.live = moving
                        .get()
                        .filter(|fit| *fit == drag.fit)
                        .and_then(|fit| fit.source(e.position, false))
                        .and_then(|p| between(drag.start, p));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |s, e: &gpui::MouseUpEvent, _, cx| {
                    if let Some(drag) = s.asset_studio_ui.crop_drag.take()
                        && s.crop_is_editable()
                        && Rc::ptr_eq(&drag.view, &up)
                        && up.get() == Some(drag.fit)
                        && let Some(rect) = drag
                            .fit
                            .source(e.position, false)
                            .and_then(|p| between(drag.start, p))
                    {
                        s.write_studio_crop(drag.expected, Some(rect), cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    if s.asset_studio_ui.crop_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && s.asset_studio_ui.crop_drag.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
    }

    pub(super) fn write_studio_crop(
        &mut self,
        expected: Draft,
        rect: Option<Rect>,
        cx: &mut Context<Self>,
    ) {
        if !self.crop_is_editable() || self.asset_studio_ui.selected.as_ref() != Some(&expected) {
            return;
        }
        let Some(project) = &self.project else {
            return;
        };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let origin = (root.clone(), pid.clone());
        self.asset_studio_ui.crop_drag = None;
        self.asset_studio_ui.error = None;
        self.import_busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { asset_studio_jobs::save_crop(&root, &pid, &expected, rect) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.page == Page::Assets
                    && s.asset_studio_ui.open
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == origin.0 && p.info.id == origin.1)
                {
                    match result {
                        Ok(job) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == job.id)
                            {
                                *row = job.clone();
                            }
                            s.asset_studio_ui.selected = Some(job);
                        }
                        Err(error) => s.asset_studio_ui.error = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fit_uses_original_pixels_not_thumbnail_or_padding() {
        let fit = Fit::new(
            Bounds::new(point(px(0.), px(0.)), size(px(600.), px(400.))),
            (1200, 600),
        )
        .unwrap();
        let a = fit.source(point(px(100.), px(100.)), true).unwrap();
        let b = fit.source(point(px(300.), px(200.)), false).unwrap();
        let target = Rect {
            x: 200,
            y: 100,
            width: 400,
            height: 200,
        };
        assert_eq!(between(a, b), Some(target));
        assert_eq!(between(b, a), Some(target));
        assert_eq!(between(a, a), None);
        assert!(fit.source(point(px(100.), px(40.)), true).is_none());
        let smaller = Fit::new(
            Bounds::new(point(px(20.), px(50.)), size(px(300.), px(240.))),
            (1200, 600),
        )
        .unwrap();
        let b = smaller.project(target);
        assert_eq!(b.origin, point(px(70.), px(120.)));
        assert_eq!(b.size, size(px(100.), px(50.)));
    }
}
