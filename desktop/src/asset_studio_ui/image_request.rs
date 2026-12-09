use super::*;
use asset_studio_jobs::catalog::image_roles::request;
pub(super) use request::{Preview, Target};

impl Studio {
    pub(super) fn studio_image_request(
        &mut self,
        draft: Draft,
        target: Target,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        let shown = self.asset_studio_ui.image_request_preview.clone();
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || !self.asset_studio_ui.open
            || draft.stage != Stage::Images
            || self.asset_studio_ui.selected.as_ref() != Some(&draft)
            || copy != shown.is_some()
            || shown.as_ref().is_some_and(|p| p.target != target)
        {
            return;
        }
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone());
        let expected = draft.clone();
        self.import_busy = true;
        self.status = Some("Checking the saved color-view request inputs…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { request::prepare(&root, &pid, &expected, target) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets
                    && s.asset_studio_ui.open
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui.selected.as_ref() == Some(&draft)
                    && s.asset_studio_ui.image_request_preview == shown
                {
                    match (result, shown) {
                        (Ok(preview), None) => {
                            s.asset_studio_ui.image_request_preview = Some(preview)
                        }
                        (Ok(checked), Some(preview)) if checked == preview => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(preview.text));
                            s.status = Some("Preparation request copied. Nothing sent.".into());
                        }
                        (Ok(_), Some(_)) => {
                            s.status = Some(
                                "Inputs changed. Nothing copied; prepare the request again.".into(),
                            );
                        }
                        (Err(error), _) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_image_request_preview(
        &self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Div {
        let target = preview.target.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .child(title("Color-view preparation request"))
                    .child(button(
                        "studio-copy-color-request",
                        "Copy preparation request",
                        true,
                        cx,
                        move |s, cx| {
                            if let Some(draft) = s.asset_studio_ui.selected.clone() {
                                s.studio_image_request(draft, target.clone(), true, cx);
                            }
                        },
                    ))
                    .child(button(
                        "studio-close-color-request",
                        "Back to Images",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.asset_studio_ui.image_request_preview = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    )),
            )
            .child(small(format!(
                "{} · {}",
                preview.master_name, preview.target.role
            )))
            .child(small(
                "Local request for preparing text, not a saved generator prompt. Nothing sent.",
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "studio-edit-color-prompt",
                        "Edit image prompt",
                        false,
                        cx,
                        |s, cx| s.open_studio_image_prompt(cx),
                    ))
                    .child(small(if preview.saved_prompt.current.is_some() {
                        "Image prompt saved"
                    } else if preview.saved_prompt.stale {
                        "Saved image prompt is out of date"
                    } else {
                        "No saved image prompt"
                    })),
            )
            .child(div().min_w_0().child(preview.text.clone()))
    }
}
