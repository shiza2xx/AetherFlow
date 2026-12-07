use crate::{
    Page, PathAction, Studio, button, panel,
    prop_batches::{self, Batch, Member},
    small, title,
};
use gpui::{Context, Div, SharedString, div, prelude::*, px};
use std::path::PathBuf;

#[derive(Default)]
pub struct Ui {
    pub open: bool,
    selected: Option<String>,
    page: usize,
    export: Option<(PathBuf, String, Batch)>,
}

impl Studio {
    fn active_prop_batch(&self) -> Option<&Batch> {
        self.prop_batch_ui
            .selected
            .as_deref()
            .and_then(|id| self.assets.prop_batches.iter().find(|b| b.id == id))
            .or_else(|| self.assets.prop_batches.last())
    }

    pub(crate) fn open_prop_batches(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if self.project.is_none() {
            self.status = Some("Open a native project first.".into());
        } else {
            self.prop_batch_ui.open = true;
            self.prop_batch_ui.page = 0;
            self.status = None;
        }
        cx.notify();
    }

    pub(crate) fn create_prop_batch(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        let Some(p) = &self.project else { return };
        match self.assets.new_prop_batch(&p.root, name) {
            Ok((assets, id)) => {
                self.assets = assets;
                self.prop_batch_ui.selected = Some(id);
                self.prop_batch_ui.page = 0;
                self.status = None;
            }
            Err(err) => self.status = Some(err),
        }
        cx.notify();
    }

    fn set_prop_batch_member(&mut self, batch: &Batch, member: Member, cx: &mut Context<Self>) {
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        if self.active_prop_batch() != Some(batch) {
            self.status = Some("The prop batch changed; choose the job again.".into());
            cx.notify();
            return;
        }
        let Some(p) = &self.project else { return };
        match self
            .assets
            .toggle_prop_batch_member(&p.root, &batch.id, member)
        {
            Ok(assets) => {
                self.assets = assets;
                self.status = None;
            }
            Err(err) => self.status = Some(err),
        }
        cx.notify();
    }

    fn choose_prop_batch_export(&mut self, expected: &Batch, cx: &mut Context<Self>) {
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
            || self.active_prop_batch() != Some(expected)
        {
            return;
        }
        let Some(p) = &self.project else { return };
        self.prop_batch_ui.export = Some((p.root.clone(), p.info.id.clone(), expected.clone()));
        self.show_path(PathAction::PropBatchExport, cx);
    }

    pub(crate) fn cancel_prop_batch_export(&mut self) {
        self.prop_batch_ui.export = None;
    }

