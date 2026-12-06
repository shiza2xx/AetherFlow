use crate::{
    LINE, MUTED, Page, PathAction, Studio, Tab, WHITE, ansi,
    assets_catalog::{Asset, Kind},
    button,
    character_ui::save_model_snapshot,
    glb, panel, small,
    workspace::{Review, Slot},
};
use gpui::{
    Context, Div, MouseButton, PathPromptOptions, SharedString, div, prelude::*, px, relative, rgb,
    rgba,
};
use std::path::PathBuf;

impl Studio {
    pub fn in_asset_scope(&self) -> bool {
        match (&self.catalog_root, &self.workspace, self.assets.selected()) {
            (Some(root), Some(workspace), Some(asset)) => asset.path(root) == *workspace,
            _ => false,
        }
    }

    pub fn open_assets(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Assets {
            self.asset_workflow_open = false;
            self.status = None;
        }
        self.page = Page::Assets;
        self.loading = None;
        self.entry = None;
        if let Some(id) = self.assets.active.clone() {
            self.activate_asset(&id, cx);
        }
        cx.notify();
    }

    fn activate_asset(&mut self, id: &str, cx: &mut Context<Self>) {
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
        let kind = self.asset_filter.unwrap_or_default();
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import new asset (.glb)".into()),
        });
        cx.spawn(async move |this, cx| {
            let choice = reply.await;
            let _ = this.update(cx, |s, cx| {
                if s.page != Page::Assets || s.import_busy || s.chat.busy() {
                    return;
                }
                match choice {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            s.import_asset(path, kind, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => s.show_path(PathAction::NewAsset(kind), cx),
                }
            });
        })
        .detach();
    }

    pub fn import_asset(&mut self, path: PathBuf, kind: Kind, cx: &mut Context<Self>) {
        if self.page != Page::Assets || self.import_busy || self.chat.busy() {
            return;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
        {
            self.status = Some("Assets accept self-contained GLB files.".into());
            cx.notify();
            return;
        }
        let Some(root) = self.catalog_root.clone() else {
            self.status = Some("No writable asset catalog was configured.".into());
            cx.notify();
            return;
        };
        let catalog = self.assets.clone();
        let output_root = root.clone();
        self.entry = None;
        self.import_busy = true;
        self.status = Some("Importing asset and rendering its preview…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let model = glb::load_reusing(&path, None)?;
            let (catalog, state) = catalog.add(&root, &model.name, kind, &model.bytes)?;
            let asset = catalog.selected().expect("newly added asset");
            let current = state.current.as_ref().expect("new asset Current");
            let preview = save_model_snapshot(&model, &asset.preview_path(&root, current.id()));
            Ok::<_, String>((catalog, state, preview))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                match result {
                    Ok((catalog, state, preview)) => {
                        s.assets = catalog;
                        if let Some(asset) = s.assets.selected() {
                            s.asset_reviews.insert(asset.id.clone(), state.clone());
                            if s.page == Page::Assets {
                                s.reset_card_review(asset.path(&output_root), state);
                                s.asset_workflow_open = false;
                                s.asset_details_open = true;
                                s.asset_search.clear();
                                if s.asset_filter.is_some() {
                                    s.asset_filter = Some(kind);
                                }
                            }
                        }
                        s.status = preview
                            .err()
                            .map(|e| format!("GLB imported; could not save preview: {e}"));
                    }
                    Err(e) => s.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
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
        let header = panel()
            .relative()
            .h(px(155.))
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .child(ansi::cathedral())
            .child(div().text_size(px(32.)).child("Assets"))
            .child(small("ASSET WORKSPACE"));
        let needle = self.asset_search.trim().to_lowercase();
        let shown: Vec<_> = self
            .assets
            .entries
            .iter()
            .filter(|a| {
                self.asset_filter.is_none_or(|kind| a.kind == kind)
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
                "[?] Search assets".into()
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
                (None, "All"),
                (Some(Kind::Prop), "Props"),
                (Some(Kind::Modular), "Modular"),
            ]
            .map(|(filter, label)| {
                button(
                    label,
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
            .gap_1()
            .child(button(
                "import-asset",
                "+ Import GLB",
                false,
                cx,
                |s, cx| s.pick_asset(cx),
            ))
            .child(button(
                "import-asset-path",
                "Open path",
                false,
                cx,
                |s, cx| s.show_path(PathAction::NewAsset(s.asset_filter.unwrap_or_default()), cx),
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
                    "Import a GLB to add your first prop or modular asset."
                } else {
                    "No assets match this filter."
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
        if self.asset_workflow_open {
            for (name, complete) in [
                ("01 Import GLB", state.current.is_some()),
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
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(format!("Current  {}", current.name)),
                    )
                    .children(a.export_ready(state).then(|| {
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
                            }))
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
