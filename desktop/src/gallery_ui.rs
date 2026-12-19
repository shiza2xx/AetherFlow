use crate::{
    LINE, MUTED, Page, Studio, WHITE, ansi, button,
    gallery::{Concept, Gallery},
    panel, small, title,
};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, PathPromptOptions, SharedString, Window,
    div, prelude::*, px, rgb,
};
use std::path::PathBuf;

#[derive(Clone)]
enum Edit {
    New,
    Name(String),
    Description(String),
    OpenPath(Option<String>),
}
impl Edit {
    fn label(&self) -> &'static str {
        match self {
            Self::New => "New concept name",
            Self::Name(_) => "Concept name",
            Self::Description(_) => "Description (Shift+Enter for a line break)",
            Self::OpenPath(_) => "Paste an absolute image path for each line",
        }
    }

    fn max(&self) -> usize {
        match self {
            Self::New | Self::Name(_) => 240,
            Self::Description(_) => 4000,
            Self::OpenPath(_) => 32_768,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct AssetPick {
    concept: String,
    revision: u64,
    image: String,
}

#[derive(Default)]
pub struct GalleryUi {
    root: Option<PathBuf>,
    book: Gallery,
    selected: Option<String>,
    image: usize,
    archived: bool,
    query: String,
    page: usize,
    editing: Option<(Edit, String)>,
    edit_focus: Option<FocusHandle>,
    filter_focus: Option<FocusHandle>,
    edit_focus_pending: bool,
    remove_pending: Option<String>,
    asset_pick: Option<AssetPick>,
    asset_pick_page: usize,
    load_error: Option<String>,
}

impl GalleryUi {
    pub(crate) fn remote_navigation_blocked(&self) -> bool {
        self.editing.is_some() || self.remove_pending.is_some() || self.asset_pick.is_some()
    }
}

impl Studio {
    fn gallery_sync(&mut self) {
        if self.gallery.root == self.catalog_root {
            return;
        }
        let root = self.catalog_root.clone();
        let mut state = GalleryUi {
            root: root.clone(),
            ..Default::default()
        };
        if let Some(root) = root {
            match Gallery::open(&root) {
                Ok(book) => {
                    state.selected = book
                        .concepts
                        .iter()
                        .find(|c| !c.archived)
                        .map(|c| c.id.clone());
                    state.book = book;
                }
                Err(error) => state.load_error = Some(error),
            }
        }
        self.gallery = state;
    }

    pub(crate) fn open_exact_gallery_concept(
        &mut self,
        root: &std::path::Path,
        id: &str,
        book: Gallery,
        cx: &mut Context<Self>,
    ) {
        if self.catalog_root.as_deref() != Some(root) || !book.get(id).is_some_and(|c| !c.archived)
        {
            return;
        }
        self.navigate(Page::References, cx);
        if self.page != Page::References {
            return;
        }
        self.gallery = GalleryUi {
            root: Some(root.into()),
            book,
            selected: Some(id.into()),
            ..Default::default()
        };
        cx.notify();
    }

    fn gallery_reload(&mut self, cx: &mut Context<Self>) {
        self.gallery_sync();
        if let Some(root) = &self.gallery.root {
            match Gallery::open(root) {
                Ok(book) => {
                    self.gallery.book = book;
                    self.gallery.load_error = None;
                    self.gallery_reselect();
                }
                Err(error) => self.gallery.load_error = Some(error),
            }
        }
        cx.notify();
    }

    fn gallery_reselect(&mut self) {
        let gallery = &mut self.gallery;
        let selected = gallery
            .selected
            .as_deref()
            .and_then(|id| gallery.book.get(id));
        if !selected.is_some_and(|c| c.archived == gallery.archived) {
            gallery.selected = gallery
                .book
                .concepts
                .iter()
                .find(|c| c.archived == gallery.archived)
                .map(|c| c.id.clone());
            gallery.image = 0;
        } else if let Some(concept) = selected {
            gallery.image = gallery.image.min(concept.images.len().saturating_sub(1));
        }
    }

    fn gallery_can_edit(&self) -> bool {
        !self.import_busy
            && !self.chat.busy()
            && self.gallery.root.is_some()
            && self.gallery.load_error.is_none()
    }

    fn gallery_edit(&mut self, edit: Edit, value: String, cx: &mut Context<Self>) {
        if !self.gallery_can_edit() {
            return;
        }
        self.gallery.editing = Some((edit, value));
        self.gallery.edit_focus_pending = true;
        self.gallery.remove_pending = None;
        self.status = None;
        cx.notify();
    }

    fn gallery_finish(&mut self, cx: &mut Context<Self>) {
        if !self.gallery_can_edit() {
            return;
        }
        let Some((action, input)) = self.gallery.editing.clone() else {
            return;
        };
        let Some(root) = self.gallery.root.as_ref() else {
            return;
        };
        let book = &self.gallery.book;
        let result = match &action {
            Edit::OpenPath(target) => {
                let paths: Vec<_> = input
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| PathBuf::from(s.trim_matches('"')))
                    .collect();
                if paths.is_empty() || paths.iter().any(|p| !p.is_absolute()) {
                    self.status = Some("Enter one or more absolute image paths.".into());
                    cx.notify();
                    return;
                }
                self.gallery.editing = None;
                self.gallery_begin_import(target.clone(), paths, cx);
                return;
            }
            Edit::New => book.create(root, &input).map(|(book, id)| (book, Some(id))),
            Edit::Name(id) => book
                .update(root, id, Some(&input), None)
                .map(|book| (book, None)),
            Edit::Description(id) => book
                .update(root, id, None, Some(&input))
                .map(|book| (book, None)),
        };
        match result {
            Ok((book, id)) => {
                self.gallery.book = book;
                if let Some(id) = id {
                    self.gallery.archived = false;
                    self.gallery.page = 0;
                    self.gallery.selected = Some(id);
                    self.gallery.image = 0;
                }
                self.gallery.editing = None;
                self.status = None;
            }
            Err(error) => self.status = Some(error),
        }
        cx.notify();
    }

    fn gallery_picker(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        if !self.gallery_can_edit() {
            return;
        }
        let root = self.gallery.root.clone();
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import reference images (PNG, JPEG, WebP or GIF)".into()),
        });
        cx.spawn(async move |entity, cx| {
            let paths = choice.await;
            let _ = entity.update(cx, |studio, cx| {
                if studio.page != Page::References || studio.catalog_root != root {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        studio.gallery_begin_import(target, paths, cx)
                    }
                    Ok(Ok(_)) => {}
                    _ => studio.gallery_edit(Edit::OpenPath(target), String::new(), cx),
                }
            });
        })
        .detach();
    }

    pub fn gallery_import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.gallery_begin_import(None, paths, cx);
    }

    fn gallery_begin_import(
        &mut self,
        target: Option<String>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.gallery_sync();
        if !self.gallery_can_edit() {
            return;
        }
        let Some(root) = self.gallery.root.clone() else {
            return;
        };
        self.import_busy = true;
        self.status = Some("Validating and copying reference images…".into());
        self.gallery.editing = None;
        self.gallery.remove_pending = None;
        cx.notify();
        let project = root.clone();
        let book = self.gallery.book.clone();
        let task = cx
            .background_executor()
            .spawn(async move { book.import(&root, target.as_deref(), &paths, None, None) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |studio, cx| {
                studio.import_busy = false;
                if studio.catalog_root.as_ref() != Some(&project) {
                    cx.notify();
                    return;
                }
                studio.status = Some(match result {
                    Ok((book, id)) => {
                        studio.gallery.book = book;
                        studio.gallery.selected = Some(id);
                        studio.gallery.archived = false;
                        studio.gallery.page = 0;
                        studio.gallery.image = 0;
                        "Reference images added to this project.".into()
                    }
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn gallery_set_archived(&mut self, id: &str, archived: bool, cx: &mut Context<Self>) {
        if !self.gallery_can_edit() {
            return;
        }
        let Some(root) = self.gallery.root.as_ref() else {
            return;
        };
        match self.gallery.book.archive(root, id, archived) {
            Ok(book) => {
                self.gallery.book = book;
                self.gallery.remove_pending = None;
                self.gallery_reselect();
                self.status = Some(if archived {
                    "Concept archived. Its source history is still in this project.".into()
                } else {
                    "Concept restored to the Gallery.".into()
                });
            }
            Err(error) => self.status = Some(error),
        }
        cx.notify();
    }

    fn gallery_detach_image(&mut self, concept: &str, sha: &str, cx: &mut Context<Self>) {
        if !self.gallery_can_edit() {
            return;
        }
        if self.gallery.remove_pending.as_deref() != Some(sha) {
            self.gallery.remove_pending = Some(sha.to_owned());
            cx.notify();
            return;
        }
        let Some(root) = self.gallery.root.as_ref() else {
            return;
        };
        match self.gallery.book.remove_image(root, concept, sha) {
            Ok(book) => {
                self.gallery.book = book;
                self.gallery.remove_pending = None;
                self.gallery_reselect();
                self.status = Some(
                    "Image detached from this concept; other references were not changed.".into(),
                );
            }
            Err(error) => self.status = Some(error),
        }
        cx.notify();
    }

    fn gallery_attach_asset(&mut self, choice: AssetPick, asset: &str, cx: &mut Context<Self>) {
        if self.page != Page::References
            || !self.gallery_can_edit()
            || self.gallery.asset_pick.as_ref() != Some(&choice)
            || self.gallery.selected.as_deref() != Some(&choice.concept)
        {
            return;
        }
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.gallery.root.as_ref() != Some(&root) {
            return;
        }
        let project = root.clone();
        let gallery = self.gallery.book.clone();
        let assets = self.assets.clone();
        let id = asset.to_owned();
        let worker_id = id.clone();
        self.import_busy = true;
        self.status = Some("Verifying the selected Gallery image…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            gallery
                .attach_to_asset(
                    &root,
                    &assets,
                    &choice.concept,
                    choice.revision,
                    &choice.image,
                    &worker_id,
                )
                .map(|(assets, added)| (assets, added, choice.image))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |studio, cx| {
                studio.import_busy = false;
                if studio.catalog_root.as_ref() != Some(&project) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((catalog, added, sha)) => {
                        studio.assets = catalog;
                        studio.gallery.asset_pick = None;
                        studio.page = Page::Assets;
                        studio.asset_details_open = true;
                        studio.sets_ui.open = false;
                        studio.prop_batch_ui.open = false;
                        studio.layout_ui.open = false;
                        studio.asset_workflow_open = false;
                        studio.asset_batch_filter = None;
                        studio.asset_filter = None;
                        studio.asset_search.clear();
                        studio.activate_asset(&id, cx);
                        studio.asset_reference_index = studio
                            .assets
                            .get(&id)
                            .and_then(|a| {
                                a.gallery_references
                                    .iter()
                                    .position(|r| r.image.sha256 == sha)
                            })
                            .unwrap_or(0);
                        if studio.in_asset_scope() && studio.assets.active.as_deref() == Some(&id) {
                            studio.status = Some(
                                if added {
                                    "Gallery reference attached. Model revisions are unchanged."
                                } else {
                                    "That image is already attached to this asset."
                                }
                                .into(),
                            );
                        }
                    }
                    Err(error) => studio.status = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn gallery_asset_targets(&self, choice: AssetPick, cx: &mut Context<Self>) -> Div {
        const SIZE: usize = 6;
        let pages = self.assets.entries.len().div_ceil(SIZE).max(1);
        let page = self.gallery.asset_pick_page.min(pages - 1);
        let mut menu = panel()
            .p_2()
            .gap_1()
            .child(small("SELECT EXISTING ASSET"))
            .child(small("Only the image above will be attached."))
            .child(button(
                "close-gallery-asset-pick",
                "Cancel",
                false,
                cx,
                |s, cx| {
                    s.gallery.asset_pick = None;
                    cx.notify();
                },
            ));
        for a in self.assets.entries.iter().skip(page * SIZE).take(SIZE) {
            let id = a.id.clone();
            let pick = choice.clone();
            let name: String = a.name.chars().take(22).collect();
            menu = menu.child(button(
                SharedString::from(format!("gallery-pick-{id}")),
                format!("{name} · {id}"),
                false,
                cx,
                move |s, cx| s.gallery_attach_asset(pick.clone(), &id, cx),
            ));
        }
        if self.assets.entries.is_empty() {
            menu = menu.child(small("Import a GLB in Assets first."));
        }
        if pages > 1 {
            menu = menu.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "gallery-assets-prev",
                        "←",
                        false,
                        cx,
                        move |s, cx| {
                            s.gallery.asset_pick_page = page.saturating_sub(1);
                            cx.notify();
                        },
                    ))
                    .child(small(format!("{} / {pages}", page + 1)))
                    .child(button(
                        "gallery-assets-next",
                        "→",
                        false,
                        cx,
                        move |s, cx| {
                            s.gallery.asset_pick_page = (page + 1).min(pages - 1);
                            cx.notify();
                        },
                    )),
            );
        }
        menu
    }

    fn gallery_start_character(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.gallery_can_edit() {
            return;
        }
        let Some(root) = self.gallery.root.clone() else {
            return;
        };
        self.import_busy = true;
        self.status = Some("Opening the linked character and preparing its references…".into());
        cx.notify();
        let project = root.clone();
        let id = id.to_owned();
        let book = self.gallery.book.clone();
        let task = cx
            .background_executor()
            .spawn(async move { book.start_character(&root, &id) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |studio, cx| {
                studio.import_busy = false;
                if studio.catalog_root.as_ref() != Some(&project) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((book, catalog, notice)) => {
                        studio.gallery.book = book;
                        studio.catalog = catalog;
                        studio.catalog_reviews =
                            crate::characters::summaries(&studio.catalog, &project);
                        studio.open_characters(cx);
                        studio.status = notice;
                    }
                    Err(error) => studio.status = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn gallery_text_box(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (edit, text) = self.gallery.editing.as_ref()?;
        let focus = self.gallery.edit_focus.as_ref()?;
        Some(
            panel()
                .p_3()
                .gap_2()
                .flex_shrink_0()
                .child(title(edit.label()))
                .child(
                    div()
                        .id("gallery-editor")
                        .track_focus(focus)
                        .min_h(px(40.))
                        .max_h(px(125.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(rgb(LINE))
                        .p_2()
                        .child(if text.is_empty() {
                            "Enter text or paste from clipboard".to_owned()
                        } else {
                            text.clone()
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, _| {
                                if let Some(focus) = &s.gallery.edit_focus {
                                    w.focus(focus);
                                }
                            }),
                        )
                        .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                            let k = &e.keystroke;
                            let ctrl = k.modifiers.control || k.modifiers.platform;
                            if k.key == "escape" {
                                s.gallery.editing = None;
                            } else if k.key == "enter" && !k.modifiers.shift {
                                s.gallery_finish(cx);
                            } else if let Some((edit, text)) = s.gallery.editing.as_mut() {
                                let multiline =
                                    matches!(edit, Edit::Description(_) | Edit::OpenPath(_));
                                if ctrl && k.key == "v" {
                                    if let Some(paste) =
                                        cx.read_from_clipboard().and_then(|i| i.text())
                                    {
                                        append(text, &paste, edit.max(), multiline);
                                    }
                                } else if ctrl && k.key == "u" {
                                    text.clear();
                                } else if k.key == "backspace" {
                                    text.pop();
                                } else if k.key == "enter" && multiline {
                                    append(text, "\n", edit.max(), true);
                                } else if !ctrl && !k.modifiers.alt {
                                    if let Some(ch) = k.key_char.as_ref() {
                                        append(text, ch, edit.max(), multiline);
                                    } else if k.key == "space" {
                                        append(text, " ", edit.max(), multiline);
                                    }
                                }
                            }
                            cx.stop_propagation();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button("gallery-edit-save", "Save", true, cx, |s, cx| {
                            s.gallery_finish(cx)
                        }))
                        .child(button(
                            "gallery-edit-clear",
                            "Clear text",
                            false,
                            cx,
                            |s, cx| {
                                if let Some((_, text)) = &mut s.gallery.editing {
                                    text.clear();
                                }
                                cx.notify();
                            },
                        ))
                        .child(button(
                            "gallery-edit-cancel",
                            "Cancel",
                            false,
                            cx,
                            |s, cx| {
                                s.gallery.editing = None;
                                cx.notify();
                            },
                        )),
                ),
        )
    }

    pub fn gallery_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        self.gallery_sync();
        if self.gallery.filter_focus.is_none() {
            self.gallery.filter_focus = Some(cx.focus_handle());
        }
        if self.gallery.edit_focus.is_none() {
            self.gallery.edit_focus = Some(cx.focus_handle());
        }
        if self.gallery.edit_focus_pending {
            self.gallery.edit_focus_pending = false;
            if let Some(focus) = self.gallery.edit_focus.clone() {
                window.defer(cx, move |w, _| w.focus(&focus));
            }
        }
        let banner = panel()
            .relative()
            .flex_shrink_0()
            .h(px(155.))
            .p_3()
            .child(ansi::cathedral())
            .child(div().text_size(px(30.)).child(t("Gallery", "Галерея")))
            .child(small(t("SOURCE ARTWORK / reference concepts", "ИСХОДНЫЕ ИЗОБРАЖЕНИЯ / концепты и референсы")));
        let Some(root) = self.gallery.root.clone() else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .gap_3()
                .child(banner)
                .child(
                    panel()
                        .p_4()
                        .child(small(t("Create or open a project to use the Gallery.", "Открой или создай проект, чтобы пользоваться Галереей."))),
                );
        };
        if let Some(error) = self.gallery.load_error.clone() {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .gap_3()
                .child(banner)
                .child(panel().p_4().gap_2().child(small(error)).child(button(
                    "gallery-retry-index",
                    t("Reload", "Обновить"),
                    true,
                    cx,
                    |s, cx| s.gallery_reload(cx),
                )));
        }
        let focus = self
            .gallery
            .filter_focus
            .as_ref()
            .expect("gallery filter focus initialized");
        let search = div()
            .id("gallery-search")
            .track_focus(focus)
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .px_2()
            .py_1()
            .border_1()
            .border_color(rgb(LINE))
            .child(if self.gallery.query.is_empty() {
                t("Search concepts", "Поиск концептов").to_owned()
            } else {
                self.gallery.query.clone()
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, _| {
                    if let Some(focus) = &s.gallery.filter_focus {
                        w.focus(focus);
                    }
                }),
            )
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                let k = &e.keystroke;
                s.gallery.page = 0;
                let query = &mut s.gallery.query;
                let ctrl = k.modifiers.control || k.modifiers.platform;
                if k.key == "escape" || (ctrl && k.key == "u") {
                    query.clear();
                } else if ctrl && k.key == "v" {
                    if let Some(paste) = cx.read_from_clipboard().and_then(|i| i.text()) {
                        append(query, &paste, 240, false);
                    }
                } else if k.key == "backspace" {
                    query.pop();
                } else if !ctrl && !k.modifiers.alt {
                    if let Some(ch) = k.key_char.as_ref() {
                        append(query, ch, 240, false);
                    } else if k.key == "space" {
                        append(query, " ", 240, false);
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let tools = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(search)
            .child(button(
                "gallery-active",
                t("Active", "Активные"),
                !self.gallery.archived,
                cx,
                |s, cx| {
                    s.gallery.archived = false;
                    s.gallery.page = 0;
                    s.gallery.remove_pending = None;
                    s.gallery_reselect();
                    cx.notify();
                },
            ))
            .child(button(
                "gallery-archived",
                t("Archived", "Архив"),
                self.gallery.archived,
                cx,
                |s, cx| {
                    s.gallery.archived = true;
                    s.gallery.page = 0;
                    s.gallery.remove_pending = None;
                    s.gallery_reselect();
                    cx.notify();
                },
            ))
            .child(button(
                "gallery-new",
                t("+ New concept", "+ Новый концепт"),
                false,
                cx,
                |s, cx| {
                    s.gallery_edit(Edit::New, String::new(), cx);
                },
            ))
            .child(button(
                "gallery-import",
                t("Import images", "Импорт изображений"),
                true,
                cx,
                |s, cx| s.gallery_picker(None, cx),
            ))
            .child(button(
                "gallery-open-path",
                t("Open path", "Открыть по пути"),
                false,
                cx,
                |s, cx| s.gallery_edit(Edit::OpenPath(None), String::new(), cx),
            ))
            .child(button("gallery-refresh", t("Reload", "Обновить"), false, cx, |s, cx| {
                s.gallery_reload(cx)
            }));

        let query = self.gallery.query.trim().to_lowercase();
        let filtered: Vec<_> = self
            .gallery
            .book
            .concepts
            .iter()
            .filter(|c| c.archived == self.gallery.archived)
            .filter(|c| {
                query.is_empty()
                    || c.name.to_lowercase().contains(&query)
                    || c.description.to_lowercase().contains(&query)
            })
            .collect();
        let mut grid = div()
            .id("gallery-grid")
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_2();
        const PAGE_ITEMS: usize = 24;
        let page_count = filtered.len().div_ceil(PAGE_ITEMS).max(1);
        let page = self.gallery.page.min(page_count - 1);
        let start = page * PAGE_ITEMS;
        let end = (start + PAGE_ITEMS).min(filtered.len());
        let shown = &filtered[start..end];
        for concepts in shown.chunks(2) {
            let mut row = div().flex().gap_2().flex_shrink_0();
            for c in concepts {
                row = row.child(self.gallery_tile(c, &root, cx));
            }
            if concepts.len() == 1 {
                row = row.child(div().flex_1().min_w_0());
            }
            grid = grid.child(row);
        }
        if filtered.is_empty() {
            grid = grid.child(panel().p_4().child(small(if self.gallery.archived {
                t("No matching archived concepts.", "В архиве ничего не найдено.")
            } else {
                t("No matching concepts. Import one or more images as a set, or create a concept first.", "Концепты не найдены. Импортируй изображения набором или создай концепт.")
            })));
        }

        let detail = self
            .gallery
            .selected
            .as_deref()
            .and_then(|id| self.gallery.book.get(id))
            .filter(|card| card.archived == self.gallery.archived)
            .map(|card| self.gallery_detail(card, &root, cx));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .child(banner)
            .child(tools)
            .children(self.gallery_text_box(cx))
            .children((page_count > 1).then(|| {
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "gallery-page-prev",
                        t("← Previous", "← Назад"),
                        false,
                        cx,
                        move |s, cx| {
                            s.gallery.page = page.saturating_sub(1);
                            cx.notify();
                        },
                    ))
                    .child(small(format!("{} {} / {}", t("Page", "Страница"), page + 1, page_count)))
                    .child(button(
                        "gallery-page-next",
                        t("Next →", "Дальше →"),
                        false,
                        cx,
                        move |s, cx| {
                            s.gallery.page = (page + 1).min(page_count - 1);
                            cx.notify();
                        },
                    ))
            }))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .flex_1()
                    .min_h_0()
                    .child(grid)
                    .children(detail),
            )
    }

    fn gallery_tile(&self, c: &Concept, root: &std::path::Path, cx: &mut Context<Self>) -> Div {
        let active = self.gallery.selected.as_deref() == Some(&c.id);
        let id = c.id.clone();
        let path = c
            .images
            .first()
            .and_then(|image| Gallery::preview_path(root, image));
        let tile = div()
            .id(SharedString::from(format!("gallery-tile-{}", c.id)))
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .min_w_0()
            .p_2()
            .cursor_pointer()
            .border_1()
            .border_color(rgb(if active { WHITE } else { LINE }))
            .bg(rgb(if active { 0x242424 } else { 0x121212 }))
            .hover(|d| d.bg(rgb(0x282828)))
            .child(div().h(px(156.)).child(Self::photo(path, "No image", true)))
            .child(div().text_size(px(14.)).truncate().child(c.name.clone()))
            .child(small(format!(
                "{} reference{}  /  {}",
                c.images.len(),
                if c.images.len() == 1 { "" } else { "s" },
                if c.character_id.is_some() {
                    "CHARACTER LINKED"
                } else if c.archived {
                    "ARCHIVED"
                } else {
                    "CONCEPT"
                }
            )))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.gallery.selected = Some(id.clone());
                s.gallery.image = 0;
                s.gallery.editing = None;
                s.gallery.remove_pending = None;
                s.gallery.asset_pick = None;
                cx.notify();
            }));
        div().flex().flex_1().min_w_0().child(tile)
    }

    fn gallery_detail(&self, c: &Concept, root: &std::path::Path, cx: &mut Context<Self>) -> Div {
        let image_index = self.gallery.image.min(c.images.len().saturating_sub(1));
        let current = c.images.get(image_index);
        let path = current.and_then(|image| Gallery::preview_path(root, image));
        let id = c.id.clone();
        let id_open = id.clone();
        let id_attach = id.clone();
        let id_rename = id.clone();
        let id_desc = id.clone();
        let id_archive = id.clone();
        let id_path = id.clone();
        let label = c.name.clone();
        let description = c.description.clone();
        let archived = c.archived;
        let count = c.images.len();
        let mut details = div()
            .id("gallery-details")
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .w(px(326.))
            .min_h_0()
            .flex_shrink_0()
            .gap_2();
        let mut content = panel().p_3().gap_2().child(title(c.name.clone())).child(
            div()
                .h(px(224.))
                .child(Self::photo(path, "Source image not attached", false)),
        );
        if count > 0 {
            content = content.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "gallery-image-prev",
                        "←",
                        false,
                        cx,
                        move |s, cx| {
                            s.gallery.image = (s.gallery.image + count - 1) % count;
                            s.gallery.remove_pending = None;
                            s.gallery.asset_pick = None;
                            cx.notify();
                        },
                    ))
                    .child(small(format!("{} / {}", image_index + 1, count)))
                    .child(button(
                        "gallery-image-next",
                        "→",
                        false,
                        cx,
                        move |s, cx| {
                            s.gallery.image = (s.gallery.image + 1) % count;
                            s.gallery.remove_pending = None;
                            s.gallery.asset_pick = None;
                            cx.notify();
                        },
                    )),
            );
        }
        if let Some(image) = current {
            content = content.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(image.name.clone()),
            );
        }
        content = content.child(small(if c.description.is_empty() {
            "No description yet.".to_owned()
        } else {
            c.description.clone()
        }));
        if !archived
            && self.project.is_some()
            && let Some(image) = current
        {
            let choice = AssetPick {
                concept: c.id.clone(),
                revision: c.revision,
                image: image.sha256.clone(),
            };
            if self.gallery.asset_pick.as_ref() == Some(&choice) {
                details = details.child(content.child(self.gallery_asset_targets(choice, cx)));
                return div().flex().flex_col().h_full().min_h_0().child(details);
            }
            let source_concept = c.clone();
            let frame = image.sha256.clone();
            content = content.child(
                div().flex().gap_1().children(
                    [
                        (crate::asset_studio_jobs::Mode::Composite, "Composite"),
                        (crate::asset_studio_jobs::Mode::PropSet, "Prop Set"),
                    ]
                    .map(|(mode, label)| {
                        let concept = source_concept.clone();
                        let sha = frame.clone();
                        button(
                            SharedString::from(format!("gallery-new-studio-{label}")),
                            label,
                            false,
                            cx,
                            move |s, cx| {
                                if s.gallery_can_edit()
                                    && s.gallery.selected.as_deref() == Some(&concept.id)
                                    && s.gallery
                                        .book
                                        .get(&concept.id)
                                        .and_then(|c| c.images.get(s.gallery.image))
                                        .is_some_and(|image| image.sha256 == sha)
                                {
                                    s.new_studio_job_from_gallery(
                                        concept.clone(),
                                        sha.clone(),
                                        mode,
                                        cx,
                                    );
                                }
                            },
                        )
                        .into_any_element()
                    }),
                ),
            );
            content = content.child(button(
                "gallery-attach-to-asset",
                "Attach to asset…",
                false,
                cx,
                move |s, cx| {
                    if s.gallery_can_edit() {
                        s.gallery.asset_pick = Some(choice.clone());
                        s.gallery.asset_pick_page = 0;
                        cx.notify();
                    }
                },
            ));
        }
        if !archived {
            content = content
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "gallery-rename",
                            "Rename",
                            false,
                            cx,
                            move |s, cx| {
                                s.gallery_edit(Edit::Name(id_rename.clone()), label.clone(), cx)
                            },
                        ))
                        .child(button(
                            "gallery-describe",
                            "Edit description",
                            false,
                            cx,
                            move |s, cx| {
                                s.gallery_edit(
                                    Edit::Description(id_desc.clone()),
                                    description.clone(),
                                    cx,
                                )
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "gallery-add-images",
                            "+ Add images",
                            false,
                            cx,
                            move |s, cx| s.gallery_picker(Some(id_attach.clone()), cx),
                        ))
                        .child(button(
                            "gallery-add-path",
                            "Add by path",
                            false,
                            cx,
                            move |s, cx| {
                                s.gallery_edit(
                                    Edit::OpenPath(Some(id_path.clone())),
                                    String::new(),
                                    cx,
                                )
                            },
                        )),
                );
            if let Some(image) = current {
                let sha = image.sha256.clone();
                let pending = self.gallery.remove_pending.as_ref() == Some(&sha);
                content = content.child(button(
                    "gallery-detach-image",
                    if pending {
                        "Confirm detach image"
                    } else {
                        "Detach image"
                    },
                    false,
                    cx,
                    move |s, cx| s.gallery_detach_image(&id, &sha, cx),
                ));
            }
            if count > 0 || c.character_id.is_some() {
                content = content.child(button(
                    "gallery-start-character",
                    if c.character_id.is_some() {
                        "Open linked character"
                    } else {
                        "Start character"
                    },
                    true,
                    cx,
                    move |s, cx| s.gallery_start_character(&id_open, cx),
                ));
            }
        }
        content = content.child(button(
            "gallery-archive-card",
            if archived {
                "Restore concept"
            } else {
                "Archive concept"
            },
            false,
            cx,
            move |s, cx| s.gallery_set_archived(&id_archive, !archived, cx),
        ));
        details = details.child(content);
        // Keep the scroll container intact when the selected concept changes.
        div().flex().flex_col().h_full().min_h_0().child(details)
    }
}

fn append(value: &mut String, input: &str, max: usize, multiline: bool) {
    let remaining = max.saturating_sub(value.chars().count());
    value.extend(
        input
            .chars()
            .filter(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\t')))
            .take(remaining),
    );
}
