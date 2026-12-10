use super::*;
use asset_studio_jobs::catalog::image_roles::shared_sheet as backend;
use gpui::ObjectFit;

pub(super) struct Snapshot {
    draft: Draft,
    view: backend::View,
    thumbnail: Option<Arc<RenderImage>>,
}

fn current(s: &Studio, root: &std::path::Path, pid: &str, shown: &Draft) -> bool {
    s.page == Page::Assets
        && s.asset_studio_ui.open
        && s.project
            .as_ref()
            .is_some_and(|p| p.root == root && p.info.id == pid)
        && shown.stage == Stage::Images
        && s.asset_studio_ui.selected.as_ref() == Some(shown)
        && s.asset_studio_ui.image_request_preview.is_none()
        && s.asset_studio_ui.depth_request_preview.is_none()
        && s.asset_studio_ui.image_prompt_editor.is_none()
        && s.asset_studio_ui.new_job.is_none()
}

impl Studio {
    fn check_shared_sheet(&mut self, shown: Draft, build: bool, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !current(self, &root, &pid, &shown)
            || !backend::applicable(&shown)
        {
            return;
        }
        let work = (root.clone(), pid.clone(), shown.clone());
        self.import_busy = true;
        self.asset_studio_ui.shared_sheet = None;
        self.status = Some(
            if build {
                "Preparing the local shared prop sheet…"
            } else {
                "Checking the pending shared sheet…"
            }
            .into(),
        );
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if build {
                backend::build(&work.0, &work.1, &work.2)
            } else {
                let view = backend::open(&work.0, &work.1, &work.2)?;
                Ok((work.2, view, false))
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if current(s, &root, &pid, &shown) {
                    match result {
                        Ok((saved, mut view, created)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved.clone());
                            if build {
                                s.status = Some(
                                    if created {
                                        "Local sheet prepared. Pending human review."
                                    } else {
                                        "This sheet is already pending. Nothing added."
                                    }
                                    .into(),
                                );
                            }
                            let thumbnail = view.current.as_mut().map(|pending| {
                                let mut pixels = std::mem::take(&mut pending.pixels);
                                for px in pixels.pixels_mut() {
                                    px.0.swap(0, 2);
                                }
                                Arc::new(RenderImage::new([image::Frame::new(pixels)]))
                            });
                            s.asset_studio_ui.shared_sheet = Some(Snapshot {
                                draft: saved,
                                view,
                                thumbnail,
                            });
                        }
                        Err(why) => s.status = Some(format!("Shared sheet unavailable: {why}")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_shared_sheet(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        if !backend::applicable(draft) {
            return div();
        }
        let (shown, inspect) = (draft.clone(), draft.clone());
        let mut section = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(button(
                    "studio-build-sheet",
                    "Prepare shared prop sheet",
                    false,
                    cx,
                    move |s, cx| s.check_shared_sheet(shown.clone(), true, cx),
                ))
                .child(button(
                    "studio-view-sheet",
                    "View pending sheet",
                    false,
                    cx,
                    move |s, cx| s.check_shared_sheet(inspect.clone(), false, cx),
                )),
        );
        let Some(s) = self
            .asset_studio_ui
            .shared_sheet
            .as_ref()
            .filter(|s| &s.draft == draft)
        else {
            return section;
        };
        if let Some(why) = &s.view.blocked {
            section = section.child(small(why.clone()));
        }
        if let Some(sheet) = &s.view.current {
            section = section.child(small(format!(
                "Pending shared prop sheet · 2048 × 2048 · {} verified input(s).",
                sheet.inputs
            )));
            if let Some(image) = &s.thumbnail {
                section = section.child(
                    img(image.clone())
                        .w(px(272.))
                        .h(px(272.))
                        .object_fit(ObjectFit::Contain),
                );
            }
        } else {
            section = section.child(small("No verified pending sheet for these inputs."));
        }
        if s.view.earlier > 0 {
            section = section.child(small(format!(
                "Earlier input sheets retained: {}",
                s.view.earlier
            )));
        }
        section
    }
}
