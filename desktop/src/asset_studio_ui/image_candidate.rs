use super::*;
use asset_studio_jobs::catalog::image_roles::candidate;
use gpui::{ExternalPaths, ObjectFit};

struct PreviewImage {
    key: candidate::Key,
    name: String,
    dimensions: (u32, u32),
    image: Arc<RenderImage>,
    inherited: bool,
}

impl From<candidate::Present> for PreviewImage {
    fn from(p: candidate::Present) -> Self {
        let mut pixels = p.pixels;
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Self {
            key: p.key,
            name: p.name,
            dimensions: p.dimensions,
            image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
            inherited: p.inherited,
        }
    }
}

impl PreviewImage {
    fn render(&self, label: &str) -> Div {
        let (width, height) = self.dimensions;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(small(format!(
                "{label} · {} · {width} × {height}",
                self.name
            )))
            .child(
                img(self.image.clone())
                    .w(px(300.))
                    .h(px(190.))
                    .object_fit(ObjectFit::Contain),
            )
    }
}

pub(super) struct Card {
    count: usize,
    stale: usize,
    latest: Option<PreviewImage>,
    issue: Option<String>,
    accepted: Option<PreviewImage>,
    accepted_issue: Option<String>,
    rejected: usize,
}

impl From<candidate::Card> for Card {
    fn from(value: candidate::Card) -> Self {
        Self {
            count: value.count,
            stale: value.stale,
            latest: value.latest.map(Into::into),
            issue: value.issue,
            accepted: value.accepted.map(Into::into),
            accepted_issue: value.accepted_issue,
            rejected: value.rejected,
        }
    }
}

