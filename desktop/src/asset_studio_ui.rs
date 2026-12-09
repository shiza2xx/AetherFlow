//! Open saved Asset Studio production drafts without changing Assets Review.
use crate::{
    Page, Studio,
    asset_studio_jobs::{self, Draft, Mode},
    button, panel, small, title,
};
use gpui::{Context, Div, PathPromptOptions, SharedString, div, img, prelude::*, px};

#[derive(Default)]
pub(crate) struct Ui {
    pub open: bool,
    rows: Vec<Draft>,
    selected: Option<Draft>,
    error: Option<String>,
    choosing: bool,
    pasted_for: Option<Draft>,
}

impl Studio {
    pub(crate) fn open_asset_studio(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(project) = &self.project else {
            self.status = Some("Open a project before using Asset Studio.".into());
            cx.notify();
            return;
        };
        match asset_studio_jobs::open_drafts(&project.root, &project.info.id) {
            Ok(rows) => {
                self.asset_studio_ui = Ui {
                    open: true,
                    rows,
                    ..Default::default()
                };
                self.entry = None;
                self.status = None;
            }
            Err(error) => self.status = Some(error),
        }
        cx.notify();
    }

    fn select_studio_draft(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.asset_studio_ui.choosing || self.import_busy {
            return;
        }
        self.entry = None;
        self.asset_studio_ui.pasted_for = None;
        let Some(project) = &self.project else { return };
        let result =
            asset_studio_jobs::open_drafts(&project.root, &project.info.id).and_then(|rows| {
                let draft = rows
                    .iter()
                    .find(|r| r.id == id)
                    .cloned()
                    .ok_or("The saved Asset Studio draft is no longer available.")?;
                if let Some(source) = &draft.source {
                    source.verify(&project.root, id)?;
                }
                Ok((rows, draft))
            });
        self.asset_studio_ui.error = match result {
            Ok((rows, draft)) => {
                self.asset_studio_ui.rows = rows;
                self.asset_studio_ui.selected = Some(draft);
                None
            }
            Err(error) => {
                self.asset_studio_ui.selected = None;
                Some(error)
            }
        };
        cx.notify();
    }

    fn pick_studio_source(&mut self, cx: &mut Context<Self>) {
        if self.asset_studio_ui.choosing || self.import_busy || self.chat.busy() {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        self.asset_studio_ui.choosing = true;
        self.asset_studio_ui.error = None;
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an Asset Studio reference image".into()),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let paths = request.await;
            let _ = entity.update(cx, |s, cx| {
                s.asset_studio_ui.choosing = false;
                if !s.asset_studio_ui.open
                    || s.page != Page::Assets
                    || !s
                        .project
                        .as_ref()
                        .is_some_and(|p| p.root == root && p.info.id == pid)
                    || s.asset_studio_ui.selected.as_ref() != Some(&expected)
                {
                    cx.notify();
                    return;
                }
                match paths {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        s.save_studio_source(items.remove(0), cx);
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.asset_studio_ui.error =
                            Some("Cannot open the file picker. Use Paste path instead.".into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_studio_source_path(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        if let Some(expected) = self.asset_studio_ui.pasted_for.take()
            && self.asset_studio_ui.selected.as_ref() == Some(&expected)
        {
            self.save_studio_source(path, cx);
        }
    }

    fn save_studio_source(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || !self.asset_studio_ui.open || self.page != Page::Assets {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        let origin = root.clone();
        let project_id = pid.clone();
        self.import_busy = true;
        self.asset_studio_ui.error = None;
        self.status = Some("Checking and saving the reference image…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            asset_studio_jobs::attach_local_source(&root, &pid, &expected, &path)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if !s
                    .project
                    .as_ref()
                    .is_some_and(|p| p.root == origin && p.info.id == project_id)
                {
                    cx.notify();
                    return;
                }
                s.status = None;
                match result {
                    Ok(saved) => {
                        for row in &mut s.asset_studio_ui.rows {
                            if row.id == saved.id {
                                *row = saved.clone();
                            }
                        }
                        if s.asset_studio_ui
                            .selected
                            .as_ref()
                            .is_some_and(|d| d.id == saved.id)
                        {
                            s.asset_studio_ui.selected = Some(saved);
                        }
                    }
                    Err(error) => s.asset_studio_ui.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn asset_studio_page(&self, cx: &mut Context<Self>) -> Div {
        let back = button("asset-studio-back", "Back to Assets", false, cx, |s, cx| {
            if s.asset_studio_ui.choosing || s.import_busy {
                return;
            }
            s.asset_studio_ui = Ui::default();
            s.entry = None;
            cx.notify();
        })
        .into_any_element();
        let mut list = div()
            .id("asset-studio-drafts")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(272.))
            .max_h_full()
            .overflow_y_scroll();
        for row in &self.asset_studio_ui.rows {
            let id = row.id.clone();
            let mode = match row.mode {
                Mode::Composite => "Composite",
                Mode::PropSet => "Prop Set",
            };
            list = list.child(button(
                SharedString::from(format!("studio-job-{id}")),
                SharedString::from(format!("{mode} · {}", row.name)),
                self.asset_studio_ui
                    .selected
                    .as_ref()
                    .is_some_and(|d| d.id == id),
                cx,
                move |s, cx| s.select_studio_draft(&id, cx),
            ));
        }
        if self.asset_studio_ui.rows.is_empty() {
            list = list.child(small("No saved production drafts."));
        }
        let mut detail = div()
            .id("asset-studio-source")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .max_h_full()
            .overflow_y_scroll()
            .gap_2();
        if let Some(draft) = &self.asset_studio_ui.selected {
            detail = detail
                .child(title(draft.name.clone()))
                .child(small("01  SOURCE"))
                .child(div().child(draft.target.clone()));
            if let (Some(project), Some(source)) = (&self.project, &draft.source) {
                detail = detail
                    .child(
                        img(source.preview(&project.root, &draft.id))
                            .w(px(420.))
                            .h(px(230.))
                            .max_w_full()
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .child(small(format!("Saved reference: {}", source.image.name)));
            } else {
                detail = detail.child(small("No source attached."));
            }
            let label = if self.asset_studio_ui.choosing {
                "Choosing image…"
            } else if self.import_busy {
                "Saving image…"
            } else if draft.source.is_some() {
                "Replace reference…"
            } else {
                "Choose reference…"
            };
            detail = detail
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(button("studio-pick-source", label, false, cx, |s, cx| {
                            s.pick_studio_source(cx);
                        }))
                        .child(button(
                            "studio-paste-source",
                            "Paste path",
                            false,
                            cx,
                            |s, cx| {
                                if !s.asset_studio_ui.choosing && !s.import_busy {
                                    s.asset_studio_ui.pasted_for =
                                        s.asset_studio_ui.selected.clone();
                                    s.show_path(crate::PathAction::AssetStudioSource, cx);
                                }
                            },
                        )),
                )
                .child(small(
                    "Saving a reference does not advance this draft to Composition.",
                ));
        } else {
            detail = detail.child(small("Choose a saved draft to open its source."));
        }
        if let Some(err) = &self.asset_studio_ui.error {
            detail = detail.child(small(err.clone()));
        }
        panel()
            .size_full()
            .p_3()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_center()
                    .child(back)
                    .child(title("Asset Studio")),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(list)
                    .child(detail),
            )
    }
}
