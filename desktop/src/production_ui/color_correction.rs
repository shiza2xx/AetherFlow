//! Local one-view correction brief. Preparing or closing changes no project file.
use super::*;
use production::{
    ColorCorrectionProof, ColorCorrectionTarget, CorrectionIntent, MAX_CORRECTION_NOTE,
};

pub(super) struct Panel {
    scope: ViewPromptScope,
    target: ColorCorrectionTarget,
    intent: Option<CorrectionIntent>,
    editor: Entity<Editor>,
    _subscription: Subscription,
    action: Option<Arc<()>>,
    ready: Option<Ready>,
    status: Option<String>,
}

struct Ready {
    raw_note: String,
    proof: Arc<ColorCorrectionProof>,
    image: Arc<RenderImage>,
}

impl ProductionUi {
    fn retire_color_correction_image(&mut self) {
        if let Some(ready) = self.color_correction.as_mut().and_then(|p| p.ready.take()) {
            self.retired_view_images.push(ready.image);
        }
    }

    pub(super) fn close_color_correction(&mut self) {
        self.retire_color_correction_image();
        self.color_correction = None;
    }
}

impl Studio {
    pub(super) fn color_correction_button(
        &self,
        slot: Slot,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let ui = &self.production_ui;
        if ui.view_prompt_draft.is_some() || ui.color_correction.is_some() {
            return None;
        }
        let scope = self.active_view_prompt_scope()?;
        let target = ui.route.color_correction_target(slot)?;
        Some(
            button(
                SharedString::from(format!("guided-color-correction-{}", slot.key())),
                "Prepare correction",
                false,
                cx,
                move |s, cx| s.open_color_correction(scope.clone(), target.clone(), cx),
            )
            .into_any_element(),
        )
    }

    fn open_color_correction(
        &mut self,
        scope: ViewPromptScope,
        target: ColorCorrectionTarget,
        cx: &mut Context<Self>,
    ) {
        if self.active_view_prompt_scope().as_ref() != Some(&scope)
            || self
                .production_ui
                .route
                .color_correction_target(target.slot)
                .as_ref()
                != Some(&target)
            || self.production_ui.view_prompt_draft.is_some()
            || self.production_ui.color_correction.is_some()
        {
            return;
        }
        // An ordinary delayed prompt copy is not this correction request.
        if self.production_ui.view_prompts.is_some() {
            self.production_ui.view_prompt_job = Arc::new(());
        }
        let editor = cx.new(|cx| {
            let mut e = Editor::plain_field(String::new(), MAX_CORRECTION_NOTE, true, cx);
            e.width = px(456.);
            e
        });
        let subscription = cx.observe(&editor, |s, editor, cx| {
            let text = &editor.read(cx).text;
            let ui = &mut s.production_ui;
            if ui.color_correction.as_ref().is_some_and(|p| {
                p.editor == editor
                    && p.ready
                        .as_ref()
                        .is_some_and(|r| text.as_ref() != r.raw_note.as_str())
            }) {
                ui.retire_color_correction_image();
                if let Some(p) = ui.color_correction.as_mut() {
                    p.status = Some("The note changed. Preview the request again.".into());
                }
            }
            cx.notify();
        });
        self.production_ui.color_correction = Some(Panel {
            scope,
            target,
            intent: None,
            editor,
            _subscription: subscription,
            ready: None,
            action: None,
            status: None,
        });
        cx.notify();
    }

    fn set_color_correction_intent(&mut self, intent: CorrectionIntent, cx: &mut Context<Self>) {
        let current = self.active_view_prompt_scope();
        let ui = &mut self.production_ui;
        if ui
            .color_correction
            .as_ref()
            .is_none_or(|p| current.as_ref() != Some(&p.scope) || p.intent == Some(intent))
        {
            return;
        }
        ui.retire_color_correction_image();
        if let Some(p) = ui.color_correction.as_mut() {
            p.intent = Some(intent);
            p.status = None;
        }
        cx.notify();
    }

