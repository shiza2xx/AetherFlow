use crate::{
    LINE, MUTED, Page, PathAction, PathEntry, Studio, Tab, WHITE, ansi, asset_jobs,
    assets_catalog::{Asset, Kind, MAX_BATCH, PendingAsset},
    button, panel, small,
    workspace::{Review, Slot},
};
use gpui::{
    Context, Div, MouseButton, PathPromptOptions, SharedString, div, prelude::*, px, relative, rgb,
    rgba,
};
use std::path::PathBuf;

#[derive(Clone)]
pub(crate) struct PropDraft {
    root: PathBuf,
    asset: String,
    asset_name: String,
    reference: crate::gallery::AssetReference,
    baseline: String,
    title: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PropOperation {
    root: PathBuf,
    project: String,
    asset: String,
    job: asset_jobs::Job,
}

impl Studio {
    pub fn in_asset_scope(&self) -> bool {
        match (&self.catalog_root, &self.workspace, self.assets.selected()) {
            (Some(root), Some(workspace), Some(asset)) => asset.path(root) == *workspace,
            _ => false,
        }
    }

    pub fn open_assets(&mut self, cx: &mut Context<Self>) {
        let returning = self.page != Page::Assets;
        if returning {
            self.asset_workflow_open = false;
            self.status = None;
        }
        self.page = Page::Assets;
        self.entry = None;
        if let Some(id) = self.assets.active.clone() {
            self.activate_asset(&id, cx);
        }
        if returning {
            self.resume_studio_draft(cx);
        }
        cx.notify();
    }

    pub(crate) fn activate_asset(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.catalog_root.as_ref() else {
            return;
        };
        let Some(asset) = self.assets.get(id) else {
            return;
        };
        let path = asset.path(root);
        let result = Review::open(&path)
            .and_then(|state| self.assets.select(root, id).map(|catalog| (catalog, state)));
        match result {
            Ok((catalog, state)) => {
                let changed = self.workspace.as_ref() != Some(&path);
                self.assets = catalog;
                if changed {
                    self.reset_card_review(path, state);
                    self.asset_workflow_open = false;
                    self.asset_reference_index = 0;
                    self.asset_job_open = false;
                    self.asset_job_index = usize::MAX;
                    self.asset_job_draft = None;
                    self.asset_job_operation = None;
                } else if self.review_state != state {
                    self.consume_workspace_update(state, cx);
                }
                self.sync_catalog_summaries();
            }
            Err(e) => self.status = Some(e),
        }
        cx.notify();
    }

    fn continue_asset(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if !self.in_asset_scope()
            && let Some(id) = self.assets.active.clone()
        {
            self.activate_asset(&id, cx);
        }
        if !self.in_asset_scope() {
            return;
        }
        self.page = Page::Review;
        self.tab = Tab::Review;
        self.select(
            if self.review_state.candidate.is_some() {
                Slot::Candidate
            } else {
                Slot::Current
            },
            cx,
        );
        cx.notify();
    }

    pub fn approve_current_asset(&mut self, cx: &mut Context<Self>) {
        let (Some(root), Some(asset), Some(rev)) = (
            &self.catalog_root,
            self.assets.selected(),
            self.review_state.current.as_ref(),
        ) else {
            return;
        };
        self.status = Some(match self.assets.approve(root, &asset.id, rev.id()) {
            Ok(next) => {
                self.assets = next;
                "Current revision approved.".into()
            }
            Err(e) => e,
        });
        cx.notify();
    }

    fn toggle_asset_kind(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if let (Some(root), Some(asset)) = (&self.catalog_root, self.assets.selected()) {
            let kind = if asset.kind == Kind::Prop {
                Kind::Modular
            } else {
                Kind::Prop
            };
            match self.assets.set_kind(root, &asset.id, kind) {
                Ok(next) => {
                    self.assets = next;
                    if self.asset_filter.is_some() {
                        self.asset_filter = Some(kind);
                    }
                }
                Err(e) => self.status = Some(e),
            }
        }
        cx.notify();
    }

