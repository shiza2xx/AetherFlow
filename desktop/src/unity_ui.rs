use crate::{
    LINE, Page, Studio, ansi, button, panel, small, title,
    unity_report::{
        self as reports, Book, Category, Edit, Media, Preview, Replacement, Report, Role,
    },
};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, PathPromptOptions, SharedString, Window,
    div, prelude::*, px, rgb,
};
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Images,
    Video,
    History,
}
#[derive(Clone)]
enum Input {
    New,
    Search,
    Name,
    Summary,
    UnityFolder,
    Checks,
    Links,
    Replace(Role, Option<String>),
    Reason(Role, Option<String>, PathBuf),
    Missing(Role),
    Manifest,
    Export,
}

impl Input {
    fn title(&self, language: crate::locale::Language) -> &'static str {
        let t = |en, ru| language.text(en, ru);
        match self {
            Self::New => t("New Unity report", "Новый отчёт Unity"),
            Self::Search => t("Search Unity reports", "Поиск отчётов Unity"),
            Self::Name => t("Report title", "Название отчёта"),
            Self::Summary => t("Report summary", "Краткое описание"),
            Self::UnityFolder => t("Unity project folder", "Папка проекта Unity"),
            Self::Checks => t("Reported checks · one per line", "Проверки, по одной на строку"),
            Self::Links => t("Planner task IDs · comma or newline separated", "ID задач: через запятую или по одному на строку"),
            Self::Replace(_, _) => t("Evidence file", "Файл с результатом проверки"),
            Self::Reason(_, _, _) => t("Reason for replacing evidence", "Причина замены файла"),
            Self::Missing(_) => t("Reason this evidence is missing", "Почему файл отсутствует"),
            Self::Manifest => t("Unity report manifest JSON", "Манифест отчёта Unity (JSON)"),
            Self::Export => t("Export report to folder", "Экспортировать отчёт в папку"),
        }
    }
    fn multiline(&self) -> bool {
        matches!(
            self,
            Self::Summary | Self::Checks | Self::Links | Self::Reason(..) | Self::Missing(..)
        )
    }
    fn picker(&self) -> Option<(bool, bool)> {
        match self {
            Self::UnityFolder | Self::Export => Some((false, true)),
            Self::Manifest | Self::Replace(..) => Some((true, false)),
            _ => None,
        }
    }
}

struct Entry {
    field: Input,
    value: String,
    focus: FocusHandle,
    fresh: bool,
}

#[derive(Default)]
pub struct UnityUi {
    root: Option<PathBuf>,
    book: Book,
    selected: Option<String>,
    mode: Mode,
    view: usize,
    archived: bool,
    query: String,
    note: Option<String>,
    entry: Option<Entry>,
    preview: Option<Preview>,
    frame: usize,
    playing: bool,
    play_id: u64,
}

impl UnityUi {
    pub(crate) fn remote_navigation_blocked(&self) -> bool {
        self.entry.is_some() || self.playing
    }

    fn selected(&self) -> Option<&Report> {
        self.selected.as_deref().and_then(|id| self.book.get(id))
    }
    fn reload(&mut self) {
        let Some(root) = &self.root else {
            return;
        };
        match Book::open(root) {
            Ok(book) => {
                self.book = book;
                if self.selected().is_none() {
                    self.selected = None;
                }
            }
            Err(e) => self.fail(e),
        }
    }
    fn fail(&mut self, note: String) {
        self.note = Some(note);
    }
    fn stop(&mut self) {
        self.playing = false;
        self.play_id = self.play_id.wrapping_add(1);
    }
    fn clear_preview(&mut self) {
        self.stop();
        self.preview = None;
        self.frame = 0;
    }
    pub fn pause_for_navigation(&mut self) {
        self.stop();
        self.entry = None;
    }
    fn load_scope(&mut self, root: Option<PathBuf>) {
        if self.root != root {
            *self = Self {
                root,
                ..Default::default()
            };
            self.reload();
        }
    }
}

enum Job {
    Create(String),
    Edit(String, u64, Edit),
    Manifest(PathBuf),
    Replace(Replacement),
    Export(String, PathBuf),
    Preview(Option<Media>, Option<Media>),
}
enum Done {
    Report(Report),
    Export(PathBuf),
    Preview(Preview),
}

fn ids(root: &std::path::Path) -> Result<Vec<String>, String> {
    Ok(crate::plan::Board::load(root)?
        .tasks
        .into_iter()
        .map(|t| t.id.to_string())
        .collect())
}

