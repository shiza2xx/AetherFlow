use super::*;
use asset_studio_jobs::catalog::image_roles::depth_request as backend;
pub(super) use backend::{Preview, Target};

impl Studio {
    pub(super) fn studio_depth_request(
        &mut self,
        draft: Draft,
        target: Target,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        let shown = self.asset_studio_ui.depth_request_preview.clone();
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.depth_card_matches(&root, &pid, &draft, shown.as_ref())
            || copy != shown.is_some()
            || shown.as_ref().is_some_and(|p| p.target != target)
        {
            return;
        }
        let (task_root, task_pid, expected) = (root.clone(), pid.clone(), draft.clone());
        self.import_busy = true;
        self.status = Some("Checking the paired accepted color…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { backend::prepare(&task_root, &task_pid, &expected, target) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.depth_card_matches(&root, &pid, &draft, shown.as_ref()) {
                    match (result, shown) {
                        (Ok(checked), None) => {
                            s.asset_studio_ui.depth_request_preview = Some(checked)
                        }
                        (Ok(checked), Some(original)) if original == checked => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(original.text));
                            s.status =
                                Some("Depth preparation request copied. Nothing sent.".into());
                        }
                        (Ok(_), Some(_)) => {
                            s.status = Some(
                                "Depth inputs changed. Nothing copied; reopen this request.".into(),
                            )
                        }
                        (Err(error), _) => {
                            if copy {
                                s.asset_studio_ui.depth_request_preview = None;
                            }
                            s.status = Some(error);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn studio_depth_references(
        &mut self,
        shown: Preview,
        copy_paths: bool,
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
        {
            return;
        }
        let (work_root, work_pid, work_draft, work_shown) =
            (root.clone(), pid.clone(), draft.clone(), shown.clone());
        self.import_busy = true;
        self.status = Some("Verifying both depth references…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            backend::reference_files(&work_root, &work_pid, &work_draft, &work_shown)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.depth_card_matches(&root, &pid, &draft, Some(&shown)) {
                    s.status = Some(match result {
                        Ok((files, _lease)) if copy_paths => match files.clipboard_text() {
                            Ok(text) => {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                "Copied both reference paths. Nothing sent.".into()
                            }
                            Err(why) => why,
                        },
                        Ok((files, _lease)) => {
                            cx.open_with_system(&files.directory);
                            "Opened the local depth reference folder.".into()
                        }
                        Err(why) => format!("Depth references not delivered. {why}"),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn depth_card_matches(
        &self,
        root: &std::path::Path,
        pid: &str,
        draft: &Draft,
        shown: Option<&Preview>,
    ) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == root && p.info.id == pid)
            && draft.stage == Stage::Images
            && self.asset_studio_ui.selected.as_ref() == Some(draft)
            && self.asset_studio_ui.depth_request_preview.as_ref() == shown
            && self.asset_studio_ui.image_request_preview.is_none()
            && self.asset_studio_ui.new_job.is_none()
    }

    pub(super) fn studio_depth_request_preview(
        &self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Div {
        let target = preview.target.clone();
        let open = preview.clone();
        let copy = preview.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(title("Depth preparation request"))
                    .child(button(
                        "studio-copy-depth-request",
                        "Copy depth request",
                        true,
                        cx,
                        move |s, cx| {
                            if let Some(draft) = s.asset_studio_ui.selected.clone() {
                                s.studio_depth_request(draft, target.clone(), true, cx);
                            }
                        },
                    ))
                    .child(button(
                        "studio-close-depth-request",
                        "Back to Images",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.asset_studio_ui.depth_request_preview = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    )),
            )
            .child(small(format!(
                "{} · {} · accepted {}: {}",
                preview.item_name, preview.target.role, preview.color_role, preview.color_name
            )))
            .child(small(
                "Use both references for manual generation. No files are sent.",
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "studio-edit-depth-prompt",
                        "Edit depth prompt",
                        false,
                        cx,
                        |s, cx| s.open_studio_image_prompt(cx),
                    ))
                    .child(small(if preview.saved_prompt.current.is_some() {
                        "Depth prompt saved"
                    } else if preview.saved_prompt.stale {
                        "Saved depth prompt is out of date"
                    } else {
                        "No saved depth prompt"
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "studio-open-depth-references",
                        "Open reference folder",
                        false,
                        cx,
                        move |s, cx| s.studio_depth_references(open.clone(), false, cx),
                    ))
                    .child(button(
                        "studio-copy-depth-reference-paths",
                        "Copy both reference paths",
                        false,
                        cx,
                        move |s, cx| s.studio_depth_references(copy.clone(), true, cx),
                    )),
            )
            .child(div().min_w_0().child(preview.text.clone()))
    }
}
