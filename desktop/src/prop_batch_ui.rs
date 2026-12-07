use crate::{
    Page, PathAction, Studio, button, panel,
    prop_batches::{self, Batch, Member},
    prop_return_map::{self, Scan, State},
    small, title,
};
use gpui::{ClipboardItem, Context, Div, PathPromptOptions, SharedString, div, prelude::*, px};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct Ui {
    pub open: bool,
    selected: Option<String>,
    page: usize,
    export: Option<(PathBuf, String, Batch)>,
    scanning: Option<(PathBuf, String, Batch)>,
    result: Option<Arc<Scan>>,
    confirming: Option<usize>,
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
            self.prop_batch_ui.confirming = None;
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
                self.prop_batch_ui.result = None;
                self.prop_batch_ui.confirming = None;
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
                self.prop_batch_ui.result = None;
                self.prop_batch_ui.confirming = None;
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

    pub(crate) fn cancel_prop_batch_scan(&mut self) {
        self.prop_batch_ui.scanning = None;
    }

    fn choose_prop_batch_scan(&mut self, expected: &Batch, cx: &mut Context<Self>) {
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
            || self.active_prop_batch() != Some(expected)
        {
            return;
        }
        let Some(p) = &self.project else { return };
        self.prop_batch_ui.scanning = Some((p.root.clone(), p.info.id.clone(), expected.clone()));
        self.show_path(PathAction::PropBatchScan, cx);
    }

    pub(crate) fn browse_prop_return_folder(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.prop_batch_ui.scanning.clone() else {
            return;
        };
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the folder containing batch.json".into()),
        });
        cx.spawn(async move |entity, cx| {
            let paths = request.await;
            let _ = entity.update(cx, |s, cx| {
                if s.prop_batch_ui.scanning.as_ref() != Some(&pending)
                    || s.entry.as_ref().map(|e| e.action) != Some(PathAction::PropBatchScan)
                {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        s.entry = None;
                        s.scan_prop_batch(paths[0].clone(), cx);
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.status = Some(
                            "Could not open the folder picker. Paste the folder path instead."
                                .into(),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn scan_prop_batch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some((root, id, batch)) = self.prop_batch_ui.scanning.take() else {
            return;
        };
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
            || self.catalog_root.as_ref() != Some(&root)
            || self.active_prop_batch() != Some(&batch)
        {
            self.status = Some("The prop batch changed; choose it again before scanning.".into());
            cx.notify();
            return;
        }
        let scope = root.clone();
        let wanted = batch.clone();
        self.import_busy = true;
        self.prop_batch_ui.result = None;
        self.prop_batch_ui.confirming = None;
        self.status = Some("Checking the saved batch and its fixed return slots…".into());
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { prop_return_map::scan(&root, &id, &batch, &path) });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() == Some(&scope) && s.active_prop_batch() == Some(&wanted)
                {
                    match result {
                        Ok(scan) => {
                            s.prop_batch_ui.result = Some(Arc::new(scan));
                            s.status = Some("Return scan complete. Nothing was imported.".into());
                        }
                        Err(err) => s.status = Some(err),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_prop_return_job(&mut self, batch: &Batch, m: &Member, cx: &mut Context<Self>) {
        if self.page != Page::Assets
            || !self.prop_batch_ui.open
            || self.import_busy
            || self.chat.busy()
            || self.active_prop_batch() != Some(batch)
            || !batch.members.contains(m)
        {
            return;
        }
        let Ok((card, job)) = m.resolve(&self.assets) else {
            self.status = Some("The mapped job changed. Scan the batch again.".into());
            cx.notify();
            return;
        };
        let index = card
            .prop_jobs
            .iter()
            .position(|j| j.id == job.id)
            .unwrap_or(0);
        self.activate_asset(&m.asset_id, cx);
        if self.in_asset_scope() && self.assets.active.as_deref() == Some(&m.asset_id) {
            self.prop_batch_ui.open = false;
            self.asset_details_open = true;
            self.asset_batch_filter = None;
            self.asset_filter = None;
            self.asset_search.clear();
            self.asset_job_index = index;
            self.asset_job_open = true;
            self.status = Some(
                "Opened the mapped job. Use Return GLB to choose the reviewed file explicitly."
                    .into(),
            );
        }
        cx.notify();
    }

    fn can_submit_prop_row(&self, scan: &Arc<Scan>, index: usize) -> bool {
        self.page == Page::Assets
            && self.prop_batch_ui.open
            && !self.import_busy
            && !self.chat.busy()
            && self.entry.is_none()
            && self.active_prop_batch() == Some(&scan.batch)
            && self
                .prop_batch_ui
                .result
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, scan))
            && matches!(
                scan.rows.get(index).map(|row| &row.state),
                Some(State::Ready { .. })
            )
    }

    fn submit_prop_row(&mut self, scan: Arc<Scan>, index: usize, cx: &mut Context<Self>) {
        if self.prop_batch_ui.confirming != Some(index) || !self.can_submit_prop_row(&scan, index) {
            return;
        }
        let Some(p) = &self.project else { return };
        let root = p.root.clone();
        let project_id = p.info.id.clone();
        let scope = root.clone();
        let batch = scan.batch.clone();
        let member = scan.rows[index].member.clone();
        let card = member.asset_id.clone();
        self.import_busy = true;
        self.prop_batch_ui.confirming = None;
        self.prop_batch_ui.result = None;
        self.status = Some("Rechecking this exact row before saving one Candidate…".into());
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { scan.submit(&root, &project_id, index) });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() == Some(&scope) {
                    match result {
                        Ok((review, scene)) => {
                            s.open_prop_return_job(&batch, &member, cx);
                            if s.in_asset_scope() && s.assets.active.as_deref() == Some(&card) {
                                s.review_state = review.clone();
                                s.show_revision(
                                    crate::workspace::Slot::Candidate,
                                    Arc::new(scene),
                                    cx,
                                );
                                s.asset_reviews.insert(card, review);
                                s.status = Some(
                                    "Batch Candidate saved. Current and Previous are unchanged."
                                        .into(),
                                );
                            } else {
                                s.asset_reviews.insert(card.clone(), review);
                                s.status = Some(format!(
                                    "Batch Candidate saved on {card}. Open that card to review it."
                                ));
                            }
                        }
                        Err(error) => s.status = Some(format!("Nothing submitted. {error}")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prop_scan_panel(&self, batch: &Batch, cx: &mut Context<Self>) -> Option<Div> {
        let scan = self
            .prop_batch_ui
            .result
            .as_ref()
            .filter(|s| &s.batch == batch)?;
        let ready = scan
            .rows
            .iter()
            .filter(|row| matches!(row.state, State::Ready { .. }))
            .count();
        let mut out = panel()
            .p_2()
            .gap_1()
            .child(small(format!(
                "RETURN SCAN · {ready} / {} ready",
                scan.rows.len()
            )))
            .child(small(
                "Nothing imports until you select and confirm one row. Check that the mesh belongs to its prop.",
            ));
        for (i, row) in scan.rows.iter().enumerate() {
            let mut item = panel()
                .p_2()
                .gap_1()
                .child(small(format!(
                    "{} · {} | {}",
                    row.asset_name, row.member.asset_id, row.job_title
                )))
                .child(small(row.relative_return.to_string_lossy().to_string()))
                .child(small(row.state.label()));
            if let State::Ready { sha256, .. } = &row.state {
                let display = scan.clone();
                let b = batch.clone();
                let m = row.member.clone();
                let full = scan
                    .folder
                    .join(&row.relative_return)
                    .to_string_lossy()
                    .into_owned();
                item = item.child(
                    div()
                        .flex()
                        .gap_1()
                        .flex_wrap()
                        .child(button(
                            SharedString::from(format!("open-mapped-{}", m.asset_id)),
                            "Open exact job",
                            true,
                            cx,
                            move |s, cx| s.open_prop_return_job(&b, &m, cx),
                        ))
                        .child(button(
                            SharedString::from(format!("select-prop-return-{i}")),
                            "Review submission…",
                            false,
                            cx,
                            move |s, cx| {
                                if s.can_submit_prop_row(&display, i) {
                                    s.prop_batch_ui.confirming = Some(i);
                                    cx.notify();
                                }
                            },
                        ))
                        .child(button(
                            SharedString::from(format!("copy-path-{}", row.member.asset_id)),
                            "Copy file path",
                            false,
                            cx,
                            move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))
                            },
                        )),
                );
                if self.prop_batch_ui.confirming == Some(i) {
                    let submitted = scan.clone();
                    item = item.child(
                        panel()
                            .p_2()
                            .gap_1()
                            .child(small(
                                "Confirm one Candidate. This does not approve the model.",
                            ))
                            .child(small(format!(
                                "Card: {} · Job: {}",
                                row.member.asset_id, row.member.job_id
                            )))
                            .child(small("SHA-256 of scanned GLB"))
                            .child(small(sha256.clone()))
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .child(button(
                                        "confirm-prop-row",
                                        "Submit one Candidate",
                                        true,
                                        cx,
                                        move |s, cx| s.submit_prop_row(submitted.clone(), i, cx),
                                    ))
                                    .child(button(
                                        "cancel-prop-row",
                                        "Cancel",
                                        false,
                                        cx,
                                        |s, cx| {
                                            s.prop_batch_ui.confirming = None;
                                            cx.notify();
                                        },
                                    )),
                            ),
                    );
                }
            }
            out = out.child(item);
        }
        Some(out)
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
                        s.prop_batch_ui.result = None;
                        s.prop_batch_ui.confirming = None;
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
                let scan = b.clone();
                body = body
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .flex_wrap()
                            .child(button(
                                "export-prop-batch",
                                "Export handoff batch",
                                false,
                                cx,
                                move |s, cx| {
                                    s.choose_prop_batch_export(&selected, cx);
                                },
                            ))
                            .child(button(
                                "check-prop-returns",
                                "Check return folder…",
                                true,
                                cx,
                                move |s, cx| {
                                    s.choose_prop_batch_scan(&scan, cx);
                                },
                            )),
                    )
                    .children(self.prop_scan_panel(b, cx));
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
                                s.prop_batch_ui.confirming = None;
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
