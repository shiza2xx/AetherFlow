use crate::{glb, raster};
use gpui::{Context, Render, RenderImage, Window, canvas, div, prelude::*, px, rgb};
use std::{cell::RefCell, rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
struct Request {
    view: raster::View,
    size: (u32, u32),
    interactive: bool,
}

pub struct ModelSurface {
    model: Arc<glb::Scene>,
    requested_view: raster::View,
    interactive: bool,
    running: bool,
    completed: Option<(Request, Arc<RenderImage>)>,
    painted: Rc<RefCell<Option<Arc<RenderImage>>>>,
}

impl ModelSurface {
    pub fn new(model: Arc<glb::Scene>, view: raster::View) -> Self {
        Self {
            model,
            requested_view: view,
            interactive: false,
            running: false,
            completed: None,
            painted: Default::default(),
        }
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

    fn request(&mut self, req: Request, cx: &mut Context<Self>) {
        if self.running
            || self.completed.as_ref().is_some_and(|(r, _)| *r == req)
            || req.view != self.requested_view
            || req.interactive != self.interactive
        {
            return;
        }
        self.running = true;
        let model = self.model.clone();
        let task = cx.background_executor().spawn(async move {
            let (w, h) = req.size;
            let frame = if req.interactive || w.max(h) > 1200 || req.view.look == raster::Look::Wire
            {
                raster::render(&model, req.view, w, h)
            } else {
                let supersample = raster::render(&model, req.view, w * 3 / 2, h * 3 / 2);
                image::imageops::resize(&supersample, w, h, image::imageops::FilterType::Triangle)
            };
            Arc::new(RenderImage::new([image::Frame::new(frame)]))
        });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |s, cx| {
                s.running = false;
                s.completed = Some((req, image));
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
        let view = self.requested_view;
        let interactive = self.interactive;
        let image = self.completed.as_ref().map(|(_, image)| image.clone());
        let complete = self.completed.as_ref().map(|(r, _)| *r);
        let busy = self.running;
        let painted = self.painted.clone();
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
                        if w > 16. && h > 16. && !busy {
                            let req = Request {
                                view,
                                interactive,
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
                        let mut last = painted.borrow_mut();
                        if last.as_ref().is_none_or(|old| !Arc::ptr_eq(old, image)) {
                            if let Some(old) = last.replace(image.clone()) {
                                let _ = window.drop_image(old);
                            }
                        }
                        let _ =
                            window.paint_image(bounds, Default::default(), image.clone(), 0, false);
                    },
                )
                .size_full(),
            )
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