impl Studio {
    fn pick_color_candidate(&mut self, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || !self.asset_studio_ui.open
            || self.asset_studio_ui.picker.is_some()
        {
            return;
        }
        let (Some(draft), Some(preview), Some(project)) = (
            self.asset_studio_ui.selected.clone(),
            self.asset_studio_ui.image_request_preview.clone(),
            &self.project,
        ) else {
            return;
        };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let ticket = Arc::new(());
        self.asset_studio_ui.picker = Some(ticket.clone());
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose one color candidate image".into()),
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
                if !s.color_card_matches(&root, &pid, &draft, &preview) {
                    cx.notify();
                    return;
                }
                match paths {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        s.import_color_candidate(root, pid, draft, preview, items.remove(0), cx);
                    }
                    Ok(Ok(None)) => (),
                    Ok(Ok(Some(_))) => {
                        s.status = Some("Choose exactly one image for this view.".into())
                    }
                    _ => s.status = Some("Cannot open the local image chooser.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn color_card_matches(
        &self,
        root: &std::path::Path,
        pid: &str,
        draft: &Draft,
        preview: &image_request::Preview,
    ) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == root && p.info.id == pid)
            && self.asset_studio_ui.selected.as_ref() == Some(draft)
            && self.asset_studio_ui.image_request_preview.as_ref() == Some(preview)
            && self.asset_studio_ui.image_prompt_editor.is_none()
    }

    fn import_color_candidate(
        &mut self,
        root: PathBuf,
        pid: String,
        draft: Draft,
        preview: image_request::Preview,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.import_busy = true;
        self.status = Some("Checking the selected local image…".into());
        cx.notify();
        let scope = (root.clone(), pid.clone(), draft.clone(), preview.clone());
        let task = cx.background_executor().spawn(async move {
            candidate::import(&root, &pid, &draft, &preview, &path)
                .map(|result| (result.draft, Card::from(result.card), result.added))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ =
                entity.update(cx, |s, cx| {
                    s.import_busy = false;
                    if s.color_card_matches(&scope.0, &scope.1, &scope.2, &scope.3) {
                        match result {
                            Ok((saved, card, added)) => {
                                if let Some(row) =
                                    s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                                {
                                    *row = saved.clone();
                                }
                                s.asset_studio_ui.selected = Some(saved);
                                s.asset_studio_ui.image_candidate_card = Some(card);
                                s.status = Some(if added {
                                "Image imported. Pending human review."
                            } else {
                                "These bytes are already imported for this view. Nothing added."
                            }.into());
                            }
                            Err(error) => s.status = Some(error),
                        }
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    fn review_color_candidate(
        &mut self,
        key: &candidate::Key,
        decision: asset_studio_jobs::catalog::Decision,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self
                .asset_studio_ui
                .image_candidate_card
                .as_ref()
                .and_then(|card| card.latest.as_ref())
                .is_some_and(|p| &p.key == key)
        {
            return;
        }
        let (Some(draft), Some(preview), Some(project)) = (
            self.asset_studio_ui.selected.clone(),
            self.asset_studio_ui.image_request_preview.clone(),
            &self.project,
        ) else {
            return;
        };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        if !self.color_card_matches(&root, &pid, &draft, &preview) {
            return;
        }
        self.import_busy = true;
        self.status = Some("Checking the shown candidate before saving the decision…".into());
        cx.notify();
        let scope = (root.clone(), pid.clone(), draft.clone(), preview.clone());
        let key = key.clone();
        let task = cx.background_executor().spawn(async move {
            candidate::review_pending(&root, &pid, &draft, &preview, &key, decision)
                .map(|(draft, card)| (draft, Card::from(card)))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.color_card_matches(&scope.0, &scope.1, &scope.2, &scope.3) {
                    match result {
                        Ok((saved, card)) => {
                            if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id) {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.image_candidate_card = Some(card);
                            s.status = Some(match decision {
                                asset_studio_jobs::catalog::Decision::Accept => "Shown image accepted for this view.",
                                asset_studio_jobs::catalog::Decision::Reject => "Shown image returned for changes. The accepted image, if any, is unchanged.",
                            }.into());
                        }
                        Err(error) => {
                            // The old preview is no longer actionable; reopen to recheck it.
                            s.asset_studio_ui.image_candidate_card = None;
                            s.status = Some(error);
                        }
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_color_candidate(&self, cx: &mut Context<Self>) -> Div {
        let mut section = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(button(
                    "studio-color-choose",
                    "Choose image",
                    true,
                    cx,
                    |s, cx| s.pick_color_candidate(cx),
                ))
                .child(small(
                    "Or drop one local PNG, JPEG or WebP here. Import is not approval.",
                )),
        );
        let Some(card) = &self.asset_studio_ui.image_candidate_card else {
            return section;
        };
        if card.count == 0 {
            section = section.child(small("No pending image for this view."));
        } else {
            section = section.child(small(format!("Pending human review: {}", card.count)));
        }
        if card.stale > 0 {
            section = section.child(small(format!(
                "Earlier input context: {} retained",
                card.stale
            )));
        }
        if card.rejected > 0 {
            section = section.child(small(format!(
                "Returned for changes: {} retained",
                card.rejected
            )));
        }
        let mut views = div().flex().flex_wrap().gap_4();
        if let Some(pending) = &card.latest {
            let accept = pending.key.clone();
            let reject = pending.key.clone();
            let controls =
                !self.import_busy && !self.chat.busy() && self.asset_studio_ui.picker.is_none();
            let mut shown = pending.render("Pending candidate");
            if controls {
                shown = shown.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            SharedString::from(format!("studio-color-accept-{}", accept.id())),
                            "Accept image",
                            true,
                            cx,
                            move |s, cx| {
                                s.review_color_candidate(
                                    &accept,
                                    asset_studio_jobs::catalog::Decision::Accept,
                                    cx,
                                )
                            },
                        ))
                        .child(button(
                            SharedString::from(format!("studio-color-reject-{}", reject.id())),
                            "Request changes",
                            false,
                            cx,
                            move |s, cx| {
                                s.review_color_candidate(
                                    &reject,
                                    asset_studio_jobs::catalog::Decision::Reject,
                                    cx,
                                )
                            },
                        )),
                );
            }
            views = views.child(shown);
        }
        if let Some(accepted) = &card.accepted {
            views = views.child(accepted.render(if accepted.inherited {
                "Accepted by inheritance"
            } else {
                "Current accepted"
            }));
        }
        section = section.child(views);
        if let Some(error) = &card.issue {
            section = section.child(small(format!("Candidate preview unavailable: {error}")));
        }
        if let Some(error) = &card.accepted_issue {
            section = section.child(small(format!(
                "No verified current accepted image: {error}"
            )));
        } else if card.accepted.is_none() {
            section = section.child(small("No accepted image for this view."));
        }
        let (Some(draft), Some(preview), Some(project)) = (
            self.asset_studio_ui.selected.clone(),
            self.asset_studio_ui.image_request_preview.clone(),
            &self.project,
        ) else {
            return section;
        };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        div().child(section.id("studio-color-drop").on_drop(cx.listener(
            move |s, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                if s.import_busy
                    || s.chat.busy()
                    || s.asset_studio_ui.picker.is_some()
                    || s.asset_studio_ui.image_candidate_card.is_none()
                    || !s.color_card_matches(&root, &pid, &draft, &preview)
                {
                    return;
                }
                let [path] = paths.paths() else {
                    s.status = Some("Drop exactly one image for this view.".into());
                    cx.notify();
                    return;
                };
                s.import_color_candidate(
                    root.clone(),
                    pid.clone(),
                    draft.clone(),
                    preview.clone(),
                    path.clone(),
                    cx,
                );
            },
        )))
    }
}