    fn preview_color_correction(&mut self, cx: &mut Context<Self>) {
        let current = self.active_view_prompt_scope();
        let ui = &mut self.production_ui;
        let Some(p) = ui.color_correction.as_ref() else {
            return;
        };
        if p.action.is_some()
            || current.as_ref() != Some(&p.scope)
            || p.editor.read(cx).is_composing()
        {
            return;
        }
        let Some(intent) = p.intent else {
            return;
        };
        let raw_note = p.editor.read(cx).text.to_string();
        if raw_note.trim().is_empty() {
            return;
        }
        let scope = p.scope.clone();
        let target = p.target.clone();
        ui.retire_color_correction_image();
        let token = Arc::new(());
        if let Some(p) = ui.color_correction.as_mut() {
            p.action = Some(token.clone());
            p.status = Some("Checking the current Color image and its reference files…".into());
        }
        let work = scope.clone();
        let worker_note = raw_note.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work.prepare_color_correction(&target, intent, &worker_note) });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |s, cx| {
                if s.active_view_prompt_scope().as_ref() != Some(&scope) {
                    return;
                }
                let Some(p) = s.production_ui.color_correction.as_mut().filter(|p| {
                    p.scope == scope && p.action.as_ref().is_some_and(|a| Arc::ptr_eq(a, &token))
                }) else {
                    return;
                };
                p.action = None;
                if p.intent != Some(intent) || p.editor.read(cx).text.as_ref() != raw_note.as_str()
                {
                    p.status =
                        Some("The note or intent changed. Preview the request again.".into());
                    cx.notify();
                    return;
                }
                match result {
                    Ok(mut checked) => match checked.proof.for_dispatch(&scope) {
                        Ok(_) => {
                            for pixel in checked.pixels.pixels_mut() {
                                pixel.0.swap(0, 2);
                            }
                            p.ready = Some(Ready {
                                raw_note,
                                proof: Arc::new(checked.proof),
                                image: Arc::new(RenderImage::new([image::Frame::new(
                                    checked.pixels,
                                )])),
                            });
                            p.status = Some(
                                "Request checked. Review the inputs, then copy it if correct."
                                    .into(),
                            );
                        }
                        Err(error) => p.status = Some(error),
                    },
                    Err(error) => p.status = Some(depth_views::native_scope_error(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_color_correction(&mut self, cx: &mut Context<Self>) {
        let current = self.active_view_prompt_scope();
        let Some(p) = self.production_ui.color_correction.as_mut() else {
            return;
        };
        if p.action.is_some() || current.as_ref() != Some(&p.scope) {
            return;
        }
        let Some(ready) = p.ready.as_ref().filter(|r| {
            Some(r.proof.intent) == p.intent
                && r.raw_note.as_str() == p.editor.read(cx).text.as_ref()
        }) else {
            return;
        };
        let scope = p.scope.clone();
        let exact = ready.proof.clone();
        let proof = exact.clone();
        let token = Arc::new(());
        let request_scope = scope.clone();
        p.action = Some(token.clone());
        p.status = Some("Rechecking the exact correction before copying…".into());
        let task = cx
            .background_executor()
            .spawn(async move { proof.check_current(&request_scope) });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |s, cx| {
                if s.active_view_prompt_scope().as_ref() != Some(&scope) {
                    return;
                }
                let ui = &mut s.production_ui;
                let Some(p) = ui.color_correction.as_mut().filter(|p| {
                    p.scope == scope && p.action.as_ref().is_some_and(|a| Arc::ptr_eq(a, &token))
                }) else {
                    return;
                };
                p.action = None;
                if p.ready.as_ref().is_none_or(|r| {
                    !Arc::ptr_eq(&r.proof, &exact)
                        || r.raw_note.as_str() != p.editor.read(cx).text.as_ref()
                        || p.intent != Some(exact.intent)
                }) {
                    p.status =
                        Some("The note or intent changed. Preview the request again.".into());
                    cx.notify();
                    return;
                }
                match result.and_then(|_| exact.for_dispatch(&scope)) {
                    Ok(text) => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                        p.status = Some("Correction request copied. Nothing sent.".into());
                    }
                    Err(error) => {
                        p.status = Some(format!("Correction not copied. {error}"));
                        ui.retire_color_correction_image();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn color_correction_panel(
        &self,
        slot: Slot,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let p = self.production_ui.color_correction.as_ref()?;
        if p.target.slot != slot || self.active_view_prompt_scope().as_ref() != Some(&p.scope) {
            return None;
        }
        let e = p.editor.read(cx);
        let (focus, scroll) = (e.focus.clone(), e.scroll.clone());
        let can_preview = p.action.is_none()
            && p.intent.is_some()
            && !e.is_composing()
            && !e.text.trim().is_empty();
        let mut actions = div().flex().flex_wrap().gap_2();
        for (id, intent) in [
            (
                "guided-color-correction-edit-current",
                CorrectionIntent::EditCurrent,
            ),
            (
                "guided-color-correction-fresh-reference",
                CorrectionIntent::FreshReference,
            ),
        ] {
            actions = actions.child(button(
                id,
                intent.label(),
                p.intent == Some(intent),
                cx,
                move |s, cx| s.set_color_correction_intent(intent, cx),
            ));
        }
        let mut pane = panel().id("guided-color-correction").p_2().gap_2().flex_shrink_0()
            .child(div().flex().flex_wrap().gap_2().items_center()
                .child(title(format!("Color correction · {} · v{}", slot.key(), p.target.version())))
                .child(button("guided-color-correction-close", "Close", false, cx, |s,cx| {
                    s.production_ui.close_color_correction();
                    cx.notify();
                })))
            .child(small("Edit current describes what to fix. Both intents use original references and never edit or attach the selected image."))
            .child(actions)
            .child(small(p.intent.map_or("Choose an intent.", CorrectionIntent::label)).id("guided-color-correction-intent"))
            .child(small("What should change in this one Color view?"))
            .child(
                div().id("guided-color-correction-note").h(px(108.)).w_full().min_w_0()
                    .border_1().border_color(rgb(LINE)).overflow_y_scroll().track_scroll(&scroll)
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_mouse_down(gpui::MouseButton::Left,move |_,w,_| {
                        if !focus.is_focused(w) { w.focus(&focus); }
                    })
                    .child(p.editor.clone())
            )
            .child(div().flex().flex_wrap().gap_2().children(can_preview.then(|| button(
                "guided-color-correction-check","Preview request",true,cx,
                |s,cx| s.preview_color_correction(cx),
            ))));
        if let Some(status) = &p.status {
            pane = pane.child(small(status.clone()).id("guided-color-correction-status"));
        }
        if let Some(ready) = &p.ready {
            let mut review = panel()
                .id("guided-color-correction-preview")
                .p_2()
                .gap_2()
                .flex_shrink_0()
                .child(small(format!(
                    "{} · selected Color v{} · comparison only, not attached",
                    p.target.name(),
                    p.target.version()
                )))
                .child(
                    div()
                        .id("guided-color-correction-target-image")
                        .relative()
                        .w_full()
                        .h(px(168.))
                        .overflow_hidden()
                        .bg(rgb(0x191919))
                        .child(
                            img(ready.image.clone())
                                .absolute()
                                .top_0()
                                .left_0()
                                .w_full()
                                .h(px(168.))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .child(small(format!(
                    "{} · verified original references only, with at most one other view",
                    ready.proof.intent.label()
                )))
                .child(small(format!("Note: {}", ready.proof.note)));
            for r in &ready.proof.references {
                let desc = r.slot_id.as_ref().zip(r.version).map_or_else(
                    || "Original artwork".to_owned(),
                    |(slot, v)| format!("Other Color {slot} · v{v} · pending"),
                );
                review = review.child(small(format!(
                    "{desc} · {} · {}",
                    r.name,
                    &r.sha256()[..12]
                )));
            }
            if let Some(plan) = ready.proof.plan_version() {
                review = review.child(small(format!(
                    "Reference plan v{plan} included as quoted guidance."
                )));
            }
            if let Some(mode) = ready.proof.hair_mode {
                review = review.child(small(format!("Head Color hairstyle: {}.", mode.label())));
            }
            review = review.children(p.action.is_none().then(|| {
                button(
                    "guided-color-correction-copy",
                    "Copy correction request",
                    true,
                    cx,
                    |s, cx| s.copy_color_correction(cx),
                )
            }));
            pane = pane.child(review);
        }
        Some(pane)
    }
}
