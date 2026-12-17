//! Local, exact Character depth intake and checked paired-image preview.
use super::*;
use production::{DepthPairState, DepthPreview, DepthViewKey};

#[derive(Clone)]
pub(super) struct Intake {
    slot: Slot,
    scope: ViewPromptScope,
    epoch: Arc<()>,
}

impl Intake {
    pub(super) fn slot(&self) -> Slot {
        self.slot
    }
}

#[derive(Clone)]
pub(super) struct HandoffIntent {
    scope: ViewPromptScope,
    epoch: Arc<()>,
}

struct Pixels {
    status: String,
    color_version: Option<usize>,
    depth: Arc<RenderImage>,
    color: Option<Arc<RenderImage>>,
}

pub(super) struct Panel {
    scope: ViewPromptScope,
    phase: usize,
    epoch: Arc<()>,
    key: DepthViewKey,
    pub(super) history: Option<usize>,
    result: Option<Result<Pixels, String>>,
}

pub(super) fn native_scope_error(error: String) -> String {
    if error.contains("read guided_workflow_get again") {
        "The saved views changed. Reopen Color and depth views, then try again.".into()
    } else {
        error
    }
}

impl ProductionUi {
    pub(super) fn close_depth_review(&mut self) {
        if let Some(Ok(pixels)) = self.depth_preview.take().and_then(|panel| panel.result) {
            self.retired_view_images.push(pixels.depth);
            self.retired_view_images.extend(pixels.color);
        }
    }
}

impl Studio {
    pub(super) fn depth_intake(&self, slot: Slot) -> Option<Intake> {
        if !matches!(slot, Slot::View(_, _, true)) {
            return None;
        }
        let scope = self.active_view_prompt_scope()?;
        scope.texture_group.is_none().then(|| Intake {
            slot,
            scope,
            epoch: self.production_ui.view_prompt_job.clone(),
        })
    }

    pub(super) fn exact_depth_intake(&self, expected: &Intake) -> bool {
        self.depth_intake(expected.slot).is_some_and(|live| {
            live.scope == expected.scope && Arc::ptr_eq(&live.epoch, &expected.epoch)
        })
    }

    // The By path form uses the same scope as the ordinary picker. The
    // text input itself remains the existing single local path field.
    pub(crate) fn capture_depth_path(&mut self, action: PathAction) {
        self.production_ui.depth_path = match action {
            PathAction::ProductionInput(slot) => self.depth_intake(slot),
            _ => None,
        };
        self.production_ui.depth_handoff_path = (action == PathAction::ProductionHandoff)
            .then(|| self.depth_handoff_intent())
            .flatten();
    }

    pub(super) fn submit_depth_input(
        &mut self,
        expected: Intake,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if !self.exact_depth_intake(&expected) {
            self.production_ui.note =
                Some("The selected view changed. Open its Depth import again.".into());
            cx.notify();
            return;
        }
        self.production_job(Job::IngestDepth(expected.scope, expected.slot, path), cx);
    }

    fn depth_review_scope(&self) -> Option<ViewPromptScope> {
        let ui = &self.production_ui;
        if !matches!(ui.chosen, 1 | 2) || ui.chosen > ui.route.completed {
            return None;
        }
        self.character_views_scope()
    }

    fn character_views_scope(&self) -> Option<ViewPromptScope> {
        let ui = &self.production_ui;
        if self.page != Page::Production || self.import_busy || self.chat.busy() {
            return None;
        }
        let (project, card) = self.project.as_ref().zip(self.catalog.selected())?;
        if ui.root.as_ref() != Some(&card.path(&project.root)) {
            return None;
        }
        Some(ViewPromptScope {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: card.id.clone(),
            revision: ui.route.revision,
            texture_group: None,
            source: card
                .references
                .iter()
                .map(|r| r.digest().to_owned())
                .collect(),
        })
    }

    pub(super) fn depth_handoff_intent(&self) -> Option<HandoffIntent> {
        let ui = &self.production_ui;
        if ui.chosen != 3 || ui.route.completed != 3 || ui.route.depth_review_blocker().is_some() {
            return None;
        }
        Some(HandoffIntent {
            scope: self.character_views_scope()?,
            epoch: ui.view_prompt_job.clone(),
        })
    }

    pub(super) fn exact_depth_handoff(&self, expected: &HandoffIntent) -> bool {
        self.depth_handoff_intent().is_some_and(|live| {
            live.scope == expected.scope && Arc::ptr_eq(&live.epoch, &expected.epoch)
        })
    }

