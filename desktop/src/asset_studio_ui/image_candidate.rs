use super::*;
use asset_studio_jobs::catalog::image_roles::candidate;
use gpui::ObjectFit;

pub(super) struct Card {
    count: usize,
    stale: usize,
    latest: Option<(String, (u32, u32), Arc<RenderImage>)>,
    issue: Option<String>,
}

impl From<candidate::Card> for Card {
    fn from(value: candidate::Card) -> Self {
        Self {
            count: value.count,
            stale: value.stale,
            latest: value.latest.map(|present| {
                let mut pixels = present.pixels;
                for pixel in pixels.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                (
                    present.name,
                    present.dimensions,
                    Arc::new(RenderImage::new([image::Frame::new(pixels)])),
                )
            }),
            issue: value.issue,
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
                    "One local PNG, JPEG or WebP. Saving is not approval.",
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
        if let Some((name, (width, height), image)) = &card.latest {
            section = section
                .child(small(format!("Latest · {name} · {width} × {height}")))
                .child(
                    img(image.clone())
                        .w(px(340.))
                        .h(px(210.))
                        .object_fit(ObjectFit::Contain),
                );
        }
        if let Some(error) = &card.issue {
            section = section.child(small(format!("Candidate preview unavailable: {error}")));
        }
        section
    }
}
