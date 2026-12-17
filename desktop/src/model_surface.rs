use crate::{
    glb,
    glb_animation::Clip,
    production::{FitTransform, HeadFitPreview},
    raster,
};
use gpui::{
    Bounds, Context, Pixels, Point, Render, RenderImage, Window, canvas, div, prelude::*, px, rgb,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone, Default)]
struct ReviewGate {
    seen: bool,
    zoom: Rc<Cell<bool>>,
    coverage: Option<Arc<raster::Coverage>>,
    required_look: Option<raster::Look>,
}

// Normalize the visible part of the *painted* image, not the requested size.
// A clipped edge must still scroll the surrounding list into view.
pub(crate) fn review_clip(bounds: Bounds<Pixels>, mask: Bounds<Pixels>) -> Option<[f32; 4]> {
    if !bounds.intersects(&mask) {
        return None;
    }
    let clip = bounds.intersect(&mask);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 0.
        || h <= 0.
        || f32::from(clip.size.width) * 2. < w
        || f32::from(clip.size.height) * 2. < h
    {
        return None;
    }
    Some([
        f32::from(clip.left() - bounds.left()) / w,
        f32::from(clip.top() - bounds.top()) / h,
        f32::from(clip.right() - bounds.left()) / w,
        f32::from(clip.bottom() - bounds.top()) / h,
    ])
}