    fn pick_asset(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let origin = self.catalog_root.clone();
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Select GLB, binary FBX, OBJ or ZIP files to queue".into()),
        });
        cx.spawn(async move |this, cx| {
            let choice = reply.await;
            let _ = this.update(cx, |s, cx| {
                if s.page != Page::Assets
                    || s.catalog_root != origin
                    || s.import_busy
                    || s.chat.busy()
                {
                    return;
                }
                match choice {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => s.queue_asset_paths(paths, cx),
                    Ok(Ok(_)) => (),
                    _ => s.show_path(PathAction::AssetBatchPaths, cx),
                }
            });
        })
        .detach();
    }

    pub fn queue_asset_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.page != Page::Assets || self.import_busy || self.chat.busy() {
            return;
        }
        let result = (|| {
            if paths.is_empty() || paths.len() + self.asset_batch_queue.len() > MAX_BATCH {
                return Err(format!(
                    "Queue 1–{MAX_BATCH} GLB, binary FBX, OBJ or ZIP files at a time."
                ));
            }
            let kind = self.asset_filter.unwrap_or_default();
            let pending = paths
                .into_iter()
                .map(|p| PendingAsset::from_path(p, kind))
                .collect::<Result<Vec<_>, _>>()?;
            let mut selected = self
                .asset_batch_queue
                .iter()
                .map(|i| i.path.clone())
                .collect::<std::collections::HashSet<_>>();
            if pending.iter().any(|row| !selected.insert(row.path.clone())) {
                return Err("A path is already present in the queue.".into());
            }
            self.asset_batch_queue.extend(pending);
            Ok(())
        })();
        self.status = result.err();
        cx.notify();
    }

    pub fn rename_queued_asset(&mut self, index: usize, name: &str, cx: &mut Context<Self>) {
        if self.page != Page::Assets || self.import_busy || self.chat.busy() {
            return;
        }
        self.status = self
            .asset_batch_queue
            .get_mut(index)
            .map(|p| p.rename(name))
            .and_then(Result::err);
        cx.notify();
    }

    fn import_queued_assets(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Assets
            || self.import_busy
            || self.chat.busy()
            || self.asset_batch_queue.is_empty()
        {
            return;
        }
        let Some(root) = self.catalog_root.clone() else {
            return;
        };
        let project_root = root.clone();
        let entries = self.asset_batch_queue.clone();
        let count = entries.len();
        let catalog = self.assets.clone();
        self.entry = None;
        self.import_busy = true;
        self.status = Some(format!(
            "Checking {count} model files and building previews…"
        ));
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { catalog.import_batch(&root, &entries) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() != Some(&project_root) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((catalog, reviews)) => {
                        s.assets = catalog;
                        s.asset_reviews.extend(reviews);
                        s.asset_batch_queue.clear();
                        s.asset_filter = None;
                        s.asset_batch_filter = None;
                        s.asset_search.clear();
                        s.asset_workflow_open = false;
                        s.asset_details_open = true;
                        if let Some(a) = s.assets.selected()
                            && let Some(review) = s.asset_reviews.get(&a.id).cloned()
                        {
                            s.reset_card_review(a.path(&project_root), review);
                        }
                        s.status = Some(if count == 1 {
                            "Imported one asset.".into()
                        } else {
                            format!(
                                "Imported {count} linked asset cards. Each needs its own review."
                            )
                        });
                    }
                    Err(e) => s.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn asset_import_queue(&self, cx: &mut Context<Self>) -> Div {
        let mut rows = div()
            .id("asset-import-queue")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (i, pending) in self.asset_batch_queue.iter().enumerate() {
            let filename = pending
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            rows = rows.child(
                panel()
                    .p_2()
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(pending.name.clone())
                            .child(small(filename)),
                    )
                    .child(button(
                        ("batch-kind", i),
                        pending.kind.label(),
                        false,
                        cx,
                        move |s, cx| {
                            if !s.import_busy
                                && let Some(p) = s.asset_batch_queue.get_mut(i)
                            {
                                p.kind = if p.kind == Kind::Prop {
                                    Kind::Modular
                                } else {
                                    Kind::Prop
                                };
                                cx.notify();
                            }
                        },
                    ))
                    .child(button(
                        ("batch-name", i),
                        "Rename",
                        false,
                        cx,
                        move |s, cx| {
                            if !s.import_busy {
                                s.show_path(PathAction::AssetBatchName(i), cx);
                            }
                        },
                    ))
                    .child(button(
                        ("batch-remove", i),
                        "Remove",
                        false,
                        cx,
                        move |s, cx| {
                            if !s.import_busy && i < s.asset_batch_queue.len() {
                                s.asset_batch_queue.remove(i);
                                s.entry = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    )),
            );
        }
        panel()
            .p_3()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(div().text_size(px(20.)).child(format!(
                "Import queue · {} / {MAX_BATCH}",
                self.asset_batch_queue.len()
            )))
            .child(small(
                "Each GLB becomes a separate card. If one fails, nothing is imported.",
            ))
            .child(rows)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "run-asset-batch",
                        "Import queued models",
                        true,
                        cx,
                        |s, cx| s.import_queued_assets(cx),
                    ))
                    .child(button(
                        "add-asset-files",
                        "+ Add files",
                        false,
                        cx,
                        |s, cx| s.pick_asset(cx),
                    ))
                    .child(button(
                        "add-asset-paths",
                        "Paste paths",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.show_path(PathAction::AssetBatchPaths, cx);
                            }
                        },
                    ))
                    .child(button(
                        "cancel-asset-batch",
                        "Cancel queue",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.asset_batch_queue.clear();
                                s.entry = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    )),
            )
    }

    fn asset_status(asset: &Asset, state: &Review) -> &'static str {
        if state.candidate.is_some() {
            "IN REVIEW"
        } else if asset.export_ready(state) {
            "APPROVED"
        } else if state.current.is_some() {
            "NEEDS APPROVAL"
        } else {
            "MODEL UNAVAILABLE"
        }
    }

    fn asset_preview(&self, asset: &Asset, state: &Review) -> Option<PathBuf> {
        Some(asset.preview_path(self.catalog_root.as_ref()?, state.current.as_ref()?.id()))
    }

    pub fn assets_page(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        if self.asset_studio_ui.open {
            return self.asset_studio_page(cx);
        }
        if self.prop_batch_ui.open {
            return self.prop_batch_page(cx);
        }
        if self.layout_ui.open {
            return self.asset_layout_page(cx);
        }
        if self.sets_ui.open {
            return self.asset_sets_page(cx);
        }
        let header = panel()
            .relative()
            .h(px(155.))
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .child(ansi::cathedral())
            .child(div().text_size(px(32.)).child(t("Assets", "Ассеты")))
            .child(small(t("ASSET WORKSPACE", "РАБОТА С АССЕТАМИ")));
        if !self.asset_batch_queue.is_empty() {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .gap_3()
                .child(header)
                .child(self.asset_import_queue(cx));
        }
        let needle = self.asset_search.trim().to_lowercase();
        let shown: Vec<_> = self
            .assets
            .entries
            .iter()
            .filter(|a| {
                self.asset_filter.is_none_or(|kind| a.kind == kind)
                    && self
                        .asset_batch_filter
                        .as_ref()
                        .is_none_or(|id| a.import_batch.as_ref() == Some(id))
                    && a.name.to_lowercase().contains(&needle)
            })
            .collect();
        let active = self
            .assets
            .selected()
            .filter(|a| self.asset_details_open && shown.iter().any(|b| b.id == a.id));
        let search = div()
            .id("asset-search")
            .track_focus(&self.asset_search_focus)
            .min_w_0()
            .flex_1()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(0x111111))
            .py_1()
            .px_2()
            .text_size(px(12.))
            .text_color(rgb(if self.asset_search.is_empty() {
                MUTED
            } else {
                WHITE
            }))
            .overflow_hidden()
            .child(if self.asset_search.is_empty() {
                t("[?] Search assets", "[?] Поиск ассетов").into()
            } else {
                self.asset_search.clone()
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, _| w.focus(&s.asset_search_focus)),
            )
            .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, _, cx| {
                let k = &e.keystroke;
                if matches!(k.key.as_str(), "escape" | "delete") {
                    s.asset_search.clear();
                } else if k.key == "backspace" {
                    s.asset_search.pop();
                } else if (k.modifiers.control || k.modifiers.platform) && k.key == "v" {
                    if let Some(t) = cx.read_from_clipboard().and_then(|i| i.text()) {
                        s.asset_search = t.chars().filter(|c| !c.is_control()).take(64).collect();
                    }
                } else if !k.modifiers.control && !k.modifiers.platform && !k.modifiers.alt {
                    if let Some(t) = &k.key_char {
                        s.asset_search.push_str(t);
                    } else if k.key == "space" {
                        s.asset_search.push(' ');
                    }
                    s.asset_search = s
                        .asset_search
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(64)
                        .collect();
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let filters = div().flex().items_center().gap_1().children(
            [
                (None, "asset-filter-all", t("All", "Все")),
                (Some(Kind::Prop), "asset-filter-props", t("Props", "Пропсы")),
                (Some(Kind::Modular), "asset-filter-modular", t("Modular", "Модули")),
            ]
            .map(|(filter, id, label)| {
                button(
                    id,
                    label,
                    filter == self.asset_filter,
                    cx,
                    move |s, cx| {
                        s.asset_filter = filter;
                        s.asset_workflow_open = false;
                        cx.notify();
                    },
                )
                .into_any_element()
            }),
        );
        let import = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(button(
                "open-asset-studio",
                t("Asset Studio", "Студия ассетов"),
                false,
                cx,
                |s, cx| s.open_asset_studio(cx),
            ))
            .child(button("open-asset-sets", t("Sets", "Наборы"), false, cx, |s, cx| {
                s.open_asset_sets(cx)
            }))
            .child(button(
                "open-prop-batches",
                t("Prop batches", "Партии пропсов"),
                false,
                cx,
                |s, cx| {
                    s.open_prop_batches(cx);
                },
            ))
            .child(button(
                "import-asset",
                t("+ Import models", "+ Импорт моделей"),
                false,
                cx,
                |s, cx| s.pick_asset(cx),
            ))
            .child(button(
                "import-asset-path",
                t("Paste paths", "Вставить пути"),
                false,
                cx,
                |s, cx| s.show_path(PathAction::AssetBatchPaths, cx),
            ));
        let toolbar = if compact && active.is_some() {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(search)
                        .child(import),
                )
                .child(filters)
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(search)
                .child(filters)
                .child(import)
        };
        let columns = if compact && active.is_some() { 2 } else { 3 };
        let empty = Review::default();
        let mut rows = div()
            .id("assets-gallery")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        for group in shown.chunks(columns) {
            let mut row = div().flex().gap_2().flex_shrink_0();
            for a in group {
                let id = a.id.clone();
                let state = self.asset_reviews.get(&a.id).unwrap_or(&empty);
                let selected = active.is_some_and(|s| s.id == id);
                row = row.child(
                    div()
                        .id(SharedString::from(id.clone()))
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .border_1()
                        .border_color(rgb(if selected { WHITE } else { LINE }))
                        .bg(rgba(0x111111ba))
                        .hover(|d| d.border_color(rgb(0xa3a3a3)))
                        .child(
                            div()
                                .h(px(if compact { 128. } else { 197. }))
                                .child(Self::photo(self.asset_preview(a, state), "[ GLB ]", false)),
                        )
                        .child(
                            div()
                                .p_2()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(a.name.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(10.))
                                        .text_color(rgb(MUTED))
                                        .child(format!(
                                            "{}  |  {}",
                                            a.kind.label(),
                                            Self::asset_status(a, state)
                                        )),
                                ),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.asset_details_open = true;
                            s.activate_asset(&id, cx);
                        })),
                );
            }
            for _ in group.len()..columns {
                row = row.child(div().flex_1().min_w_0());
            }
            rows = rows.child(row);
        }
        if shown.is_empty() {
            rows = rows.child(panel().p_4().gap_2().child(small(
                if self.assets.entries.is_empty() {
                    t("Import a GLB, binary FBX, OBJ or ZIP to add your first prop or modular asset.", "Импортируй GLB, бинарный FBX, OBJ или ZIP, чтобы добавить первый пропс или модуль.")
                } else {
                    t("No assets match this filter.", "Под фильтр ничего не подошло.")
                },
            )));
        }
        let catalog = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_2()
            .child(toolbar)
            .children(self.asset_batch_filter.is_some().then(|| {
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(small(t("Showing one import batch", "Показана одна партия импорта")))
                    .child(button(
                        "clear-asset-batch-filter",
                        t("Show all batches", "Все партии"),
                        false,
                        cx,
                        |s, cx| {
                            s.asset_batch_filter = None;
                            cx.notify();
                        },
                    ))
            }))
            .child(rows);
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .child(header)
            .child(
                div()
                    .flex()
                    .gap_3()
                    .flex_1()
                    .min_h_0()
                    .child(catalog)
                    .children(active.map(|a| {
                        self.asset_details(
                            a,
                            self.asset_reviews.get(&a.id).unwrap_or(&empty),
                            compact,
                            cx,
                        )
                    })),
            )
    }

    pub(crate) fn asset_job_brief_hint(&self, action: PathAction) -> Option<Div> {
        if matches!(
            action,
            PathAction::AssetJobExport | PathAction::AssetJobReturn
        ) {
            let p = self.asset_job_operation.as_ref()?;
            return Some(small(format!(
                "{} · {} | {}",
                p.job.title, p.asset, p.job.reference.image.name
            )));
        }
        if !matches!(action, PathAction::AssetJobTitle | PathAction::AssetJobGoal) {
            return None;
        }
        let d = self.asset_job_draft.as_ref()?;
        Some(small(format!(
            "{} · {} | {}",
            d.asset_name, d.asset, d.reference.image.name
        )))
    }

    fn begin_asset_job(
        &mut self,
        id: &str,
        reference: &crate::gallery::AssetReference,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() || self.page != Page::Assets {
            return;
        }
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        let Some(asset) = self
            .assets
            .selected()
            .filter(|a| a.id == id && a.kind == Kind::Prop)
        else {
            return;
        };
        if !asset.gallery_references.contains(reference) {
            return;
        }
        let Some(review) = self.asset_reviews.get(id).filter(|r| r.candidate.is_none()) else {
            self.status =
                Some("Resolve the pending Candidate before starting a manual prop job.".into());
            cx.notify();
            return;
        };
        let Some(current) = &review.current else {
            self.status = Some("The prop card needs a saved Current model.".into());
            cx.notify();
            return;
        };
        self.asset_job_draft = Some(PropDraft {
            root,
            asset: id.into(),
            asset_name: asset.name.clone(),
            reference: reference.clone(),
            baseline: current.id().into(),
            title: String::new(),
        });
        self.show_path(PathAction::AssetJobTitle, cx);
    }

    pub(crate) fn submit_asset_job_brief(&mut self, entry: PathEntry, cx: &mut Context<Self>) {
        let Some(mut draft) = self.asset_job_draft.clone() else {
            return;
        };
        if self.page != Page::Assets
            || self.import_busy
            || self.chat.busy()
            || self.catalog_root.as_ref() != Some(&draft.root)
            || self.assets.active.as_deref() != Some(&draft.asset)
        {
            self.asset_job_draft = None;
            return;
        }
        let value = entry.value.trim();
        if entry.action == PathAction::AssetJobTitle {
            if let Err(msg) = asset_jobs::validate_brief(value, "next") {
                self.entry = Some(entry);
                self.status = Some(msg);
                cx.notify();
                return;
            }
            draft.title = value.to_owned();
            self.asset_job_draft = Some(draft);
            self.show_path(PathAction::AssetJobGoal, cx);
            return;
        }
        if let Err(msg) = asset_jobs::validate_brief(&draft.title, value) {
            self.entry = Some(entry);
            self.status = Some(msg);
            cx.notify();
            return;
        }
        let goal = value.to_owned();
        let root = draft.root.clone();
        let asset = draft.asset.clone();
        let catalog = self.assets.clone();
        self.asset_job_draft = None;
        self.import_busy = true;
        self.status = Some("Saving the exact reference and target revision…".into());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            catalog.start_prop_job(
                &draft.root,
                &draft.asset,
                &draft.reference,
                &draft.baseline,
                &draft.title,
                &goal,
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |studio, cx| {
                studio.import_busy = false;
                if studio.catalog_root.as_ref() == Some(&root) {
                    match result {
                        Ok((catalog, id)) => {
                            studio.assets = catalog;
                            studio.asset_job_index = studio
                                .assets
                                .get(&asset)
                                .and_then(|a| a.prop_jobs.iter().position(|j| j.id == id))
                                .unwrap_or(usize::MAX);
                            studio.asset_job_open = true;
                            studio.status =
                                Some("Prop job saved. Export a handoff for manual work.".into());
                        }
                        Err(err) => studio.status = Some(err),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_asset_job_operation(
        &mut self,
        id: &str,
        job: &asset_jobs::Job,
        action: PathAction,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() || self.page != Page::Assets {
            return;
        }
        let Some(project) = &self.project else { return };
        if !self
            .assets
            .selected()
            .is_some_and(|a| a.id == id && a.prop_jobs.contains(job))
        {
            return;
        }
        self.asset_job_operation = Some(PropOperation {
            root: project.root.clone(),
            project: project.info.id.clone(),
            asset: id.into(),
            job: job.clone(),
        });
        self.show_path(action, cx);
    }

    fn take_asset_job_operation(&mut self, cx: &mut Context<Self>) -> Option<PropOperation> {
        let pending = self.asset_job_operation.take()?;
        if self.import_busy || self.chat.busy() || self.page != Page::Assets || !self.asset_job_open
        {
            return None;
        }
        if self.catalog_root.as_ref() != Some(&pending.root)
            || !self.assets.selected().is_some_and(|a| {
                a.id == pending.asset
                    && a.prop_jobs.get(
                        self.asset_job_index
                            .min(a.prop_jobs.len().saturating_sub(1)),
                    ) == Some(&pending.job)
            })
        {
            self.status =
                Some("The selected prop job changed. Start again from the intended job.".into());
            cx.notify();
            return None;
        }
        Some(pending)
    }

    pub(crate) fn export_asset_fbx(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || self.page != Page::Assets {
            return;
        }
        let (Some(root), Some(card)) = (self.catalog_root.clone(), self.assets.selected()) else {
            return;
        };
        let available = self
            .asset_reviews
            .get(&card.id)
            .filter(|review| card.export_ready(review));
        let Some(expected) = available
            .and_then(|r| r.current.as_ref())
            .map(|r| r.id().to_owned())
        else {
            self.status = Some("Approve Current before exporting FBX.".into());
            cx.notify();
            return;
        };
        let id = card.id.clone();
        self.import_busy = true;
        self.status = Some(
            "Exporting static FBX and independently checking geometry and texture bindings…".into(),
        );
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            crate::production::export_asset_fbx(&root, &id, &expected, &path)
        });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = Some(match result {
                    Ok(dir) => format!("Verified asset FBX package: {}", dir.display()),
                    Err(err) => err,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn export_asset_job(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(pending) = self.take_asset_job_operation(cx) else {
            return;
        };
        self.import_busy = true;
        self.status = Some("Verifying and exporting the pinned Gallery original…".into());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            asset_jobs::export(
                &pending.root,
                &pending.project,
                &pending.asset,
                &pending.job,
                &path,
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = Some(match result {
                    Ok(dir) => format!("Manual handoff exported to {}", dir.display()),
                    Err(err) => err,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn browse_prop_return(&mut self, cx: &mut Context<Self>) {
        let Some(operation) = self.asset_job_operation.clone() else {
            return;
        };
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose the GLB returned for this prop job".into()),
        });
        cx.spawn(async move |entity, cx| {
            let paths = request.await;
            let _ = entity.update(cx, |s, cx| {
                if s.asset_job_operation.as_ref() != Some(&operation)
                    || s.entry.as_ref().map(|e| e.action) != Some(PathAction::AssetJobReturn)
                {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        s.entry = None;
                        s.return_asset_job(paths[0].clone(), cx);
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.status = Some(
                            "Could not open the file picker. Paste the GLB path instead.".into(),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn return_asset_job(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(pending) = self.take_asset_job_operation(cx) else {
            return;
        };
        let root = pending.root.clone();
        let card = pending.asset.clone();
        self.import_busy = true;
        self.status = Some("Checking the returned GLB before staging a Candidate…".into());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            asset_jobs::return_glb(
                &pending.root,
                &pending.project,
                &pending.asset,
                &pending.job,
                &path,
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() != Some(&root) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((review, scene)) => {
                        if s.assets.active.as_deref() == Some(&card) && s.in_asset_scope() {
                            s.review_state = review.clone();
                            s.show_revision(Slot::Candidate, std::sync::Arc::new(scene), cx);
                        } else {
                            s.asset_reviews.insert(card, review);
                        }
                        s.status = Some(
                            "Manual prop Candidate saved. Current and Previous are unchanged."
                                .into(),
                        );
                    }
                    Err(err) => s.status = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prop_jobs(&self, a: &Asset, state: &Review, cx: &mut Context<Self>) -> Option<Div> {
        let count = a.prop_jobs.len();
        let index = self.asset_job_index.min(count.saturating_sub(1));
        let job = a.prop_jobs.get(index)?;
        let mut section = panel().p_2().gap_1().flex_shrink_0().child(button(
            "show-prop-jobs",
            format!(
                "{} Manual prop jobs · {count}",
                if self.asset_job_open { "⌄" } else { "›" }
            ),
            self.asset_job_open,
            cx,
            |s, cx| {
                s.asset_job_open = !s.asset_job_open;
                cx.notify();
            },
        ));
        if !self.asset_job_open {
            return Some(section);
        }
        let path = self
            .catalog_root
            .as_deref()
            .and_then(|root| job.reference.preview(root));
        section = section
            .child(small(job.title.clone()))
            .child(small(job.goal.clone()))
            .child(small(format!(
                "{} · {} | {}",
                a.name, a.id, job.reference.image.name
            )))
            .child(
                div()
                    .h(px(100.))
                    .child(Self::photo(path, "Pinned preview unavailable", false)),
            )
            .child(small(format!(
                "Current SHA-256: {}…",
                &job.baseline_sha256[..12]
            )));
        if count > 1 {
            section = section.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button("prop-job-prev", "←", false, cx, move |s, cx| {
                        s.asset_job_index = (index + count - 1) % count;
                        cx.notify();
                    }))
                    .child(small(format!("{} / {count}", index + 1)))
                    .child(button("prop-job-next", "→", false, cx, move |s, cx| {
                        s.asset_job_index = (index + 1) % count;
                        cx.notify();
                    })),
            );
        }
        let matches_job = |r: &crate::workspace::Revision| job.matches_revision(&a.id, r);
        if state.candidate.as_ref().is_some_and(matches_job) {
            section = section
                .child(small("Candidate linked to this job. Awaiting your review."))
                .child(button(
                    "review-prop-return",
                    "Review Candidate",
                    true,
                    cx,
                    |s, cx| s.continue_asset(cx),
                ));
        } else if state.current.as_ref().is_some_and(matches_job) {
            section = section.child(small("This job’s returned model is Current."));
        } else if a.kind != Kind::Prop
            || asset_jobs::check_baseline(state, &job.baseline_sha256).is_err()
        {
            section = section.child(small("Handoff blocked: Current changed, Candidate is pending, or this is no longer a prop."));
        } else {
            let id = a.id.clone();
            let saved = job.clone();
            let return_id = id.clone();
            let return_job = saved.clone();
            section = section.child(
                div()
                    .flex()
                    .gap_1()
                    .flex_wrap()
                    .child(button(
                        "export-prop-handoff",
                        "Export handoff",
                        false,
                        cx,
                        move |s, cx| {
                            s.begin_asset_job_operation(
                                &id,
                                &saved,
                                PathAction::AssetJobExport,
                                cx,
                            );
                        },
                    ))
                    .child(button(
                        "return-prop-glb",
                        "Return GLB…",
                        true,
                        cx,
                        move |s, cx| {
                            s.begin_asset_job_operation(
                                &return_id,
                                &return_job,
                                PathAction::AssetJobReturn,
                                cx,
                            );
                        },
                    )),
            );
        }
        Some(section.child(small("Manual only. No generator is connected.")))
    }

    fn asset_references(&self, a: &Asset, cx: &mut Context<Self>) -> Option<Div> {
        let count = a.gallery_references.len();
        let index = self.asset_reference_index.min(count.saturating_sub(1));
        let reference = a.gallery_references.get(index)?;
        let path = self
            .catalog_root
            .as_deref()
            .and_then(|root| reference.preview(root));
        let mut out = panel()
            .p_2()
            .gap_1()
            .flex_shrink_0()
            .child(small(format!("GALLERY REFERENCES · {count}")))
            .child(small(reference.image.name.clone()))
            .child(small(format!("From: {}", reference.concept_name)));
        if a.kind == Kind::Prop && self.project.is_some() {
            let id = a.id.clone();
            let selected = reference.clone();
            out = out.child(button(
                "start-manual-prop-job",
                "Start manual job from this image",
                false,
                cx,
                move |s, cx| s.begin_asset_job(&id, &selected, cx),
            ));
        }
        if count > 1 {
            out = out.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "asset-reference-prev",
                        "←",
                        false,
                        cx,
                        move |s, cx| {
                            s.asset_reference_index = (index + count - 1) % count;
                            cx.notify();
                        },
                    ))
                    .child(small(format!("{} / {count}", index + 1)))
                    .child(button(
                        "asset-reference-next",
                        "→",
                        false,
                        cx,
                        move |s, cx| {
                            s.asset_reference_index = (index + 1) % count;
                            cx.notify();
                        },
                    )),
            );
        }
        Some(out.child(div().h(px(130.)).child(Self::photo(
            path,
            "Reference preview unavailable",
            false,
        ))))
    }

    fn asset_details(
        &self,
        a: &Asset,
        state: &Review,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut detail = div()
            .id("asset-details-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(22.))
                            .child(a.name.clone()),
                    )
                    .child(button("close-asset-detail", "×", false, cx, |s, cx| {
                        s.asset_details_open = false;
                        s.asset_workflow_open = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(button(
                        "asset-kind",
                        format!("{} · Change", a.kind.label()),
                        false,
                        cx,
                        |s, cx| s.toggle_asset_kind(cx),
                    ))
                    .child(small(Self::asset_status(a, state))),
            )
            .children(a.import_batch.as_ref().map(|id| {
                let count = self
                    .assets
                    .entries
                    .iter()
                    .filter(|x| x.import_batch.as_ref() == Some(id))
                    .count();
                let id = id.clone();
                div().flex().child(button(
                    "focus-asset-batch",
                    format!("Batch · {count} assets"),
                    false,
                    cx,
                    move |s, cx| {
                        s.asset_batch_filter = Some(id.clone());
                        s.asset_filter = None;
                        s.asset_search.clear();
                        cx.notify();
                    },
                ))
            }))
            .children(self.prop_jobs(a, state, cx))
            .child(
                div()
                    .h(px(if compact { 150. } else { 245. }))
                    .flex_shrink_0()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(Self::photo(
                        self.asset_preview(a, state),
                        "No preview available",
                        false,
                    )),
            )
            .children(self.asset_references(a, cx))
            .child(
                div()
                    .id("asset-workflow")
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .px_2()
                    .h(px(30.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(0x202020)))
                    .child(small(if self.asset_workflow_open {
                        "⌄  Workflow"
                    } else {
                        "›  Workflow"
                    }))
                    .child(small(format!(
                        "{} completed",
                        usize::from(state.current.is_some()) + usize::from(a.export_ready(state))
                    )))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.asset_workflow_open = !s.asset_workflow_open;
                        cx.notify();
                    })),
            );
        if let Some(origin) = &a.fbx_import {
            detail = detail.child(small(format!("Original FBX: {}", origin.original)));
        }
        if let Some(origin) = &a.obj_import {
            detail = detail.child(small(format!("Original OBJ: {}", origin.original)));
        }
        if let Some(origin) = &a.zip_import {
            detail = detail.child(small(format!("Original ZIP entry: {}", origin.entry)));
        }
        if self.asset_workflow_open {
            for (name, complete) in [
                ("01 Import model", state.current.is_some()),
                ("02 Review and approve", a.export_ready(state)),
            ] {
                detail = detail.child(small(format!(
                    "{} {name}",
                    if complete { "[✓]" } else { "[ ]" }
                )));
            }
        }
        if let Some(current) = &state.current {
            detail = detail.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(format!("Current  {}", current.name)),
                    )
                    .children(a.export_ready(state).then(|| {
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                div()
                                    .id("asset-export")
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .hover(|d| d.text_color(rgb(WHITE)))
                                    .child("Export current GLB ↗")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        if !s.in_asset_scope()
                                            && let Some(id) = s.assets.active.clone()
                                        {
                                            s.activate_asset(&id, cx);
                                        }
                                        if s.in_asset_scope() {
                                            s.export_current(cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .id("asset-fbx-export")
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .hover(|d| d.text_color(rgb(WHITE)))
                                    .child("Export FBX + textures ↗")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        if !s.import_busy && !s.chat.busy() {
                                            s.show_path(PathAction::AssetFbxExport, cx);
                                        }
                                    })),
                            )
                    })),
            );
        }
        if let Some(candidate) = &state.candidate {
            detail = detail.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(small(format!("Candidate  {}", candidate.name))),
            );
        }
        let footer = div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .pt_2()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(small(if state.candidate.is_some() {
                "Reviews pending candidate"
            } else {
                "Opens Model Review"
            }))
            .child(button(
                "continue-asset",
                "Continue work  →",
                true,
                cx,
                |s, cx| s.continue_asset(cx),
            ));
        panel()
            .w(relative(0.34))
            .min_w(px(266.))
            .max_w(px(460.))
            .flex_shrink_0()
            .min_h_0()
            .bg(rgba(0x111111e6))
            .p_2()
            .gap_2()
            .child(detail)
            .children(state.current.is_some().then_some(footer))
    }
}
