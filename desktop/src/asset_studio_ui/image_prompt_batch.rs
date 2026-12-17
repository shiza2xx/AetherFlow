//! Checked local preview and explicit clipboard use. No sending or generation.
use super::*;
use asset_studio_jobs::catalog::image_roles::prompt_batch::{self, CheckedPage, Status};

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    root: PathBuf,
    project: String,
    job: String,
}

pub(super) struct Panel {
    owner: Owner,
    session: Arc<()>,
    checked: Option<Arc<CheckedPage>>,
    checking: bool,
    note: Option<String>,
}

enum Action {
    Prepare(usize),
    Copy(Arc<CheckedPage>),
}

impl Studio {
    fn prompt_batch_scope(&self, owner: &Owner) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && self.catalog_root.as_ref() == Some(&owner.root)
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == owner.root && p.info.id == owner.project)
            && self.asset_studio_ui.selected.as_ref().is_some_and(|draft| {
                draft.id == owner.job
                    && draft.stage == Stage::Images
                    && draft.image_generation_mode == ImageMode::Manual
            })
            && self.asset_studio_ui.new_job.is_none()
            && self.entry.is_none()
            && self.asset_studio_ui.image_request_preview.is_none()
            && self.asset_studio_ui.depth_request_preview.is_none()
            && self.asset_studio_ui.image_prompt_editor.is_none()
            && self.asset_studio_ui.image_review_queue.is_none()
    }

    fn open_image_prompt_batch(&mut self, shown: &Draft, cx: &mut Context<Self>) {
        let Some(p) = &self.project else { return };
        let owner = Owner {
            root: p.root.clone(),
            project: p.info.id.clone(),
            job: shown.id.clone(),
        };
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.image_prompt_batch_verify.is_some()
            || !self.prompt_batch_scope(&owner)
            || self.asset_studio_ui.selected.as_ref() != Some(shown)
            || self.asset_studio_ui.image_prompt_batch.is_some()
        {
            return;
        }
        let session = Arc::new(());
        self.asset_studio_ui.image_prompt_batch = Some(Panel {
            owner,
            session: session.clone(),
            checked: None,
            checking: false,
            note: None,
        });
        self.check_image_prompt_batch(session, Action::Prepare(0), cx);
    }

    fn check_image_prompt_batch(
        &mut self,
        session: Arc<()>,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.asset_studio_ui.image_prompt_batch.as_ref() else {
            return;
        };
        if !Arc::ptr_eq(&panel.session, &session)
            || panel.checking
            || self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.image_prompt_batch_verify.is_some()
            || !self.prompt_batch_scope(&panel.owner)
        {
            return;
        }
        let (index, previous) = match action {
            Action::Prepare(index) => (index, None),
            Action::Copy(shown) => {
                if shown.page.text.is_none()
                    || self.asset_studio_ui.selected.as_ref() != Some(&shown.draft)
                    || !panel
                        .checked
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(p, &shown))
                {
                    return;
                }
                (shown.page.index, Some(shown))
            }
        };
        let owner = panel.owner.clone();
        let token = Arc::new(());
        self.image_prompt_batch_verify = Some(token.clone());
        let Some(panel) = self.asset_studio_ui.image_prompt_batch.as_mut() else {
            return;
        };
        panel.checking = true;
        panel.note = None;
        cx.notify();
        let verify = owner.clone();
        let shown = previous.clone();
        let worker = cx.background_executor().spawn(async move {
            if let Some(shown) = &shown {
                shown.recheck(&verify.root, &verify.project)?;
            }
            let checked = prompt_batch::prepare(&verify.root, &verify.project, &verify.job, index)?;
            if shown
                .as_ref()
                .is_some_and(|shown| shown.draft != checked.draft || shown.page != checked.page)
            {
                return Err(prompt_batch::COPY_CHANGED.into());
            }
            Ok::<_, String>(checked)
        });
        cx.spawn(async move |entity, cx| {
            let result = worker.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .image_prompt_batch_verify
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &token))
                {
                    return;
                }
                s.image_prompt_batch_verify = None;
                if !s
                    .asset_studio_ui
                    .image_prompt_batch
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(&p.session, &session))
                {
                    return;
                }
                if !s.prompt_batch_scope(&owner)
                    || s.import_busy
                    || s.chat.busy()
                    || s.asset_studio_ui.picker.is_some()
                    || previous.as_ref().is_some_and(|shown| {
                        s.asset_studio_ui.selected.as_ref() != Some(&shown.draft)
                    })
                {
                    s.asset_studio_ui.image_prompt_batch = None;
                    cx.notify();
                    return;
                }
                let result = result.and_then(|checked| {
                    checked.recheck(&owner.root, &owner.project)?;
                    Ok(checked)
                });
                if let Ok(checked) = &result
                    && previous.is_none()
                    && s.asset_studio_ui.selected.as_ref() != Some(&checked.draft)
                {
                    if let Some(row) = s
                        .asset_studio_ui
                        .rows
                        .iter_mut()
                        .find(|r| r.id == owner.job)
                    {
                        *row = checked.draft.clone();
                    }
                    s.asset_studio_ui.selected = Some(checked.draft.clone());
                    s.asset_studio_ui.image_readiness = None;
                    s.asset_studio_ui.shared_sheet = None;
                }
                let Some(panel) = s.asset_studio_ui.image_prompt_batch.as_mut() else {
                    return;
                };
                panel.checking = false;
                match (result, previous.is_some()) {
                    (Ok(checked), false) => panel.checked = Some(Arc::new(checked)),
                    (Ok(mut checked), true) => {
                        if let Some(text) = checked.page.text.take() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            panel.note =
                                Some("Prompt-writing request copied. Nothing sent.".into());
                        } else {
                            panel.checked = None;
                            panel.note =
                                Some("This page has no eligible request. Nothing copied.".into());
                        }
                    }
                    (Err(error), copy) => {
                        panel.checked = None;
                        panel.note = Some(if copy {
                            format!("{error} Nothing copied.")
                        } else {
                            error
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_image_prompt_batch_button(
        &self,
        draft: &Draft,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shown = draft.clone();
        button(
            "studio-prepare-image-prompts",
            "Prepare image prompts",
            false,
            cx,
            move |s, cx| s.open_image_prompt_batch(&shown, cx),
        )
    }

    pub(super) fn studio_image_prompt_batch(
        &self,
        panel: &Panel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let session = panel.session.clone();
        let refresh = panel.session.clone();
        let frame = div()
            .id("studio-image-prompts-preview")
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Manual image prompt writing"))
            .child(small("03  IMAGES · PREPARE TEXT ONLY"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "studio-image-prompts-close",
                        "Back to Images",
                        false,
                        cx,
                        move |s, cx| {
                            if s.asset_studio_ui
                                .image_prompt_batch
                                .as_ref()
                                .is_some_and(|p| Arc::ptr_eq(&p.session, &session))
                            {
                                s.asset_studio_ui.image_prompt_batch = None;
                                s.refresh_studio_manual_images(cx);
                                cx.notify();
                            }
                        },
                    ))
                    .children((!panel.checking).then(|| {
                        button(
                            "studio-image-prompts-refresh",
                            "Refresh from first page",
                            false,
                            cx,
                            move |s, cx| {
                                s.check_image_prompt_batch(refresh.clone(), Action::Prepare(0), cx)
                            },
                        )
                    })),
            )
            .children(panel.note.as_ref().map(|note| small(note.clone())));
        if panel.checking {
            return frame.child(small(
                "Checking the exact current prompt roles and references…",
            ));
        }
        let Some(checked) = &panel.checked else {
            return frame;
        };
        let page = &checked.page;
        let eligible = page.slots.iter().filter(|row| row.status.ready()).count();
        let saved = page
            .slots
            .iter()
            .filter(|row| row.status == Status::Current)
            .count();
        let waiting = page
            .slots
            .iter()
            .filter(|row| row.status == Status::Waiting)
            .count();
        let (prev, next, copy) = (
            panel.session.clone(),
            panel.session.clone(),
            panel.session.clone(),
        );
        let (index, pages) = (page.index, page.pages);
        let copy_page = checked.clone();
        frame
            .child(small(format!("{} · Page {} / {} · {} required roles", checked.draft.name, index+1, pages, page.total_roles)))
            .child(small(format!("This page: {eligible} ready · {saved} already saved · {waiting} waiting")))
            .child(div().flex().flex_wrap().gap_2()
                .children((index > 0).then(|| button(
                    "studio-image-prompts-prev", "Previous page", false, cx,
                    move |s, cx| s.check_image_prompt_batch(prev.clone(), Action::Prepare(index.saturating_sub(1)), cx),
                )))
                .children((index + 1 < pages).then(|| button(
                    "studio-image-prompts-next", "Next page", false, cx,
                    move |s, cx| s.check_image_prompt_batch(next.clone(), Action::Prepare(index+1), cx),
                )))
                .children(page.text.is_some().then(|| button(
                    "studio-copy-image-prompts", "Copy prompt-writing request", true, cx,
                    move |s, cx| s.check_image_prompt_batch(copy.clone(), Action::Copy(copy_page.clone()), cx),
                ))))
            .child(div().id("studio-image-prompts-request-text").child(small(
                "Copy includes only ready roles on this page and their checked local references. It does not send anything, start Codex, generate images or save prompts.",
            )))
            .children(page.notice.map(small))
            .children(page.slots.iter().map(|row| {
                div().id(SharedString::from(format!("studio-image-prompts-slot-{}-{}", row.item, row.role)))
                    .flex().flex_col().gap_1()
                    .child(small(format!("{} · {} · {}", row.name, row.role, row.item)))
                    .child(small(match row.status {
                        Status::Empty => "Ready · No saved prompt.",
                        Status::Earlier => "Ready · Earlier prompt retained in history when replaced.",
                        Status::Current => "Already saved for these inputs.",
                        Status::Waiting => row.reason.unwrap_or("Waiting for verified inputs."),
                    }))
            }))
    }
}