impl Studio {
    fn unity_job(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.unity_ui.root.clone() else {
            return;
        };
        let preview_target = self
            .unity_ui
            .selected()
            .map(|report| (report.id.clone(), report.revision, self.unity_ui.view));
        self.unity_ui.stop();
        self.import_busy = true;
        self.unity_ui.note = Some(
            match job {
                Job::Preview(..) => "Decoding selected video evidence…",
                Job::Manifest(..) => "Validating and copying manifest evidence…",
                Job::Replace(..) => "Validating and copying evidence…",
                Job::Export(..) => "Verifying and exporting the report…",
                _ => "Saving report…",
            }
            .into(),
        );
        cx.notify();
        let working_root = root.clone();
        let task = cx.background_executor().spawn(async move {
            match job {
                Job::Create(name) => reports::create_draft(&working_root, name).map(Done::Report),
                Job::Edit(id, rev, edit) => {
                    if let Edit::Tasks(ref requested) = edit {
                        let known = ids(&working_root)?;
                        if requested.iter().any(|id| !known.contains(id)) {
                            return Err("A linked task is not in this project.".into());
                        }
                    }
                    reports::edit(&working_root, &id, rev, edit).map(Done::Report)
                }
                Job::Manifest(path) => {
                    let request = reports::read_manifest(&path)?;
                    let known = if request.task_ids.is_empty() {
                        vec![]
                    } else {
                        ids(&working_root)?
                    };
                    reports::publish(&working_root, request, &known).map(|r| Done::Report(r.report))
                }
                Job::Replace(req) => {
                    reports::replace(&working_root, req).map(|r| Done::Report(r.report))
                }
                Job::Export(id, path) => {
                    reports::export(&working_root, &id, &path).map(Done::Export)
                }
                Job::Preview(before, after) => {
                    reports::preview(&working_root, before, after).map(Done::Preview)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |studio, cx| {
                studio.import_busy = false;
                if studio.unity_ui.root.as_ref() != Some(&root) {
                    cx.notify();
                    return;
                }
                let ui = &mut studio.unity_ui;
                match result {
                    Ok(Done::Report(report)) => {
                        let next_id = report.id.clone();
                        if ui.selected.as_ref() != Some(&next_id) {
                            ui.mode = Mode::Images;
                            ui.view = 0;
                        }
                        ui.selected = Some(next_id);
                        ui.clear_preview();
                        ui.note = Some("Unity report saved.".into());
                        ui.reload();
                        ui.archived = report.archived;
                    }
                    Ok(Done::Export(path)) => {
                        ui.note = Some(format!("Report exported: {}", path.display()));
                    }
                    Ok(Done::Preview(preview)) => {
                        let still_selected = ui.mode == Mode::Video
                            && ui.selected().is_some_and(|report| {
                                preview_target.as_ref().is_some_and(|(id, rev, view)| {
                                    &report.id == id && report.revision == *rev && ui.view == *view
                                })
                            });
                        if !still_selected {
                            ui.note = None;
                            cx.notify();
                            return;
                        }
                        ui.frame = 0;
                        ui.preview = Some(preview);
                        ui.note =
                            Some("Synchronized visual preview · source files unchanged.".into());
                    }
                    Err(e) => ui.fail(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unity_edit(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if let Some(r) = self.unity_ui.selected() {
            self.unity_job(Job::Edit(r.id.clone(), r.revision, edit), cx);
        }
    }
    fn unity_begin(&mut self, field: Input, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let current = self.unity_ui.selected();
        let value = match (&field, current) {
            (Input::Search, _) => self.unity_ui.query.clone(),
            (Input::Name, Some(r)) => r.name.clone(),
            (Input::Summary, Some(r)) => r.summary.clone(),
            (Input::UnityFolder, Some(r)) => r
                .unity_project_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            (Input::Links, Some(r)) => r.task_ids.join(", "),
            (Input::Checks, Some(r)) => r.checks.join("\n"),
            (Input::Missing(role), Some(r)) => {
                r.missing_evidence.get(role).cloned().unwrap_or_default()
            }
            _ => String::new(),
        };
        self.unity_ui.stop();
        self.unity_ui.entry = Some(Entry {
            field,
            value,
            focus: cx.focus_handle(),
            fresh: true,
        });
        cx.notify();
    }
    pub fn focus_unity_entry(&mut self, window: &mut Window) {
        if let Some(e) = &mut self.unity_ui.entry {
            if e.fresh {
                e.fresh = false;
                let focus = e.focus.clone();
                window.focus(&focus);
            }
        }
    }
    fn unity_paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|x| x.text()) {
            if let Some(e) = &mut self.unity_ui.entry {
                e.value = text.chars().take(8192).collect();
                cx.notify();
            }
        }
    }
    fn unity_key(&mut self, key: &KeyDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(e) = &mut self.unity_ui.entry else {
            return;
        };
        let k = &key.keystroke;
        let ctrl = k.modifiers.control || k.modifiers.platform;
        match k.key.as_str() {
            "escape" => self.unity_ui.entry = None,
            "enter" if k.modifiers.shift && e.field.multiline() => e.value.push('\n'),
            "enter" => return self.unity_submit(cx),
            "v" if ctrl => return self.unity_paste(cx),
            "a" if ctrl => e.value.clear(),
            "backspace" => {
                e.value.pop();
            }
            _ if !ctrl && !k.modifiers.alt && e.value.len() < 16_384 => {
                if let Some(c) = &k.key_char {
                    e.value.push_str(c);
                } else if k.key == "space" {
                    e.value.push(' ');
                }
            }
            _ => (),
        }
        cx.notify();
    }
    fn unity_pick(&mut self, cx: &mut Context<Self>) {
        let Some((files, directories)) =
            self.unity_ui.entry.as_ref().and_then(|e| e.field.picker())
        else {
            return;
        };
        let expected = self.unity_ui.entry.as_ref().unwrap().focus.clone();
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories,
            multiple: false,
            prompt: Some("Choose local path".into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = reply.await;
            let _ = this.update(cx, |s, cx| {
                if s.page != Page::Unity {
                    return;
                }
                let Some(e) = &mut s.unity_ui.entry else {
                    return;
                };
                if e.focus != expected {
                    return;
                }
                if let Ok(Ok(Some(result))) = answer {
                    if let Some(p) = result.first() {
                        e.value = p.to_string_lossy().into_owned();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unity_submit(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.unity_ui.entry.take() else {
            return;
        };
        let value = entry.value.trim().to_owned();
        if value.is_empty()
            && !matches!(
                entry.field,
                Input::Search | Input::Checks | Input::Links | Input::Summary
            )
        {
            self.unity_ui.entry = Some(entry);
            self.unity_ui.fail("Fill in the requested value.".into());
            cx.notify();
            return;
        }
        let path = || PathBuf::from(value.trim_matches('"'));
        match entry.field {
            Input::New => self.unity_job(Job::Create(value), cx),
            Input::Search => {
                self.unity_ui.query = value;
                cx.notify();
            }
            Input::Name => self.unity_edit(Edit::Name(value), cx),
            Input::Summary => self.unity_edit(Edit::Summary(value), cx),
            Input::UnityFolder => self.unity_edit(Edit::ProjectPath(path()), cx),
            Input::Checks => self.unity_edit(
                Edit::Checks(
                    value
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                ),
                cx,
            ),
            Input::Links => self.unity_edit(
                Edit::Tasks(
                    value
                        .split([',', '\n'])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                ),
                cx,
            ),
            Input::Missing(role) => self.unity_edit(Edit::Missing(role, value), cx),
            Input::Manifest => self.unity_job(Job::Manifest(path()), cx),
            Input::Export => {
                if let Some(r) = self.unity_ui.selected() {
                    self.unity_job(Job::Export(r.id.clone(), path()), cx);
                }
            }
            Input::Replace(role, view) => {
                let attached = self.unity_ui.selected().is_some_and(|r| {
                    view.as_ref().map_or_else(
                        || r.evidence.contains_key(&role),
                        |id| {
                            r.video_views
                                .iter()
                                .find(|v| &v.id == id)
                                .is_some_and(|v| v.evidence.contains_key(&role))
                        },
                    )
                });
                if attached {
                    self.unity_begin(Input::Reason(role, view, path()), cx);
                } else {
                    self.unity_attach(
                        role,
                        view,
                        path(),
                        "Attached in the native Unity report.".into(),
                        cx,
                    );
                }
            }
            Input::Reason(role, view, path) => self.unity_attach(role, view, path, value, cx),
        }
    }

    fn unity_attach(
        &mut self,
        role: Role,
        view_id: Option<String>,
        path: PathBuf,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(report) = self.unity_ui.selected() {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            self.unity_job(
                Job::Replace(Replacement {
                    id: report.id.clone(),
                    expected_revision: report.revision,
                    role,
                    path,
                    reason,
                    idempotency_key: format!("native-ui-{}-{nonce}", report.revision),
                    view_id,
                }),
                cx,
            );
        }
    }

    fn unity_play(&mut self, cx: &mut Context<Self>) {
        if self.unity_ui.playing {
            self.unity_ui.stop();
            cx.notify();
            return;
        }
        let Some(preview) = &self.unity_ui.preview else {
            return;
        };
        let total = preview.before.len().max(preview.after.len());
        if self.unity_ui.frame + 1 >= total {
            self.unity_ui.frame = 0;
        }
        self.unity_ui.playing = true;
        self.unity_ui.play_id = self.unity_ui.play_id.wrapping_add(1);
        let token = self.unity_ui.play_id;
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let tick = Duration::from_millis(1000 / reports::PREVIEW_FPS);
            loop {
                timer.timer(tick).await;
                let active = this.update(cx, |s, cx| {
                    let ui = &mut s.unity_ui;
                    if s.page != Page::Unity
                        || !ui.playing
                        || ui.play_id != token
                        || ui.mode != Mode::Video
                    {
                        return false;
                    }
                    let Some(preview) = &ui.preview else {
                        return false;
                    };
                    let len = preview.before.len().max(preview.after.len());
                    ui.frame = (ui.frame + 1).min(len.saturating_sub(1));
                    if ui.frame + 1 >= len {
                        ui.stop();
                    }
                    cx.notify();
                    ui.playing
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn unity_seek(&mut self, offset: isize, cx: &mut Context<Self>) {
        let ui = &mut self.unity_ui;
        if let Some(p) = &ui.preview {
            let end = p.before.len().max(p.after.len()).saturating_sub(1);
            ui.frame = ui.frame.saturating_add_signed(offset).min(end);
        }
        cx.notify();
    }

    fn unity_entry_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = |en, ru| self.language.text(en, ru);
        let e = self.unity_ui.entry.as_ref()?;
        let excerpt = if e.value.chars().count() > 500 {
            let tail = e
                .value
                .chars()
                .rev()
                .take(500)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            format!("…{tail}")
        } else if e.value.is_empty() {
            t("Type or paste…", "Введи или вставь…").into()
        } else {
            e.value.clone()
        };
        let mut actions = div()
            .flex()
            .gap_2()
            .child(button("unity-entry-paste", t("Paste", "Вставить"), false, cx, |s, cx| {
                s.unity_paste(cx)
            }))
            .child(button(
                "unity-entry-confirm",
                t("Confirm", "Подтвердить"),
                true,
                cx,
                |s, cx| s.unity_submit(cx),
            ))
            .child(button(
                "unity-entry-cancel",
                t("Cancel", "Отменить"),
                false,
                cx,
                |s, cx| {
                    s.unity_ui.entry = None;
                    cx.notify();
                },
            ));
        if e.field.picker().is_some() {
            actions = actions.child(button(
                "unity-entry-browse",
                t("Browse…", "Обзор…"),
                false,
                cx,
                |s, cx| s.unity_pick(cx),
            ));
        }
        Some(
            panel()
                .p_3()
                .gap_2()
                .child(title(e.field.title(self.language)))
                .child(small(if e.field.multiline() {
                    t("Enter saves · Shift+Enter adds a line · Esc cancels", "Enter сохраняет, Shift+Enter добавляет строку, Esc отменяет")
                } else {
                    t("Enter confirms · Esc cancels", "Enter подтверждает, Esc отменяет")
                }))
                .child(
                    div()
                        .id("unity-entry-field")
                        .track_focus(&e.focus)
                        .border_1()
                        .border_color(rgb(LINE))
                        .p_2()
                        .max_h(px(92.))
                        .overflow_hidden()
                        .child(excerpt)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, _| {
                                if let Some(e) = &s.unity_ui.entry {
                                    w.focus(&e.focus);
                                }
                            }),
                        )
                        .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| s.unity_key(e, cx))),
                )
                .child(actions),
        )
    }

    pub fn unity_page(&mut self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        let root = self.project.as_ref().map(|p| p.root.clone());
        self.unity_ui.load_scope(root.clone());
        let Some(root) = root else {
            return panel()
                .size_full()
                .p_5()
                .gap_3()
                .child(title(t("Unity Activity", "Отчёты Unity")))
                .child(small(
                    t("Open a native project to record Unity reports and evidence.", "Открой проект AetherFlow, чтобы сохранять отчёты Unity и материалы проверки."),
                ))
                .child(button(
                    "unity-projects",
                    t("Open Projects", "Открыть проекты"),
                    true,
                    cx,
                    |s, cx| s.navigate(Page::Projects, cx),
                ));
        };
        let report = self.unity_ui.selected().cloned();
        let scroll = div()
            .id("unity-report-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll();
        let mut content = div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .children(self.unity_entry_panel(cx))
            .children(self.unity_ui.note.as_ref().map(|note| {
                panel()
                    .p_2()
                    .gap_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(
                        self.import_busy
                            .then(|| crate::motion::busy_bar("unity-import-busy", self.animate)),
                    )
                    .child(small(note.clone()))
            }));
        if let Some(report) = report {
            content = content.child(scroll.child(self.unity_report_document(&root, &report, cx)));
        } else {
            content = content.child(scroll.child(self.unity_report_list(cx)));
        }
        content
    }

    fn unity_report_list(&self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        let ui = &self.unity_ui;
        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                panel()
                    .p_4()
                    .gap_2()
                    .relative()
                    .min_h(px(146.))
                    .child(ansi::cathedral())
                    .child(div().text_size(px(28.)).child(t("Unity Activity", "Отчёты Unity")))
                    .child(small(t("SHADERS / MECHANICS / SCENES / FIXES", "ШЕЙДЕРЫ / МЕХАНИКИ / СЦЕНЫ / ИСПРАВЛЕНИЯ")))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button("unity-new", t("[+] New report", "[+] Новый отчёт"), true, cx, |s, cx| {
                                s.unity_begin(Input::New, cx)
                            }))
                            .child(button(
                                "unity-import",
                                t("Import manifest", "Импорт манифеста"),
                                false,
                                cx,
                                |s, cx| s.unity_begin(Input::Manifest, cx),
                            ))
                            .child(button(
                                "unity-search",
                                t("Search reports", "Поиск отчётов"),
                                false,
                                cx,
                                |s, cx| s.unity_begin(Input::Search, cx),
                            ))
                            .child(button("unity-reload", t("Refresh", "Обновить"), false, cx, |s, cx| {
                                s.unity_ui.reload();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                panel()
                    .p_3()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(button(
                        "unity-active",
                        t("Active", "Активные"),
                        !ui.archived,
                        cx,
                        |s, cx| {
                            s.unity_ui.archived = false;
                            cx.notify();
                        },
                    ))
                    .child(button(
                        "unity-archive",
                        t("Archive", "Архив"),
                        ui.archived,
                        cx,
                        |s, cx| {
                            s.unity_ui.archived = true;
                            cx.notify();
                        },
                    ))
                    .children(
                        (!ui.query.is_empty()).then(|| small(format!("{}: {}", t("Search", "Поиск"), ui.query))),
                    ),
            );
        let query = ui.query.to_lowercase();
        let filtered = ui
            .book
            .reports
            .iter()
            .filter(|r| r.archived == ui.archived && r.matches_query(&query))
            .collect::<Vec<_>>();
        if filtered.is_empty() {
            content=content.child(panel().p_4().gap_1()
                .child(title(if ui.archived{t("No archived reports", "В архиве нет отчётов")}else{t("No matching Unity reports", "Подходящих отчётов Unity нет")}))
                .child(small(t("Record the change and attach real before/after evidence without touching original files.", "Опиши изменение и приложи материалы «до» и «после». Исходные файлы не изменятся."))));
        }
        for r in filtered {
            let id = r.id.clone();
            content = content.child(
                panel()
                    .id(SharedString::from(format!("unity-row-{}", id)))
                    .p_3()
                    .gap_1()
                    .hover(|el| el.bg(rgb(0x171717)))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(title(r.name.clone()))
                            .child(small(format!(
                                "{} / {} / rev {}",
                                r.category.label(),
                                if r.draft { t("Draft", "Черновик") } else { t("Recorded", "Записан") },
                                r.revision
                            ))),
                    )
                    .children(
                        (!r.summary.is_empty())
                            .then(|| small(r.summary.chars().take(140).collect::<String>())),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.unity_ui.selected = Some(id.clone());
                        s.unity_ui.clear_preview();
                        s.unity_ui.mode = Mode::Images;
                        s.unity_ui.view = 0;
                        s.unity_ui.note = None;
                        cx.notify();
                    })),
            );
        }
        content
    }

    fn unity_report_document(
        &self,
        root: &std::path::Path,
        r: &Report,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let ui = &self.unity_ui;
        let archived = r.archived;
        let mut content = div().flex().flex_col().gap_3().child(
            panel()
                .p_4()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(button(
                            "unity-list",
                            t("← All reports", "← Все отчёты"),
                            false,
                            cx,
                            |s, cx| {
                                s.unity_ui.selected = None;
                                s.unity_ui.clear_preview();
                                s.unity_ui.note = None;
                                cx.notify();
                            },
                        ))
                        .child(button(
                            "unity-export",
                            t("Export HTML bundle", "Экспорт HTML"),
                            false,
                            cx,
                            |s, cx| s.unity_begin(Input::Export, cx),
                        ))
                        .child(button(
                            "unity-archive-doc",
                            if archived {
                                t("Restore report", "Восстановить отчёт")
                            } else {
                                t("Archive report", "Архивировать отчёт")
                            },
                            false,
                            cx,
                            move |s, cx| s.unity_edit(Edit::Archive(!archived), cx),
                        ))
                        .children(r.draft.then(|| {
                            button("unity-record", t("Mark recorded", "Завершить отчёт"), true, cx, |s, cx| {
                                s.unity_edit(Edit::Record, cx)
                            })
                        })),
                )
                .child(div().text_size(px(27.)).child(r.name.clone()))
                .child(small(format!(
                    "{} / {} / {} {}",
                    r.category.label(),
                    if r.draft { t("DRAFT", "ЧЕРНОВИК") } else { t("RECORDED", "ЗАВЕРШЁН") },
                    t("revision", "версия"),
                    r.revision
                )))
                .children(
                    r.unity_project_path
                        .as_ref()
                        .map(|p| small(format!("{}: {}", t("Unity project", "Проект Unity"), p.display()))),
                )
                .children((!r.summary.is_empty()).then(|| div().child(r.summary.clone())))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(button("unity-edit-name", t("Title", "Название"), false, cx, |s, cx| {
                            s.unity_begin(Input::Name, cx)
                        }))
                        .child(button(
                            "unity-edit-summary",
                            t("Summary", "Описание"),
                            false,
                            cx,
                            |s, cx| s.unity_begin(Input::Summary, cx),
                        ))
                        .child(button(
                            "unity-edit-folder",
                            t("Unity folder", "Папка Unity"),
                            false,
                            cx,
                            |s, cx| s.unity_begin(Input::UnityFolder, cx),
                        ))
                        .child(button("unity-edit-checks", t("Checks", "Проверки"), false, cx, |s, cx| {
                            s.unity_begin(Input::Checks, cx)
                        }))
                        .child(button(
                            "unity-edit-links",
                            t("Link planner tasks", "Привязать задачи"),
                            false,
                            cx,
                            |s, cx| s.unity_begin(Input::Links, cx),
                        )),
                ),
        );
        let mut cats = panel()
            .p_2()
            .gap_2()
            .flex_row()
            .flex_wrap()
            .child(small(t("CATEGORY", "КАТЕГОРИЯ")));
        for cat in Category::ALL {
            cats = cats.child(button(
                ("unity-category", cat as usize),
                cat.label(),
                r.category == cat,
                cx,
                move |s, cx| s.unity_edit(Edit::Category(cat), cx),
            ));
        }
        content = content.child(cats);
        if !r.checks.is_empty() {
            content = content.child(
                panel()
                    .p_3()
                    .gap_1()
                    .child(title(t("Reported checks", "Проверки")))
                    .children(r.checks.iter().map(|c| small(format!("[·] {c}")))),
            );
        }
        if !r.task_ids.is_empty() {
            let board = crate::plan::Board::load(root).ok();
            let links = r.task_ids.iter().enumerate().map(|(i, id)| {
                let Some(native) = id.parse::<crate::plan::Id>().ok() else {
                    return small(id.clone());
                };
                let Some(task) = board.as_ref().and_then(|b| b.task(native)) else {
                    return small(format!("#{id} / unavailable"));
                };
                div().child(button(
                    ("unity-task-link", i),
                    format!("#{id} {}", task.name),
                    false,
                    cx,
                    move |s, cx| {
                        s.unity_ui.pause_for_navigation();
                        s.open_planner_task(native, cx);
                    },
                ))
            });
            content = content.child(
                panel()
                    .p_3()
                    .gap_1()
                    .child(title(t("Planner tasks", "Задачи плана")))
                    .children(links),
            );
        }
        let mut modes = panel().p_2().flex_row().gap_2();
        for (i, (mode, label)) in [
            (Mode::Images, "Before / after"),
            (Mode::Video, "Video views"),
            (Mode::History, t("Evidence history", "История файлов отчёта")),
        ]
        .into_iter()
        .enumerate()
        {
            modes = modes.child(button(
                ("unity-view-mode", i),
                label,
                ui.mode == mode,
                cx,
                move |s, cx| {
                    s.unity_ui.stop();
                    s.unity_ui.mode = mode;
                    cx.notify();
                },
            ));
        }
        content = content.child(modes);
        match ui.mode {
            Mode::Images => {
                let mut panes = div().flex().min_w_0().gap_2();
                for role in Role::IMAGE_PAIR {
                    let media = r.evidence.get(&role);
                    let path = media.map(|m| root.join(m.relative_path()));
                    panes = panes.child(self.unity_media_pane(
                        role,
                        None,
                        media,
                        path,
                        r.missing_evidence.get(&role),
                        cx,
                    ));
                }
                content = content.child(panes);
                if r.evidence.contains_key(&Role::Gif)
                    || r.missing_evidence.contains_key(&Role::Gif)
                {
                    let m = r.evidence.get(&Role::Gif);
                    content = content.child(self.unity_media_pane(
                        Role::Gif,
                        None,
                        m,
                        m.map(|x| root.join(x.relative_path())),
                        r.missing_evidence.get(&Role::Gif),
                        cx,
                    ));
                }
            }
            Mode::Video => content = content.child(self.unity_video_document(r, cx)),
            Mode::History => {
                let mut history = panel().p_3().gap_2().child(title(t("Evidence history", "История файлов отчёта")));
                if r.history.is_empty() {
                    history = history.child(small(t("No evidence revisions.", "Нет предыдущих версий файлов.")));
                }
                for edit in r.history.iter().rev() {
                    history = history.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .pb_2()
                            .child(title(format!(
                                "Revision {} / {}{}",
                                edit.revision,
                                edit.role.label(),
                                edit.view_id
                                    .as_ref()
                                    .map(|s| format!(" / {s}"))
                                    .unwrap_or_default()
                            )))
                            .child(small(edit.reason.clone()))
                            .children(
                                edit.previous
                                    .as_ref()
                                    .map(|old| small(format!("Previous: {}", old.name))),
                            )
                            .children(
                                edit.previous_missing
                                    .as_ref()
                                    .map(|reason| small(format!("Previously missing: {reason}"))),
                            )
                            .child(small(format!("Replacement: {}", edit.replacement.name))),
                    );
                }
                content = content.child(history);
            }
        }
        content
    }

    fn unity_media_pane(
        &self,
        role: Role,
        view: Option<String>,
        media: Option<&Media>,
        path: Option<PathBuf>,
        missing: Option<&String>,
        cx: &mut Context<Self>,
    ) -> Div {
        if role == Role::BeforeVideo
            && view.is_none()
            && self
                .unity_ui
                .selected()
                .is_some_and(|r| r.evidence.contains_key(&Role::Video))
        {
            return panel()
                .p_3()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(title(role.label()))
                .child(div().h(px(230.)).child(Studio::photo(
                    None,
                    "This legacy report only contains an after recording.",
                    false,
                )));
        }
        let id = role as usize;
        let main = panel()
            .p_3()
            .gap_2()
            .flex_1()
            .min_w_0()
            .child(title(role.label()))
            .child(div().h(px(230.)).child(Studio::photo(
                path,
                if media.is_some() {
                    "Press Load video pair to view the recording."
                } else {
                    "No evidence attached"
                },
                false,
            )))
            .children(media.map(|m| {
                small(format!(
                    "{} / {} × {}{}",
                    m.name,
                    m.width,
                    m.height,
                    m.duration_ms
                        .map(|ms| format!(" / {:.2}s", f64::from(ms) / 1000.))
                        .unwrap_or_default()
                ))
            }))
            .children(missing.map(|reason| small(reason.clone())))
            .child(button(
                ("unity-attach", id),
                if media.is_some() {
                    "Replace evidence"
                } else {
                    "Attach evidence"
                },
                false,
                cx,
                move |s, cx| s.unity_begin(Input::Replace(role, view.clone()), cx),
            ));
        if media.is_none() && !role.video()
            || media.is_none()
                && self
                    .unity_ui
                    .selected()
                    .is_some_and(|r| r.video_views.is_empty())
        {
            main.child(button(
                ("unity-missing", id),
                "Record missing reason",
                false,
                cx,
                move |s, cx| s.unity_begin(Input::Missing(role), cx),
            ))
        } else {
            main
        }
    }

    fn unity_video_document(&self, r: &Report, cx: &mut Context<Self>) -> Div {
        let ui = &self.unity_ui;
        let named = r.video_views.get(ui.view);
        let mut content = div().flex().flex_col().gap_2();
        if !r.video_views.is_empty() {
            let mut buttons = panel().p_2().gap_2().flex_row().flex_wrap();
            for (i, v) in r.video_views.iter().enumerate() {
                buttons = buttons.child(button(
                    ("unity-video-view", i),
                    v.label.clone(),
                    i == ui.view,
                    cx,
                    move |s, cx| {
                        s.unity_ui.clear_preview();
                        s.unity_ui.view = i;
                        cx.notify();
                    },
                ));
            }
            content = content.child(buttons);
        }
        let (before, after) = r.video_pair(named.map(|_| ui.view));
        let roles = if named.is_none()
            && r.evidence.contains_key(&Role::Video)
            && !r.evidence.contains_key(&Role::AfterVideo)
            && !r.missing_evidence.contains_key(&Role::AfterVideo)
        {
            [Role::BeforeVideo, Role::Video]
        } else {
            Role::VIDEO_PAIR
        };
        let files = [before, after];
        let mut panes = div().flex().min_w_0().gap_2();
        for (i, role) in roles.into_iter().enumerate() {
            let path = ui.preview.as_ref().and_then(|p| {
                let frames = if i == 0 { &p.before } else { &p.after };
                frames
                    .get(ui.frame.min(frames.len().saturating_sub(1)))
                    .cloned()
            });
            let missing = named
                .map_or(&r.missing_evidence, |v| &v.missing_evidence)
                .get(&role);
            panes = panes.child(self.unity_media_pane(
                role,
                named.map(|v| v.id.clone()),
                files[i],
                path,
                missing,
                cx,
            ));
        }
        let mut controls = panel().p_3().gap_2().flex_row().items_center().flex_wrap();
        if ui.preview.is_some() {
            controls = controls
                .child(button("unity-video-back", "−1s", false, cx, |s, cx| {
                    s.unity_seek(-(reports::PREVIEW_FPS as isize), cx)
                }))
                .child(button(
                    "unity-video-play",
                    if ui.playing { "Pause" } else { "Play pair" },
                    true,
                    cx,
                    |s, cx| s.unity_play(cx),
                ))
                .child(button("unity-video-forward", "+1s", false, cx, |s, cx| {
                    s.unity_seek(reports::PREVIEW_FPS as isize, cx)
                }))
                .child(small(format!(
                    "{:.1}s / shared playhead",
                    ui.frame as f64 / reports::PREVIEW_FPS as f64
                )));
            if let Some(preview) = &ui.preview {
                let max = preview
                    .before
                    .len()
                    .max(preview.after.len())
                    .saturating_sub(1);
                let mut timeline = div().flex().min_w_0().items_center().gap_1().flex_wrap();
                for index in 0..=10 {
                    let frame = max * index / 10;
                    timeline = timeline.child(button(
                        ("unity-video-position", index),
                        format!("{}", index * 10),
                        ui.frame.abs_diff(frame) <= (max / 20),
                        cx,
                        move |s, cx| {
                            s.unity_ui.frame = frame;
                            cx.notify();
                        },
                    ));
                }
                content = content.child(
                    panel()
                        .p_2()
                        .gap_2()
                        .flex_row()
                        .items_center()
                        .child(small("SEEK %"))
                        .child(timeline),
                );
            }
        } else if before.is_some() || after.is_some() {
            let a = before.cloned();
            let b = after.cloned();
            controls = controls
                .child(button(
                    "unity-video-preview",
                    "Load video pair",
                    true,
                    cx,
                    move |s, cx| s.unity_job(Job::Preview(a.clone(), b.clone()), cx),
                ))
                .child(small(
                    "Synced visual preview · original MP4 available in export",
                ));
        } else {
            controls = controls.child(small(
                "Attach genuine recordings, or enter a reason when evidence was not captured.",
            ));
        }
        content.child(controls).child(panes)
    }
}