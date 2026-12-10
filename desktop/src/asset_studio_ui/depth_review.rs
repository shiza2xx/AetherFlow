use super::*;
use asset_studio_jobs::catalog::{Decision, image_roles::depth_candidate as backend};
use gpui::ObjectFit;

type Preview = depth_request::Preview;

struct DepthImage {
    key: backend::Key,
    label: String,
    image: Arc<RenderImage>,
}

fn ui_pixels(mut pixels: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

impl From<backend::Image> for DepthImage {
    fn from(value: backend::Image) -> Self {
        Self {
            key: value.key,
            label: format!(
                "{} · {} × {}",
                value.name, value.dimensions.0, value.dimensions.1
            ),
            image: ui_pixels(value.thumbnail),
        }
    }
}

pub(super) struct Card {
    color: Arc<RenderImage>,
    pending: Option<Result<DepthImage, String>>,
    accepted: Option<Result<DepthImage, String>>,
    rejected: usize,
    superseded: usize,
    stale: usize,
}

impl From<backend::Card> for Card {
    fn from(card: backend::Card) -> Self {
        Self {
            color: ui_pixels(card.color),
            pending: card.pending.map(|r| r.map(Into::into)),
            accepted: card.accepted.map(|r| r.map(Into::into)),
            rejected: card.rejected,
            superseded: card.superseded,
            stale: card.stale,
        }
    }
}

fn depth_image(label: impl Into<SharedString>, image: Arc<RenderImage>) -> Div {
    div().flex().flex_col().gap_1().child(small(label)).child(
        img(image)
            .w(px(250.))
            .h(px(156.))
            .object_fit(ObjectFit::Contain),
    )
}

impl Studio {
    fn run_depth_review(
        &mut self,
        shown: Preview,
        action: Option<(backend::Key, Decision)>,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(draft)) = (&self.project, self.asset_studio_ui.selected.clone())
        else {
            return;
        };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.depth_card_matches(&root, &pid, &draft, Some(&shown))
            || action.as_ref().is_some_and(|(key, _)| {
                !self
                    .asset_studio_ui
                    .depth_review
                    .as_ref()
                    .and_then(|card| card.pending.as_ref())
                    .and_then(|r| r.as_ref().ok())
                    .is_some_and(|p| &p.key == key)
            })
        {
            return;
        }
        let decision = action.as_ref().map(|(_, decision)| *decision);
        let work = (root.clone(), pid.clone(), draft.clone(), shown.clone());
        self.import_busy = true;
        self.status = Some("Verifying the shown depth map and accepted color…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let (root, pid, draft, shown) = work;
            match action {
                None => backend::open_review(&root, &pid, &draft, &shown)
                    .map(|card| (None, Card::from(card))),
                Some((key, decision)) => {
                    backend::review_pending(&root, &pid, &draft, &shown, &key, decision)
                        .map(|(saved, checked, card)| (Some((saved, checked)), Card::from(card)))
                }
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.depth_card_matches(&root, &pid, &draft, Some(&shown)) {
                    match result {
                        Ok((saved, card)) => {
                            if let Some((saved, checked)) = saved {
                                if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id) {
                                    *row = saved.clone();
                                }
                                s.asset_studio_ui.selected = Some(saved);
                                s.asset_studio_ui.depth_request_preview = Some(checked);
                            }
                            s.asset_studio_ui.depth_review = Some(card);
                            s.status = decision.map(|d| match d {
                                Decision::Accept => "Shown depth map accepted for this view.".into(),
                                Decision::Reject => "Shown depth map returned for changes. The accepted map is unchanged.".into(),
                            });
                        }
                        Err(why) => {
                            s.asset_studio_ui.depth_review = None;
                            s.status = Some(format!("Depth review not saved. {why}"));
                        }
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_depth_review_panel(
        &self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(card) = &self.asset_studio_ui.depth_review else {
            let shown = preview.clone();
            return div().child(button(
                "studio-open-depth-review",
                "Review depth map",
                false,
                cx,
                move |s, cx| s.run_depth_review(shown.clone(), None, cx),
            ));
        };
        let mut images = div().flex().flex_wrap().gap_4().child(depth_image(
            format!("Paired accepted color · {}", preview.color_name),
            card.color.clone(),
        ));
        if let Some(pending) = &card.pending {
            images = images.child(match pending {
                Ok(p) => {
                    let accept = (preview.clone(), p.key.clone());
                    let reject = accept.clone();
                    depth_image(format!("Pending depth · {}", p.label), p.image.clone()).when(
                        !self.import_busy
                            && !self.chat.busy()
                            && self.asset_studio_ui.picker.is_none(),
                        |view| {
                            view.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(button(
                                        "studio-accept-depth",
                                        "Accept depth map",
                                        true,
                                        cx,
                                        move |s, cx| {
                                            s.run_depth_review(
                                                accept.0.clone(),
                                                Some((accept.1.clone(), Decision::Accept)),
                                                cx,
                                            )
                                        },
                                    ))
                                    .child(button(
                                        "studio-reject-depth",
                                        "Return for changes",
                                        false,
                                        cx,
                                        move |s, cx| {
                                            s.run_depth_review(
                                                reject.0.clone(),
                                                Some((reject.1.clone(), Decision::Reject)),
                                                cx,
                                            )
                                        },
                                    )),
                            )
                        },
                    )
                }
                Err(why) => div().child(small(format!("Pending map unavailable: {why}"))),
            });
        }
        if let Some(accepted) = &card.accepted {
            images = images.child(match accepted {
                Ok(p) => depth_image(format!("Accepted depth · {}", p.label), p.image.clone()),
                Err(why) => div().child(small(format!("Accepted map unavailable: {why}"))),
            });
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(button(
                        "studio-close-depth-review",
                        "Close depth review",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.asset_studio_ui.depth_review = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    ))
                    .child(small(
                        "Check the shape and framing against the accepted color.",
                    )),
            )
            .child(images)
            .when(card.rejected + card.superseded + card.stale > 0, |view| {
                view.child(small(format!(
                    "History retained · {} returned · {} replaced · {} from earlier color inputs",
                    card.rejected, card.superseded, card.stale
                )))
            })
    }
}
