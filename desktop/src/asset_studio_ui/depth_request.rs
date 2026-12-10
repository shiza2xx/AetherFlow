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
                            s.asset_studio_ui.depth_review = None;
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
                                s.asset_studio_ui.depth_review = None;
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

    fn pick_depth_candidate(&mut self, shown: Preview, cx: &mut Context<Self>) {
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
        let ticket = Arc::new(());
        self.asset_studio_ui.picker = Some(ticket.clone());
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose one depth PNG".into()),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let paths = request.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .asset_studio_ui
                    .picker
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &ticket))
                {
                    return;
                }
                s.asset_studio_ui.picker = None;
                if !s.depth_card_matches(&root, &pid, &draft, Some(&shown)) {
                    cx.notify();
                    return;
                }
                match paths {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        s.import_depth_candidate(root, pid, draft, shown, items.remove(0), cx);
                    }
                    Ok(Ok(None)) => (),
                    Ok(Ok(Some(_))) => s.status = Some("Choose exactly one depth PNG.".into()),
                    _ => s.status = Some("Cannot open the local depth chooser.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_depth_candidate(
        &mut self,
        root: PathBuf,
        pid: String,
        expected: Draft,
        shown: Preview,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.import_busy = true;
        self.status = Some("Checking the selected depth PNG…".into());
        cx.notify();
        let original = (root.clone(), pid.clone(), expected.clone(), shown.clone());
        let task = cx.background_executor().spawn(async move {
            asset_studio_jobs::catalog::image_roles::depth_candidate::import(
                &root, &pid, &expected, &shown, &path,
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.depth_card_matches(&original.0, &original.1, &original.2, Some(&original.3)) {
                    match result {
                        Ok((saved, preview, added)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.depth_request_preview = Some(preview);
                            s.asset_studio_ui.depth_review = None;
                            s.status = Some(if added {
                                "Depth map imported. Pending human review."
                            } else {
                                "This depth PNG is already imported for this pair. Nothing added."
                            }.into());
                        }
                        Err(why) => s.status = Some(format!("Depth PNG not imported. {why}")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn depth_card_matches(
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
            && self.asset_studio_ui.image_prompt_editor.is_none()
            && self.asset_studio_ui.new_job.is_none()
    }

    fn studio_depth_import_row(&self, preview: &Preview, cx: &mut Context<Self>) -> Div {
        let import = preview.clone();
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(button(
                "studio-import-depth-png",
                "Import depth PNG",
                false,
                cx,
                move |s, cx| s.pick_depth_candidate(import.clone(), cx),
            ))
            .child(small("Or drop one local PNG here. Import is not approval."))
            .child(small(match &preview.pending_name {
                Some(name) => {
                    format!("Pending human review: {} · {name}", preview.pending_count)
                }
                None => "No pending depth map for this pair.".into(),
            }));
        let (Some(draft), Some(project)) = (self.asset_studio_ui.selected.clone(), &self.project)
        else {
            return row;
        };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let shown = preview.clone();
        div().child(row.id("studio-depth-drop").on_drop(cx.listener(
            move |s, paths: &gpui::ExternalPaths, _, cx| {
                cx.stop_propagation();
                if s.import_busy
                    || s.chat.busy()
                    || s.asset_studio_ui.picker.is_some()
                    || !s.depth_card_matches(&root, &pid, &draft, Some(&shown))
                {
                    return;
                }
                let [path] = paths.paths() else {
                    s.status = Some("Drop exactly one depth PNG for this view.".into());
                    cx.notify();
                    return;
                };
                s.import_depth_candidate(
                    root.clone(),
                    pid.clone(),
                    draft.clone(),
                    shown.clone(),
                    path.clone(),
                    cx,
                );
            },
        )))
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
                                s.asset_studio_ui.depth_review = None;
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
            .child(self.studio_depth_import_row(preview, cx))
            .when(preview.earlier_pending_count > 0, |view| {
                view.child(small(format!(
                    "Earlier color inputs: {} pending retained",
                    preview.earlier_pending_count
                )))
            })
            .child(self.studio_depth_review_panel(preview, cx))
            .child(div().min_w_0().child(preview.text.clone()))
    }
}
