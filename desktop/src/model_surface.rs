use crate::{
    glb,
    glb_animation::Clip,
    production::{FitTransform, HeadFitPreview},
    raster,
};
use gpui::{
    Bounds, Context, Pixels, Point, Render, RenderImage, Window, canvas, div, prelude::*, px, rgb,
};
use std::{cell::RefCell, rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
struct Request {
    view: raster::View,
    size: (u32, u32),
    interactive: bool,
    marks_version: u64,
    time_ms: u32,
}

pub struct ModelSurface {
    model: Arc<glb::Scene>,
    requested_view: raster::View,
    interactive: bool,
    running: bool,
    completed: Option<(Request, Arc<RenderImage>)>,
    review_frame: Option<bool>,
    painted: Rc<RefCell<Option<Arc<RenderImage>>>>,
    bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    pins: Vec<(raster::Anchor, bool)>,
    clip: Option<Arc<Clip>>,
    fit: Option<(Arc<HeadFitPreview>, FitTransform)>,
    time_ms: u32,
    playing: bool,
    render_error: Option<String>,
    marks_version: u64,
}

impl ModelSurface {
    pub fn new(model: Arc<glb::Scene>, view: raster::View) -> Self {
        Self {
            model,
            requested_view: view,
            interactive: false,
            running: false,
            completed: None,
            review_frame: None,
            painted: Default::default(),
            bounds: Default::default(),
            pins: vec![],
            clip: None,
            fit: None,
            time_ms: 0,
            playing: false,
            render_error: None,
            marks_version: 0,
        }
    }

    pub(crate) fn new_review(model: Arc<glb::Scene>, view: raster::View) -> Self {
        let mut surface = Self::new(model, view);
        surface.review_frame = Some(false);
        surface
    }

    pub(crate) fn review_frame_ready(&self) -> bool {
        self.review_frame == Some(true)
    }

    pub fn new_motion(clip: Arc<Clip>, mut view: raster::View) -> Self {
        view.frame = Some(clip.bounds);
        let mut surface = Self::new(clip.base.clone(), view);
        surface.clip = Some(clip);
        surface
    }

    pub(crate) fn new_head_fit(
        model: Arc<glb::Scene>,
        view: raster::View,
        draft: HeadFitPreview,
    ) -> Self {
        let mut surface = Self::new(model, view);
        surface.fit = Some((Arc::new(draft), FitTransform::default()));
        surface
    }
    pub(crate) fn set_head_fit(&mut self, transform: FitTransform, cx: &mut Context<Self>) {
        if let Some((_, current)) = &mut self.fit
            && *current != transform
        {
            *current = transform;
            self.marks_version = self.marks_version.wrapping_add(1);
            self.render_error = None;
            cx.notify();
        }
    }
    pub(crate) fn head_fit_ready(&self, transform: FitTransform) -> bool {
        self.fit.as_ref().is_some_and(|(_, v)| *v == transform)
            && !self.running
            && self.render_error.is_none()
            && self.completed.as_ref().is_some_and(|(req, _)| {
                req.marks_version == self.marks_version && req.view == self.requested_view
            })
    }
    pub fn presented_time_ms(&self) -> u32 {
        self.completed.as_ref().map(|(r, _)| r.time_ms).unwrap_or(0)
    }

    pub fn set_motion(&mut self, time_ms: u32, playing: bool, cx: &mut Context<Self>) {
        if self.time_ms != time_ms || self.playing != playing {
            self.time_ms = time_ms;
            self.playing = playing;
            self.render_error = None;
            cx.notify();
        }
    }

    pub fn motion_error(&self) -> bool {
        self.render_error.is_some()
    }

    pub fn snapshot(&self) -> Arc<glb::Scene> {
        self.model.clone()
    }

    pub fn camera_view(&self) -> raster::View {
        self.requested_view
    }

    pub fn set_view(&mut self, view: raster::View, interactive: bool, cx: &mut Context<Self>) {
        if self.requested_view != view || self.interactive != interactive {
            self.requested_view = view;
            self.interactive = interactive;
            cx.notify();
        }
    }

    pub fn set_pins(&mut self, pins: Vec<(raster::Anchor, bool)>, cx: &mut Context<Self>) {
        if self.pins != pins {
            self.pins = pins;
            self.marks_version = self.marks_version.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn accepts_pin(&self, anchor: raster::Anchor) -> bool {
        anchor.resolve(&self.model).is_some()
    }

    pub fn pick_at(&self, position: Point<Pixels>) -> Result<Option<raster::Anchor>, &'static str> {
        let bounds = self.bounds.borrow();
        let bounds = bounds
            .as_ref()
            .ok_or("Wait until the viewport is rendered.")?;
        let (req, _) = self
            .completed
            .as_ref()
            .ok_or("Wait until the viewport is rendered.")?;
        if self.running
            || req.view != self.requested_view
            || req.marks_version != self.marks_version
        {
            return Err("Wait until the current viewport is rendered.");
        }
        let point = position - bounds.origin;
        let x = f32::from(point.x) / f32::from(bounds.size.width) * req.size.0 as f32;
        let y = f32::from(point.y) / f32::from(bounds.size.height) * req.size.1 as f32;
        Ok(raster::pick(
            &self.model,
            req.view,
            req.size.0,
            req.size.1,
            glam::Vec2::new(x, y),
        ))
    }

    fn request(&mut self, req: Request, cx: &mut Context<Self>) {
        if self.running
            || self.completed.as_ref().is_some_and(|(r, _)| *r == req)
            || req.view != self.requested_view
            || req.interactive != (self.interactive || self.playing)
            || req.time_ms != self.time_ms
            || req.marks_version != self.marks_version
        {
            return;
        }
        self.running = true;
        let model = self.model.clone();
        let pins = self.pins.clone();
        let clip = self.clip.clone();
        let fit = self.fit.clone();
        let task = cx.background_executor().spawn(async move {
            let posed = if let Some((draft, fit)) = fit {
                if fit == FitTransform::default() {
                    None
                } else {
                    Some(draft.pose(&model, fit)?)
                }
            } else {
                clip.as_ref().map(|c| c.pose(req.time_ms)).transpose()?
            };
            let model = posed.as_ref().unwrap_or(&model);
            let (w, h) = req.size;
            let mut frame = if req.interactive
                || w.max(h) > 1200
                || req.view.look == raster::Look::Wire
            {
                raster::render(model, req.view, w, h)
            } else {
                let supersample = raster::render(model, req.view, w * 3 / 2, h * 3 / 2);
                image::imageops::resize(&supersample, w, h, image::imageops::FilterType::Triangle)
            };
            raster::draw_pins(&mut frame, model, req.view, &pins);
            Ok::<_, String>(Arc::new(RenderImage::new([image::Frame::new(frame)])))
        });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |s, cx| {
                s.running = false;
                match image {
                    Ok(image)
                        if (s.fit.is_none() || s.marks_version == req.marks_version)
                            && (s.clip.is_none() || s.playing || s.time_ms == req.time_ms) =>
                    {
                        s.completed = Some((req, image));
                    }
                    Ok(_) => (),
                    Err(e) => s.render_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_gpu_cache(&self, window: &mut Window) {
        if let Some(old) = self.painted.borrow_mut().take() {
            let _ = window.drop_image(old);
        }
    }
}

impl Render for ModelSurface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        let review_entity = (self.review_frame == Some(false)).then(|| entity.clone());
        let view = self.requested_view;
        let interactive = self.interactive || self.playing;
        let image = self.completed.as_ref().map(|(_, image)| image.clone());
        let complete = self.completed.as_ref().map(|(r, _)| *r);
        let busy = self.running;
        let painted = self.painted.clone();
        let painted_bounds = self.bounds.clone();
        let marks_version = self.marks_version;
        let time_ms = self.time_ms;
        let failed = self.render_error.is_some();
        div()
            .relative()
            .size_full()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let p = window.scale_factor();
                        let w = f32::from(bounds.size.width) * p;
                        let h = f32::from(bounds.size.height) * p;
                        let scale = if interactive {
                            (520. / w.max(h)).min(0.65)
                        } else {
                            (1600. / w.max(h)).min(1.)
                        };
                        if w > 16. && h > 16. && !busy && !failed {
                            let req = Request {
                                view,
                                interactive,
                                marks_version,
                                time_ms,
                                size: ((w * scale).round() as u32, (h * scale).round() as u32),
                            };
                            if complete != Some(req) {
                                let entity = entity.clone();
                                window.defer(cx, move |_, cx| {
                                    let _ = entity.update(cx, |s, cx| s.request(req, cx));
                                });
                            }
                        }
                    },
                    move |bounds, _, window, _| {
                        let Some(image) = &image else {
                            return;
                        };
                        painted_bounds.replace(Some(bounds));
                        let mut last = painted.borrow_mut();
                        if last.as_ref().is_none_or(|old| !Arc::ptr_eq(old, image)) {
                            if let Some(old) = last.replace(image.clone()) {
                                let _ = window.drop_image(old);
                            }
                        }
                        if window
                            .paint_image(bounds, Default::default(), image.clone(), 0, false)
                            .is_ok()
                            && let Some(review_entity) = &review_entity
                            && window.content_mask().bounds.intersects(&bounds)
                        {
                            let entity = review_entity.clone();
                            window.on_next_frame(move |_, cx| {
                                let _ = entity.update(cx, |surface, cx| {
                                    if surface.review_frame == Some(false) {
                                        surface.review_frame = Some(true);
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                )
                .size_full(),
            )
            .children(self.clip.as_ref().map(|clip| {
                div()
                    .absolute()
                    .bottom_3()
                    .left_3()
                    .px_2()
                    .py_1()
                    .bg(rgb(0x171717))
                    .text_size(px(13.))
                    .text_color(rgb(0xe0e0e0))
                    .child(if let Some(e) = &self.render_error {
                        e.clone()
                    } else {
                        format!(
                            "{:.2} / {:.2} s",
                            self.presented_time_ms() as f32 / 1000.,
                            clip.length_ms as f32 / 1000.
                        )
                    })
            }))
            .children(self.completed.is_none().then(|| {
                div()
                    .absolute()
                    .top_4()
                    .left_4()
                    .text_size(px(13.))
                    .text_color(rgb(0xc8c8c8))
                    .child("Rendering model…")
            }))
    }
}