    pub(crate) fn export_prop_batch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some((root, id, batch)) = self.prop_batch_ui.export.take() else {
            return;
        };
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
            || self.catalog_root.as_ref() != Some(&root)
            || self.active_prop_batch() != Some(&batch)
        {
            self.status = Some("The prop batch changed; choose it again before exporting.".into());
            cx.notify();
            return;
        }
        self.import_busy = true;
        self.status = Some("Verifying every pinned job before exporting the prop batch…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { prop_batches::export(&root, &id, &batch, &path) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |studio, cx| {
                studio.import_busy = false;
                studio.status = Some(match result {
                    Ok(dir) => format!("Prop batch exported to {}", dir.display()),
                    Err(err) => err,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn prop_batch_page(&self, cx: &mut Context<Self>) -> Div {
        let batch = self.active_prop_batch();
        let mut left = panel()
            .w(px(234.))
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .child(small("SAVED BATCHES"))
            .child(button(
                "new-prop-batch",
                "+ New batch",
                true,
                cx,
                |s, cx| {
                    if !s.import_busy && !s.chat.busy() {
                        s.show_path(PathAction::PropBatchName, cx);
                    }
                },
            ));
        for b in &self.assets.prop_batches {
            let id = b.id.clone();
            let name: String = b.name.chars().take(24).collect();
            left = left.child(button(
                SharedString::from(format!("choose-{id}")),
                format!("{name} · {}", b.members.len()),
                batch.is_some_and(|active| active.id == id),
                cx,
                move |s, cx| {
                    if !s.import_busy && !s.chat.busy() {
                        s.prop_batch_ui.selected = Some(id.clone());
                        s.prop_batch_ui.page = 0;
                        cx.notify();
                    }
                },
            ));
        }
        let mut body = panel().flex_1().min_w_0().min_h_0().p_3().gap_2();
        if let Some(b) = batch {
            body = body.child(title(b.name.clone())).child(small(format!(
                "{} / {} jobs · one job per prop",
                b.members.len(),
                prop_batches::MAX_MEMBERS
            )));
            for m in &b.members {
                let (name, reason) = if let Ok((card, job)) = m.resolve(&self.assets) {
                    let why = self.asset_reviews.get(&card.id).map_or_else(
                        || Some("Review unavailable.".to_owned()),
                        |review| {
                            crate::asset_jobs::check_baseline(review, &job.baseline_sha256).err()
                        },
                    );
                    (format!("{} · {} | {}", card.name, card.id, job.title), why)
                } else {
                    (
                        format!("{} · {}", m.asset_id, m.job_id),
                        Some("Saved job or card changed.".into()),
                    )
                };
                let expected = b.clone();
                let member = m.clone();
                body = body.child(
                    panel()
                        .p_2()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .child(small(name))
                                .child(button(
                                    SharedString::from(format!("remove-{}", m.asset_id)),
                                    "Remove",
                                    false,
                                    cx,
                                    move |s, cx| {
                                        s.set_prop_batch_member(&expected, member.clone(), cx)
                                    },
                                )),
                        )
                        .children(reason.map(small)),
                );
            }
            if b.members.len() >= 2 {
                let selected = b.clone();
                body = body.child(button(
                    "export-prop-batch",
                    "Export handoff batch",
                    true,
                    cx,
                    move |s, cx| {
                        s.choose_prop_batch_export(&selected, cx);
                    },
                ));
            } else {
                body = body.child(small("Choose at least two existing jobs to export."));
            }
            body = body.child(small("Independent inputs only. Place each response in its own mapped folder; return is manual."));
        } else {
            body = body.child(small(
                "Create a batch, then choose existing manual prop jobs.",
            ));
        }

        let mut right = panel()
            .w(px(348.))
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .child(small("ADD EXISTING MANUAL JOBS"));
        if let Some(b) = batch {
            let list: Vec<_> = self
                .assets
                .entries
                .iter()
                .filter(|a| a.kind == crate::assets_catalog::Kind::Prop)
                .flat_map(|a| a.prop_jobs.iter().map(move |j| (a, j)))
                .collect();
            const SIZE: usize = 7;
            let pages = list.len().div_ceil(SIZE).max(1);
            let page = self.prop_batch_ui.page.min(pages - 1);
            for (a, j) in list.iter().skip(page * SIZE).take(SIZE) {
                let member = Member::from_job(a, j);
                let chosen = b.members.contains(&member);
                let expected = b.clone();
                let name: String = a.name.chars().take(22).collect();
                right = right.child(
                    panel()
                        .p_1()
                        .gap_1()
                        .child(small(format!("{name} · {}", a.id)))
                        .child(button(
                            SharedString::from(format!("job-{}-{}", a.id, j.id)),
                            if chosen {
                                format!("✓ {}", j.title)
                            } else {
                                format!("+ {}", j.title)
                            },
                            chosen,
                            cx,
                            move |s, cx| s.set_prop_batch_member(&expected, member.clone(), cx),
                        )),
                );
            }
            if list.is_empty() {
                right = right.child(small("Start manual jobs on Prop cards first."));
            }
            if pages > 1 {
                right = right.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(button(
                            "prop-batch-page-prev",
                            "←",
                            false,
                            cx,
                            move |s, cx| {
                                s.prop_batch_ui.page = page.saturating_sub(1);
                                cx.notify();
                            },
                        ))
                        .child(small(format!("{} / {pages}", page + 1)))
                        .child(button(
                            "prop-batch-page-next",
                            "→",
                            false,
                            cx,
                            move |s, cx| {
                                s.prop_batch_ui.page = (page + 1).min(pages - 1);
                                cx.notify();
                            },
                        )),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .child(
                panel()
                    .p_3()
                    .gap_1()
                    .child(title("Manual prop batches"))
                    .child(button(
                        "close-prop-batches",
                        "← Assets",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.prop_batch_ui.open = false;
                                cx.notify();
                            }
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .gap_2()
                    .min_h_0()
                    .child(left.id("prop-batches-list").overflow_y_scroll())
                    .child(body.id("prop-batch-members").overflow_y_scroll())
                    .child(right.id("prop-batch-job-catalog").overflow_y_scroll()),
            )
    }
}