    pub(super) fn submit_depth_handoff(
        &mut self,
        expected: HandoffIntent,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if !self.exact_depth_handoff(&expected) {
            self.production_ui.note = Some("The selected mesh handoff changed. Reopen it.".into());
            cx.notify();
            return;
        }
        self.production_job(Job::DepthHandoff(expected.scope, path), cx);
    }

    pub(super) fn open_depth_review(
        &mut self,
        slot: Slot,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.depth_review_scope() else {
            return;
        };
        let ui = &mut self.production_ui;
        if index.is_some()
            && ui
                .view_history
                .as_ref()
                .is_none_or(|h| h.scope != scope || h.slot != slot)
        {
            return;
        }
        let Some(key) = ui.route.depth_view_key(slot, index) else {
            return;
        };
        ui.close_depth_review();
        ui.review = None;
        let epoch = Arc::new(());
        let phase = ui.chosen;
        ui.depth_preview = Some(Panel {
            scope: scope.clone(),
            phase,
            epoch: epoch.clone(),
            key: key.clone(),
            history: index,
            result: None,
        });
        let work = scope.clone();
        let task = cx.background_executor().spawn(async move {
            let (read, locks) = work
                .preview_depth_pair(&key, index.is_some())
                .map_err(native_scope_error)?;
            Ok::<_, String>((render_images(read), locks))
        });
        cx.spawn(async move |weak, cx| {
            let loaded = task.await;
            let _ = weak.update(cx, |s, cx| {
                if s.depth_review_scope().as_ref() != Some(&scope)
                    || s.production_ui.chosen != phase
                {
                    return;
                }
                let Some(panel) = s
                    .production_ui
                    .depth_preview
                    .as_mut()
                    .filter(|p| Arc::ptr_eq(&p.epoch, &epoch))
                else {
                    return;
                };
                panel.result = Some(loaded.map(|(pixels, _locks)| pixels));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn depth_restore_ready(&self, slot: Slot, index: usize) -> bool {
        self.production_ui.route.depth_pair_state(slot, Some(index)) == DepthPairState::Matched
            && self
                .production_ui
                .depth_preview
                .as_ref()
                .is_some_and(|panel| {
                    panel.key.slot == slot
                        && panel.history == Some(index)
                        && self.depth_review_scope().as_ref() == Some(&panel.scope)
                        && panel
                            .result
                            .as_ref()
                            .and_then(|r| r.as_ref().ok())
                            .is_some_and(|p| p.color.is_some())
                })
    }

    pub(super) fn depth_review_panel(
        &self,
        slot: Slot,
        history: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let pane = self.production_ui.depth_preview.as_ref()?;
        if pane.key.slot != slot
            || pane.history != history
            || pane.phase != self.production_ui.chosen
            || self.depth_review_scope().as_ref() != Some(&pane.scope)
        {
            return None;
        }
        let ui = panel()
            .id("guided-depth-preview")
            .p_2()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .child(title(format!("{} · v{}", slot.key(), pane.key.version + 1)))
            .child(div().flex().child(button(
                "guided-depth-preview-close",
                "Close preview",
                false,
                cx,
                |s, cx| {
                    s.production_ui.close_depth_review();
                    cx.notify();
                },
            )));
        Some(match pane.result.as_ref() {
            None => ui.child(small("Checking the exact saved images…")),
            Some(Err(error)) => ui.child(small(format!("Preview not available. {error}"))),
            Some(Ok(pixels)) => {
                let mut images = div().flex().gap_2().w_full().min_w_0().child(depth_image(
                    "Depth · selected version".into(),
                    pixels.depth.clone(),
                ));
                if let (Some(color), Some(version)) = (&pixels.color, pixels.color_version) {
                    images = images.child(depth_image(
                        format!("Recorded Color · v{}", version + 1),
                        color.clone(),
                    ));
                }
                ui.child(small(pixels.status.clone())).child(images)
            }
        })
    }
}

fn render_images(
    DepthPreview {
        depth,
        color,
        status,
        color_version,
    }: DepthPreview,
) -> Pixels {
    fn uploaded(mut raw: image::RgbaImage) -> Arc<RenderImage> {
        for pixel in raw.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Arc::new(RenderImage::new([image::Frame::new(raw)]))
    }
    Pixels {
        status,
        color_version,
        depth: uploaded(depth),
        color: color.map(uploaded),
    }
}

fn depth_image(label: String, pixels: Arc<RenderImage>) -> Div {
    let height = px(152.);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(small(label))
        .child(
            div()
                .relative()
                .w_full()
                .h(height)
                .overflow_hidden()
                .bg(rgb(0x191919))
                .child(
                    img(pixels)
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(height)
                        .object_fit(ObjectFit::Contain),
                ),
        )
}