#[test]
fn review_clip_uses_the_actual_painted_size_and_ignores_narrow_edges() {
    use gpui::{point, size};
    for scale in [1., 1.25, 2.] {
        let rect = |x: f32, y: f32, w: f32, h: f32| {
            Bounds::new(
                point(px(x * scale), px(y * scale)),
                size(px(w * scale), px(h * scale)),
            )
        };
        let surface = rect(50., 607., 800., 396.);
        let work_area = rect(0., 0., 1040., 625.);
        assert!(review_clip(surface, work_area).is_none()); // 18px strip
        assert!(review_clip(rect(50., 539., 800., 396.), work_area).is_none());
        assert!(review_clip(surface, rect(0., 0., 449., 1200.)).is_none());
        assert!(review_clip(surface, rect(0., 0., 1040., 200.)).is_none());
        assert_eq!(
            review_clip(surface, rect(0., 0., 1040., 805.)),
            Some([0., 0., 1., 0.5])
        );
        assert_eq!(
            review_clip(surface, rect(450., 805., 400., 198.)),
            Some([0.5, 0.5, 1., 1.])
        );
        assert_eq!(
            review_clip(rect(50., 203.5, 800., 396.), work_area),
            Some([0., 0., 1., 1.])
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Request {
    view: raster::View,
    size: (u32, u32),
    interactive: bool,
    marks_version: u64,
    time_ms: u32,
    comparison: Option<ComparisonSample>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ComparisonSample {
    // Authored rest is distinct from the first animated sample at 0.
    time_ms: Option<u32>,
    generation: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct CaptureLayout {
    bounds: Bounds<Pixels>,
    viewport: gpui::Size<Pixels>,
    scale: f32,
    fully_visible: bool,
    page_settled: bool,
}

impl CaptureLayout {
    fn matches_window(self, window: &Window) -> bool {
        self.viewport == window.viewport_size() && self.scale == window.scale_factor()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct CaptureStamp {
    epoch: u64,
    request: Request,
    image: gpui::ImageId,
    layout: CaptureLayout,
}

pub(crate) struct CapturedFrame {
    pub stamp: CaptureStamp,
    pub image: Arc<RenderImage>,
}

impl CapturedFrame {
    pub(crate) fn size(&self) -> (u32, u32) {
        self.stamp.request.size
    }
    pub(crate) fn view(&self) -> raster::View {
        self.stamp.request.view
    }
}

#[derive(Default)]
struct CapturePaint {
    page_settled: Rc<Cell<bool>>,
    epoch: u64,
    last_layout: Option<CaptureLayout>,
    settled: Option<CaptureStamp>,
}

impl CapturePaint {
    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.settled = None;
    }

    fn layout(&mut self, layout: CaptureLayout) {
        if self.last_layout != Some(layout) {
            self.invalidate();
            self.last_layout = Some(layout);
        }
        self.settled = None;
    }
}

fn render_size(bounds: Bounds<Pixels>, pixel_ratio: f32, interactive: bool) -> Option<(u32, u32)> {
    let w = f32::from(bounds.size.width) * pixel_ratio;
    let h = f32::from(bounds.size.height) * pixel_ratio;
    let scale = if interactive {
        (520. / w.max(h)).min(0.65)
    } else {
        (1600. / w.max(h)).min(1.)
    };
    (w > 16. && h > 16.).then(|| ((w * scale).round() as u32, (h * scale).round() as u32))
}

#[derive(Clone, Copy, PartialEq)]
struct ComparisonPresentation {
    request: Request,
    viewport: gpui::Size<Pixels>,
    scale: f32,
}

struct Comparison {
    wire: Arc<raster::ComparisonWire>,
    proof: Arc<crate::asset_version_compare::Proof>,
    motion: Option<Arc<crate::asset_version_compare::SharedMotion>>,
    sample: ComparisonSample,
    painted_request: Rc<Cell<Option<Request>>>,
    paired_paint: Rc<Cell<Option<ComparisonPresentation>>>,
    shown: bool,
    invalid: bool,
}

pub struct ModelSurface {
    model: Arc<glb::Scene>,
    requested_view: raster::View,
    interactive: bool,
    running: bool,
    completed: Option<(Request, Arc<RenderImage>)>,
    review_frame: Option<ReviewGate>,
    painted: Rc<RefCell<Option<Arc<RenderImage>>>>,
    bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    capture_paint: Option<Rc<RefCell<CapturePaint>>>,
    pins: Vec<(raster::Anchor, bool)>,
    clip: Option<Arc<Clip>>,
    fit: Option<(Arc<HeadFitPreview>, FitTransform)>,
    comparison: Option<Comparison>,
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
            capture_paint: None,
            pins: vec![],
            clip: None,
            fit: None,
            comparison: None,
            time_ms: 0,
            playing: false,
            render_error: None,
            marks_version: 0,
        }
    }

    pub(crate) fn new_character_capture(
        model: Arc<glb::Scene>,
        view: raster::View,
        page_settled: Rc<Cell<bool>>,
    ) -> Self {
        let mut surface = Self::new(model, view);
        surface.capture_paint = Some(Rc::new(RefCell::new(CapturePaint {
            page_settled,
            ..Default::default()
        })));
        surface
    }

    pub(crate) fn capture_frame(&self, window: &Window) -> Option<CapturedFrame> {
        if self.requested_view.look != raster::Look::Material
            || self.interactive
            || self.playing
            || self.running
            || self.render_error.is_some()
            || !self.pins.is_empty()
        {
            return None;
        }
        let paint = self.capture_paint.as_ref()?.borrow();
        if !paint.page_settled.get() {
            return None;
        }
        let stamp = paint.settled?;
        let (request, image) = self.completed.as_ref()?;
        (stamp.request == *request
            && self.requested_view == request.view
            && self.marks_version == request.marks_version
            && stamp.image == image.id
            && stamp.layout.matches_window(window))
        .then(|| CapturedFrame {
            stamp,
            image: image.clone(),
        })
    }

    pub(crate) fn new_comparison(
        current: Arc<glb::Scene>,
        wire: Arc<raster::ComparisonWire>,
        mut view: raster::View,
        proof: Arc<crate::asset_version_compare::Proof>,
        motion: Option<Arc<crate::asset_version_compare::SharedMotion>>,
    ) -> Self {
        view.frame.get_or_insert((current.min, current.max));
        let mut surface = Self::new(current, view);
        surface.comparison = Some(Comparison {
            wire,
            proof,
            motion,
            sample: ComparisonSample::default(),
            painted_request: Default::default(),
            paired_paint: Default::default(),
            shown: true,
            invalid: false,
        });
        surface
    }

    pub(crate) fn show_comparison_wire(&mut self, shown: bool, cx: &mut Context<Self>) {
        if let Some(layer) = &mut self.comparison
            && layer.shown != shown
        {
            layer.shown = shown;
            if self.render_error.is_some() {
                // A different wire view can recover using the last complete
                // sample, never retry just half of a failed time sample.
                layer.sample.time_ms = layer
                    .painted_request
                    .get()
                    .and_then(|r| r.comparison?.time_ms);
                layer.sample.generation = layer.sample.generation.wrapping_add(1);
            }
            self.marks_version = self.marks_version.wrapping_add(1);
            self.render_error = None;
            cx.notify();
        }
    }

    pub(crate) fn comparison_position(&self) -> Option<u32> {
        self.comparison.as_ref()?.sample.time_ms
    }

    pub(crate) fn comparison_painted_time(&self) -> Option<u32> {
        self.comparison
            .as_ref()?
            .painted_request
            .get()?
            .comparison?
            .time_ms
    }

    // A painted pair (both versions) is different from the requested time.
    // Some((None, _)) is authored rest; None is not a qualified visible frame.
    pub(crate) fn comparison_live_paint(&self, window: &Window) -> Option<(Option<u32>,u64)> {
        let layer = self.comparison.as_ref()?;
        let frame = layer.paired_paint.get()?;
        if !layer.shown || layer.invalid || self.render_error.is_some() || self.interactive
            || self.requested_view.look != raster::Look::Material
            || frame.request.interactive != self.playing
            || frame.request.view != self.requested_view
            || frame.request.marks_version != self.marks_version
            || frame.viewport != window.viewport_size() || frame.scale != window.scale_factor()
        {
            return None;
        }
        let painted = frame.request.comparison?;
        Some((painted.time_ms,painted.generation))
    }

    pub(crate) fn comparison_generation(&self) -> Option<u64> {
        self.comparison.as_ref().map(|layer| layer.sample.generation)
    }

    pub(crate) fn comparison_clock_ready(&self) -> bool {
        self.comparison.as_ref().is_some_and(|layer| {
            self.playing
                && !self.running
                && self.render_error.is_none()
                && self.completed.as_ref().is_some_and(|(r, _)| {
                    layer.painted_request.get() == Some(*r)
                        && r.comparison == Some(layer.sample)
                        && r.marks_version == self.marks_version
                        && r.view == self.requested_view
                })
        })
    }

    pub(crate) fn set_comparison_sample(
        &mut self,
        time_ms: Option<u32>,
        play: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(layer) = &mut self.comparison
            && let Some(motion) = &layer.motion
            && time_ms.is_none_or(|ms| ms <= motion.duration_ms())
        {
            layer.sample = ComparisonSample {
                time_ms,
                generation: layer.sample.generation.wrapping_add(1),
            };
            self.playing = play && time_ms.is_some();
            self.render_error = None;
            cx.notify();
        }
    }

    pub(crate) fn comparison_invalid(&self) -> bool {
        self.comparison.as_ref().is_some_and(|layer| layer.invalid)
    }

    pub(crate) fn new_review(model: Arc<glb::Scene>, view: raster::View) -> Self {
        let mut surface = Self::new(model, view);
        surface.review_frame = Some(ReviewGate::default());
        surface
    }

    /// Only local foliage must be seen in the exact cutout Material render.
    /// Other review viewers keep their original latch and camera semantics.
    pub(crate) fn new_foliage_review(model: Arc<glb::Scene>, view: raster::View) -> Self {
        let mut surface = Self::new(model, view);
        surface.review_frame = Some(ReviewGate {
            required_look: Some(raster::Look::Material),
            ..ReviewGate::default()
        });
        surface
    }

    fn exact_review_frame(&self, required: Option<raster::Look>, request: Option<Request>) -> bool {
        required.is_none_or(|look| {
            self.requested_view.look == look
                && self.render_error.is_none()
                && request.is_some_and(|r| {
                    r.view == self.requested_view && r.marks_version == self.marks_version
                })
        })
    }

    pub(crate) fn review_frame_ready(&self) -> bool {
        self.review_frame.as_ref().is_some_and(|gate| {
            gate.seen
                && self.exact_review_frame(
                    gate.required_look,
                    self.completed.as_ref().map(|(r, _)| *r),
                )
        })
    }

    pub(crate) fn foliage_review_generation(&self) -> Option<u64> {
        self.review_frame
            .as_ref()
            .filter(|gate| gate.required_look == Some(raster::Look::Material))
            .filter(|_| self.review_frame_ready())
            .map(|_| self.marks_version)
    }

    pub(crate) fn review_zoom_enabled(&self) -> bool {
        self.review_frame
            .as_ref()
            .is_some_and(|gate| gate.zoom.get())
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
            if let Some(capture) = &self.capture_paint {
                capture.borrow_mut().invalidate();
            }
            if self.requested_view.look != view.look
                && let Some(gate) = self
                    .review_frame
                    .as_mut()
                    .filter(|gate| gate.required_look.is_some())
            {
                gate.seen = false;
                gate.coverage = None;
                // A quickly switched-back Material look must not use a
                // cached frame from the preceding review mode.
                self.marks_version = self.marks_version.wrapping_add(1);
                self.render_error = None;
            }
            if self.comparison.is_some() && self.requested_view != view {
                self.render_error = None;
            }
            self.requested_view = view;
            self.interactive = interactive;
            cx.notify();
        }
    }

    pub fn set_pins(&mut self, pins: Vec<(raster::Anchor, bool)>, cx: &mut Context<Self>) {
        if self.pins != pins {
            if let Some(capture) = &self.capture_paint {
                capture.borrow_mut().invalidate();
            }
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
            || req.comparison != self.comparison.as_ref().map(|layer| layer.sample)
            || req.marks_version != self.marks_version
        {
            return;
        }
        self.running = true;
        let model = self.model.clone();
        let pins = self.pins.clone();
        let clip = self.clip.clone();
        let fit = self.fit.clone();
        let motion = self
            .comparison
            .as_ref()
            .and_then(|layer| layer.motion.clone());
        let wire = self
            .comparison
            .as_ref()
            .filter(|layer| layer.shown)
            .map(|layer| layer.wire.clone());
        let track = self.review_frame.as_ref().is_some_and(|gate| {
            !gate.seen && gate.required_look.is_none_or(|look| look == req.view.look)
        });
        let task = cx.background_executor().spawn(async move {
            let pair = if let Some(time) = req.comparison.and_then(|frame| frame.time_ms) {
                Some(
                    motion
                        .as_ref()
                        .ok_or("Shared playback is no longer available.")?
                        .poses(time)?,
                )
            } else {
                None
            };
            let posed = if let Some((draft, fit)) = fit {
                if fit == FitTransform::default() {
                    None
                } else {
                    Some(draft.pose(&model, fit)?)
                }
            } else {
                clip.as_ref().map(|c| c.pose(req.time_ms)).transpose()?
            };
            let model = pair
                .as_ref()
                .map(|(current, _)| current)
                .or(posed.as_ref())
                .unwrap_or(&model);
            let (w, h) = req.size;
            let aa = !req.interactive && w.max(h) <= 1200 && req.view.look != raster::Look::Wire;
            let (rw, rh) = if aa { (w * 3 / 2, h * 3 / 2) } else { (w, h) };
            let (mut frame, coverage) = if track {
                let (image, pixels) = raster::render_review(model, req.view, rw, rh);
                (image, Some(Arc::new(pixels)))
            } else if let Some(wire) = wire {
                let image = if let Some((_, candidate)) = &pair {
                    raster::render_comparison_pose(model, &wire, Some(candidate), req.view, rw, rh)?
                } else {
                    raster::render_comparison(model, &wire, req.view, rw, rh)?
                };
                (image, None)
            } else {
                (raster::render(model, req.view, rw, rh), None)
            };
            if aa {
                frame =
                    image::imageops::resize(&frame, w, h, image::imageops::FilterType::Triangle);
            }
            raster::draw_pins(&mut frame, model, req.view, &pins);
            Ok::<_, String>((
                Arc::new(RenderImage::new([image::Frame::new(frame)])),
                coverage,
            ))
        });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |s, cx| {
                s.running = false;
                if let Some(layer) = s.comparison.as_mut() {
                    if s.marks_version != req.marks_version
                        || s.requested_view != req.view
                        || req.interactive != (s.interactive || s.playing)
                        || req.comparison != Some(layer.sample)
                    {
                        cx.notify();
                        return;
                    }
                    // Guard deferred raster delivery too: a physical change
                    // after loading must not attach the first/new frame.
                    if let Err(error) = layer.proof.recheck() {
                        layer.invalid = true;
                        s.completed = None;
                        s.render_error = Some(error);
                        cx.notify();
                        return;
                    }
                }
                match image {
                    Ok((image, coverage))
                        if (s.fit.is_none() || s.marks_version == req.marks_version)
                            && (s.clip.is_none() || s.playing || s.time_ms == req.time_ms) =>
                    {
                        s.completed = Some((req, image));
                        if let Some(gate) = s.review_frame.as_mut().filter(|gate| !gate.seen) {
                            gate.coverage = coverage;
                        }
                    }
                    Ok(_) => (),
                    Err(e) => {
                        if s.comparison.is_some() {
                            // Nothing replaces the last complete two-model
                            // frame, including when just one pose failed.
                            s.playing = false;
                        }
                        s.render_error = Some(e);
                    }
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
        let review = self.review_frame.clone().map(|gate| (gate, entity.clone()));
        let view = self.requested_view;
        let pointer_interactive = self.interactive;
        let interactive = pointer_interactive || self.playing;
        let comparison = self.comparison.is_some();
        let comparison_sample = self.comparison.as_ref().map(|layer| layer.sample);
        let compare_painted = self
            .comparison
            .as_ref()
            .map(|layer| layer.painted_request.clone());
        let shared_duration = self
            .comparison
            .as_ref()
            .and_then(|layer| layer.motion.as_ref().map(|m| m.duration_ms()));
        let image = self
            .completed
            .as_ref()
            // Never flash an old wire when Hide (or a newer Show) was requested.
            .filter(|(req, _)| !comparison || req.marks_version == self.marks_version)
            .map(|(_, image)| image.clone());
        let paired_paint = self.comparison.as_ref().map(|layer| (layer.paired_paint.clone(), layer.shown, layer.invalid));
        let preparing_comparison = comparison && image.is_none();
        let complete = self.completed.as_ref().map(|(r, _)| *r);
        let compare_displayed = complete.and_then(|req| req.comparison);
        let compare_caption = if image.is_some() {
            compare_displayed
                .zip(shared_duration)
                .map(|(frame, duration)| {
                    if let Some(time) = frame.time_ms {
                        format!(
                            "{:.3} / {:.3} s · both revisions",
                            f64::from(time) / 1000.,
                            f64::from(duration) / 1000.
                        )
                    } else {
                        "Authored rest pose".to_owned()
                    }
                })
        } else {
            None
        };
        let qualifies = self.exact_review_frame(
            self.review_frame.as_ref().and_then(|g| g.required_look),
            complete,
        );
        let busy = self.running;
        let painted = self.painted.clone();
        let painted_bounds = self.bounds.clone();
        let marks_version = self.marks_version;
        let time_ms = self.time_ms;
        let failed = self.render_error.is_some();
        let capture_paint = self.capture_paint.clone();
        let capture_ready = !interactive
            && !busy
            && !failed
            && self.pins.is_empty()
            && view.look == raster::Look::Material;
        div()
            .relative()
            .size_full()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        if !busy
                            && !failed
                            && let Some(size) =
                                render_size(bounds, window.scale_factor(), interactive)
                        {
                            let req = Request {
                                view,
                                interactive,
                                marks_version,
                                time_ms,
                                comparison: comparison_sample,
                                size,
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
                        let clip = review.as_ref().and_then(|(gate, _)| {
                            let clip = review_clip(bounds, window.content_mask().bounds);
                            gate.zoom.set(clip.is_some());
                            clip
                        });
                        // Track actual viewport geometry even on an unpainted
                        // frame. A transient resize/clip cannot revive a ticket.
                        let lay = capture_paint.as_ref().map(|capture| {
                            let mask = window.content_mask().bounds;
                            let mut capture = capture.borrow_mut();
                            let lay = CaptureLayout {
                                bounds,
                                viewport: window.viewport_size(),
                                scale: window.scale_factor(),
                                page_settled: capture.page_settled.get(),
                                fully_visible: bounds.left() >= mask.left()
                                    && bounds.top() >= mask.top()
                                    && bounds.right() <= mask.right()
                                    && bounds.bottom() <= mask.bottom(),
                            };
                            capture.layout(lay);
                            lay
                        });
                        if let Some((stamp, _, _)) = &paired_paint {
                            // Clear even when this frame has no image. A stale
                            // presentation is not restored by a recent layout.
                            stamp.set(None);
                        }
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
                        let painted = window
                            .paint_image(bounds, Default::default(), image.clone(), 0, false)
                            .is_ok();
                        if painted
                            && capture_ready
                            && let (Some(capture), Some(lay), Some(request)) =
                                (capture_paint, lay, complete)
                            && lay.fully_visible
                            && lay.page_settled
                            && !request.interactive
                            && request.view == view
                            && request.marks_version == marks_version
                            && Some(request.size) == render_size(bounds, lay.scale, false)
                        {
                            let mut state = capture.borrow_mut();
                            state.settled = Some(CaptureStamp {
                                epoch: state.epoch,
                                request,
                                image: image.id,
                                layout: lay,
                            });
                        }
                        if painted
                            && let Some(compare) = compare_painted
                            && bounds.intersects(&window.content_mask().bounds)
                        {
                            compare.set(complete);
                        }
                        if painted && !pointer_interactive && !failed && view.look == raster::Look::Material
                            && let Some((stamp, true, false)) = paired_paint
                            && let Some(request) = complete
                            && request.comparison.is_some() && request.view == view
                            && request.marks_version == marks_version
                            && request.interactive == interactive
                            && render_size(bounds, window.scale_factor(), interactive) == Some(request.size)
                            && review_clip(bounds, window.content_mask().bounds).is_some()
                        {
                            stamp.set(Some(ComparisonPresentation {
                                request, viewport:window.viewport_size(), scale:window.scale_factor(),
                            }));
                        }
                        let Some((gate, review_entity)) = review else {
                            return;
                        };
                        if painted
                            && qualifies
                            && !gate.seen
                            && let (Some(coverage), Some(clip)) = (gate.coverage, clip)
                            && coverage.half_visible(clip)
                        {
                            window.on_next_frame(move |_, cx| {
                                let _ = review_entity.update(cx, |surface, cx| {
                                    let required =
                                        surface.review_frame.as_ref().and_then(|g| g.required_look);
                                    if required.is_some()
                                        && (surface.completed.as_ref().map(|(r, _)| *r) != complete
                                            || !surface.exact_review_frame(required, complete))
                                    {
                                        return;
                                    }
                                    if let Some(gate) =
                                        surface.review_frame.as_mut().filter(|gate| !gate.seen)
                                    {
                                        // Keep permission for this preview only, so the user
                                        // can scroll back to its decision buttons.
                                        gate.seen = true;
                                        gate.coverage = None;
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                )
                .size_full(),
            )
            .children(compare_caption.map(|caption| {
                div()
                    .id("review-compare-motion-time")
                    .absolute()
                    .bottom_3()
                    .left_3()
                    .px_2()
                    .py_1()
                    .bg(rgb(0x171717))
                    .text_size(px(11.))
                    .text_color(rgb(0xe0e0e0))
                    .child(caption)
            }))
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
            .children(
                (self.completed.is_none() || preparing_comparison || (comparison && failed)).then(
                    || {
                        div()
                            .absolute()
                            .top_4()
                            .left_4()
                            .text_size(px(13.))
                            .text_color(rgb(0xc8c8c8))
                            .child(if comparison {
                                self.render_error
                                    .clone()
                                    .unwrap_or_else(|| "Rendering comparison…".into())
                            } else {
                                "Rendering model…".into()
                            })
                    },
                ),
            )
    }
}
