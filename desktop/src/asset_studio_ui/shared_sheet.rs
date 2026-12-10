use super::*;
use asset_studio_jobs::catalog::{Decision, image_roles::shared_sheet as backend};
use gpui::ObjectFit;

pub(super) struct Snapshot {
    draft: Draft,
    view: backend::View,
    pending_image: Option<Arc<RenderImage>>,
    accepted_image: Option<Arc<RenderImage>>,
}

enum Action {
    Open,
    Build,
    Review(backend::Key, Decision),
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

fn to_image(sheet: &mut backend::SheetPreview) -> Arc<RenderImage> {
    let mut pixels = std::mem::take(&mut sheet.pixels);
    for px in pixels.pixels_mut() {
        px.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

fn picture(label: &str, sheet: &backend::SheetPreview, image: Option<&Arc<RenderImage>>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w(px(315.))
        .child(small(label.to_owned()))
        .child(
            small(format!(
                "Overview · 2048 × 2048 original · {} inputs",
                sheet.inputs
            ))
            .truncate(),
        )
        .child(small(sheet.tiles.join(" | ")).truncate())
        .when_some(image, |d, image| {
            d.child(
                img(image.clone())
                    .w(px(272.))
                    .h(px(272.))
                    .object_fit(ObjectFit::Contain),
            )
        })
}

impl Studio {
    fn check_shared_sheet(&mut self, shown: Draft, action: Action, cx: &mut Context<Self>) {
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
        if let Action::Review(key, _) = &action {
            let actual = self
                .asset_studio_ui
                .shared_sheet
                .as_ref()
                .filter(|s| s.draft == shown)
                .and_then(|s| s.view.pending.as_ref());
            if !actual.is_some_and(|sheet| &sheet.key == key) {
                return;
            }
        }
        let work = (root.clone(), pid.clone(), shown.clone());
        self.import_busy = true;
        self.asset_studio_ui.shared_sheet = None;
        self.status = Some(
            match &action {
                Action::Build => "Preparing the local shared prop sheet…",
                Action::Open => "Checking the shared sheet files…",
                Action::Review(..) => "Verifying the shown sheet and its exact Front inputs…",
            }
            .into(),
        );
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let (root, pid, shown) = work;
            match action {
                Action::Open => {
                    let view = backend::open(&root, &pid, &shown)?;
                    Ok::<_, String>((shown, view, None))
                }
                Action::Build => {
                    let (saved, view, created) = backend::build(&root, &pid, &shown)?;
                    Ok((
                        saved,
                        view,
                        Some(if created {
                            "Local sheet prepared. Pending human review."
                        } else {
                            "This sheet is already pending. Nothing added."
                        }),
                    ))
                }
                Action::Review(key, decision) => {
                    let (saved, view) =
                        backend::review_pending(&root, &pid, &shown, &key, decision)?;
                    Ok((
                        saved,
                        view,
                        Some(match decision {
                            Decision::Accept => "Shared prop sheet accepted.",
                            Decision::Reject => "Shared prop sheet returned for changes.",
                        }),
                    ))
                }
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if current(s, &root, &pid, &shown) {
                    match result {
                        Ok((saved, mut view, status)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved.clone());
                            s.status = status.map(str::to_owned);
                            let pending_image = view.pending.as_mut().map(to_image);
                            let accepted_image = view.accepted.as_mut().map(to_image);
                            s.asset_studio_ui.shared_sheet = Some(Snapshot {
                                draft: saved,
                                view,
                                pending_image,
                                accepted_image,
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
                    move |s, cx| s.check_shared_sheet(shown.clone(), Action::Build, cx),
                ))
                .child(button(
                    "studio-view-sheet",
                    "Review shared prop sheet",
                    false,
                    cx,
                    move |s, cx| s.check_shared_sheet(inspect.clone(), Action::Open, cx),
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
        for issue in &s.view.issues {
            section = section.child(small(issue.clone()));
        }
        if let Some(sheet) = &s.view.pending {
            let (yes, no) = (sheet.key.clone(), sheet.key.clone());
            let (d1, d2) = (draft.clone(), draft.clone());
            section = section.child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "studio-accept-sheet",
                        "Accept sheet",
                        true,
                        cx,
                        move |s, cx| {
                            s.check_shared_sheet(
                                d1.clone(),
                                Action::Review(yes.clone(), Decision::Accept),
                                cx,
                            );
                        },
                    ))
                    .child(button(
                        "studio-return-sheet",
                        "Return sheet for changes",
                        false,
                        cx,
                        move |s, cx| {
                            s.check_shared_sheet(
                                d2.clone(),
                                Action::Review(no.clone(), Decision::Reject),
                                cx,
                            );
                        },
                    )),
            );
        } else {
            section = section.child(small("No verified pending sheet for these inputs."));
        }
        section
            .when(s.view.earlier > 0, |p| {
                p.child(small(format!(
                    "Earlier sheets retained: {}",
                    s.view.earlier
                )))
            })
            .when(s.view.rejected > 0, |p| {
                p.child(small(format!(
                    "Returned sheets retained: {}",
                    s.view.rejected
                )))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .when_some(s.view.pending.as_ref(), |p, sheet| {
                        p.child(picture(
                            "Pending shared prop sheet",
                            sheet,
                            s.pending_image.as_ref(),
                        ))
                    })
                    .when_some(s.view.accepted.as_ref(), |p, sheet| {
                        p.child(picture(
                            "Current accepted sheet",
                            sheet,
                            s.accepted_image.as_ref(),
                        ))
                    }),
            )
    }
}
