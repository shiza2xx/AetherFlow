use crate::{
    BG, LINE, Page, PathAction, PathEntry, Studio, button, panel, projects, small, title,
    workspace::Review,
};
use gpui::{Context, Div, PathPromptOptions, div, prelude::*, rgb};
use std::path::PathBuf;

pub enum Work {
    Create(String),
    Open(PathBuf),
    OpenRecent(projects::OpenedProject),
    SetHome(PathBuf),
    Backup(Option<PathBuf>),
    Restore(PathBuf),
}

enum ResultValue {
    Open(projects::Project),
    Note(String),
}

impl Studio {
    pub fn setup_projects(
        &mut self,
        library: Option<projects::Library>,
        active: Option<projects::Project>,
        warning: Option<String>,
    ) {
        self.project_listing = library.as_ref().map(projects::Library::list);
        self.language = library.as_ref().and_then(|library| library.language().ok()).unwrap_or_default();
        self.project_library = library;
        self.project = active;
        self.refresh_character_final();
        self.project_note = warning;
        if self.catalog_root.is_none() {
            self.page = Page::Projects;
        }
    }

    pub fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        self.project_listing = self.project_library.as_ref().map(projects::Library::list);
        cx.notify();
    }

    fn set_project(&mut self, project: projects::Project) -> Result<(), String> {
        let root = project.root.clone();
        let catalog = crate::characters::Catalog::open(&root)?;
        let assets = crate::assets_catalog::Catalog::open(&root)?;
        let reviews = crate::characters::summaries(&catalog, &root);
        let asset_reviews = assets.summaries(&root);
        let review = Review::open(&root)?;
        self.live_ui_context.stop();
        self.clear_planner_asset_job();
        self.reset_card_review(root.clone(), review);
        self.reset_workbench_for_project();
        self.model = std::sync::Arc::new(crate::mesh::demo_arch());
        self.catalog_root = Some(root);
        self.catalog = catalog;
        self.catalog_reviews = reviews;
        self.char_search.clear();
        self.character_archive = Default::default();
        self.assets = assets;
        self.asset_reviews = asset_reviews;
        self.asset_search.clear();
        self.asset_batch_queue.clear();
        self.asset_batch_filter = None;
        self.sets_ui = Default::default();
        self.layout_ui = Default::default();
        self.asset_filter = None;
        self.asset_details_open = true;
        self.asset_reference_index = 0;
        self.asset_studio_ui = Default::default();
        self.asset_job_open = false;
        self.asset_job_index = usize::MAX;
        self.asset_job_draft = None;
        self.asset_job_operation = None;
        self.prop_batch_ui = Default::default();
        self.asset_workflow_open = false;
        self.project = Some(project);
        self.refresh_character_final();
        Ok(())
    }

    pub fn project_entry(&mut self, action: PathAction, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.project_note = None;
        self.status = None;
        self.entry = Some(PathEntry {
            action,
            value: String::new(),
        });
        cx.notify();
    }

    pub fn browse_project_path(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.entry.as_ref().map(|e| e.action) else {
            return;
        };
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.language.text("Select a folder", "Выбери папку").into()),
        });
        cx.spawn(async move |entity, cx| {
            let result = response.await;
            let _ = entity.update(cx, |s, cx| {
                if s.page != Page::Projects || s.entry.as_ref().map(|e| e.action) != Some(action) {
                    return;
                }
                match result {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        let path = paths.remove(0);
                        let work = match action {
                            PathAction::OpenProject => Work::Open(path),
                            PathAction::ProjectHome => Work::SetHome(path),
                            PathAction::BackupProject => Work::Backup(Some(path)),
                            PathAction::RestoreProject => Work::Restore(path),
                            _ => return,
                        };
                        s.project_work(work, cx);
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.project_note = Some(
                            "The folder picker is unavailable. Paste an absolute path instead."
                                .into(),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn project_work(&mut self, work: Work, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(library) = self.project_library.clone() else {
            self.project_note = Some(self.language.text("The system data directory is unavailable.", "Системная папка данных недоступна.").into());
            cx.notify();
            return;
        };
        let current = self.project.clone();
        if let Work::Open(path) = &work
            && current.as_ref().is_some_and(|p| &p.root == path)
        {
            self.project_note = Some(self.language.text("This project is already open.", "Этот проект уже открыт.").into());
            cx.notify();
            return;
        }
        let from_home = matches!(&work, Work::OpenRecent(_));
        let status = match &work {
            Work::Create(_) => self.language.text("Creating project…", "Создаю проект…"),
            Work::Open(_) | Work::OpenRecent(_) => self.language.text("Opening project…", "Открываю проект…"),
            Work::SetHome(_) => self.language.text("Saving projects folder…", "Сохраняю папку проектов…"),
            Work::Backup(_) => self.language.text("Copying and verifying project files…", "Копирую и проверяю файлы проекта…"),
            Work::Restore(_) => self.language.text("Verifying the backup and restoring a separate project…", "Проверяю резервную копию и восстанавливаю отдельный проект…"),
        };
        self.entry = None;
        self.status = None;
        self.project_note = Some(status.into());
        self.import_busy = true;
        cx.notify();
        let work_library = library.clone();
        let task = cx.background_executor().spawn(async move {
            match work {
                Work::Create(name) => work_library.create(name.trim()).map(ResultValue::Open),
                Work::Open(path) => projects::Project::open(&path).map(ResultValue::Open),
                Work::OpenRecent(entry) => projects::Library::open_recent(&entry).map(ResultValue::Open),
                Work::Restore(path) => work_library.restore(&path).map(ResultValue::Open),
                Work::SetHome(path) => work_library.set_home(&path).map(|()| {
                    ResultValue::Note(
                        "New projects folder saved. Existing projects were not moved.".into(),
                    )
                }),
                Work::Backup(path) => {
                    let p = current.ok_or("Open a managed project first.")?;
                    work_library
                        .backup(&p, path.as_deref())
                        .map(|p| ResultValue::Note(format!("Backup saved: {}", shown(&p))))
                }
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.project_note = Some(match result {
                    Ok(ResultValue::Note(note)) => note,
                    Ok(ResultValue::Open(project)) => {
                        let name = project.info.name.clone();
                        let root = project.root.clone();
                        let language = s.language;
                        let t = |en, ru| language.text(en, ru);
                        match s.set_project(project) {
                            Err(e) => format!("{}: {e}", t("Could not open project", "Не удалось открыть проект")),
                            Ok(()) => {
                                let opened = format!("{}: {name}.", t("Project opened", "Проект открыт"));
                                // Both active and reopened rows lead to the same place.
                                // Do not steal focus if the user changed tabs while waiting.
                                if from_home && s.page == Page::Dashboard && s.entry.is_none() {
                                    s.navigate(Page::Characters, cx);
                                }
                                match library.remember(&root) {
                                    Err(e) => format!("{opened} {}: {e}", t("Could not save startup selection", "Не удалось сохранить проект для следующего запуска")),
                                    Ok(()) => match s.project.as_ref().map(|p| library.record_opened(p)) {
                                        Some(Err(e)) => format!("{opened} {}: {e}", t("Could not update recent projects", "Не удалось обновить недавние проекты")),
                                        _ => opened,
                                    },
                                }
                            }
                        }
                    }
                    Err(e) => e,
                });
                s.refresh_projects(cx);
            });
        })
        .detach();
    }

    pub fn projects_page(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let active = self.project.as_ref();
        let list = self.project_listing.as_ref();
        let enabled = self.project_library.is_some() && !self.import_busy && !self.chat.busy();
        let mut page = div().flex().flex_col().size_full().gap_3().child(
            panel()
                .p_4()
                .gap_2()
                .flex_shrink_0()
                .child(title(t("Projects", "Проекты")))
                .child(small(
                    t("LOCAL WORKSPACES / independent catalogs, review revisions and backups", "ЛОКАЛЬНЫЕ ПРОЕКТЫ / каталоги, версии и резервные копии"),
                ))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(button(
                            "project-new",
                            t("[+] New project", "[+] Новый проект"),
                            true,
                            cx,
                            move |s, cx| {
                                if enabled {
                                    s.project_entry(PathAction::NewProject, cx);
                                }
                            },
                        ))
                        .child(button(
                            "project-open",
                            t("Open folder…", "Открыть папку…"),
                            false,
                            cx,
                            move |s, cx| {
                                if enabled {
                                    s.project_entry(PathAction::OpenProject, cx);
                                }
                            },
                        ))
                        .child(button(
                            "project-restore",
                            t("Restore a copy", "Восстановить копию"),
                            false,
                            cx,
                            move |s, cx| {
                                if enabled {
                                    s.project_entry(PathAction::RestoreProject, cx);
                                }
                            },
                        )),
                )
                .child(small(list.map_or_else(
                    || t("Storage unavailable", "Хранилище недоступно").into(),
                    |l| format!("{}: {}", t("Projects folder","Папка проектов"), shown(&l.home)),
                )))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "project-choose-home",
                            t("Change projects folder", "Сменить папку проектов"),
                            false,
                            cx,
                            move |s, cx| {
                                if enabled {
                                    s.project_entry(PathAction::ProjectHome, cx);
                                }
                            },
                        ))
                        .child(button(
                            "project-refresh",
                            t("Refresh", "Обновить"),
                            false,
                            cx,
                            move |s, cx| {
                                if enabled {
                                    s.refresh_projects(cx);
                                }
                            },
                        )),
                ),
        );
        if let Some(p) = active {
            page = page.child(
                panel()
                    .p_4()
                    .gap_2()
                    .flex_shrink_0()
                    .child(small(t("CURRENT PROJECT", "ТЕКУЩИЙ ПРОЕКТ")))
                    .child(title(p.info.name.clone()))
                    .child(small(shown(&p.root)))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .flex_wrap()
                            .child(button(
                                "project-continue",
                                t("Continue work", "Продолжить работу"),
                                true,
                                cx,
                                |s, cx| s.navigate(Page::Dashboard, cx),
                            ))
                            .child(button(
                                "project-backup",
                                t("Create backup", "Создать резервную копию"),
                                false,
                                cx,
                                move |s, cx| {
                                    if enabled {
                                        s.project_work(Work::Backup(None), cx);
                                    }
                                },
                            ))
                            .child(button(
                                "project-backup-to",
                                t("Back up to folder…", "Копия в папку…"),
                                false,
                                cx,
                                move |s, cx| {
                                    if enabled {
                                        s.project_entry(PathAction::BackupProject, cx);
                                    }
                                },
                            ))
                            .child(button("project-mcp-config", t("Copy Project MCP config", "Копировать MCP проекта"), false, cx, move |s,cx| {
                                if !enabled { return; }
                                if let Some(active) = &s.project {
                                    let result = crate::project_mcp::command_config(&active.root);
                                    s.project_note = Some(match result {
                                        Ok(config) => {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(config));
                                            "Copied the scoped project MCP config. Model review has a separate connection.".into()
                                        }
                                        Err(e) => e,
                                    });
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex().flex_wrap().gap_2().items_center()
                            .child(button(
                                "project-ui-context-config", t("Copy temporary live-UI config", "Копировать временный доступ к окну"), false, cx,
                                move |s,cx| {
                                    if !enabled { return; }
                                    s.project_note = Some(match s.temporary_ui_context_config(cx) {
                                        Ok(cfg) => {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(cfg));
                                            "Copied a private config for this window. Read-only, expires in 30 minutes or when you close or switch projects.".into()
                                        }
                                        Err(e) => e,
                                    });
                                    cx.notify();
                                }
                            ))
                            .child(button(
                                "project-ui-camera-config", t("Copy temporary camera-control config", "Копировать временный доступ к камере"), false, cx,
                                move |s,cx| {
                                    if !enabled { return; }
                                    s.project_note = Some(match s.temporary_viewer_config(true, cx) {
                                        Ok(cfg) => {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(cfg));
                                            "Copied a private config for preset camera control in Character Model Review. No capture, model edits, or navigation. Expires in 30 minutes.".into()
                                        }
                                        Err(e) => e,
                                    });
                                    cx.notify();
                                }
                            ))
                            .child(button(
                                "project-ui-navigation-config", t("Copy temporary screen-navigation config", "Копировать временный доступ к навигации"), false, cx,
                                move |s,cx| {
                                    if !enabled { return; }
                                    s.project_note = Some(match s.temporary_navigation_config(cx) {
                                        Ok(cfg) => {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(cfg));
                                            "Copied a private config to navigate this window, select a visible mesh, open approved Module Workbench, or show an approved or saved delivery for you to copy. It cannot edit a model, open a project, or discard a draft. Expires in 30 minutes.".into()
                                        }
                                        Err(e) => e,
                                    });
                                    cx.notify();
                                }
                            ))
                            .child(button(
                                "project-ui-playback-config", t("Copy temporary comparison playback config", "Копировать временный доступ к воспроизведению"), false, cx,
                                move |s,cx| {
                                    if !enabled { return; }
                                    s.project_note = Some(match s.temporary_playback_config(cx) {
                                        Ok(cfg) => {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(cfg));
                                            "Copied a private config for playback of the already open, verified Current/Candidate comparison. No navigation, camera, capture, Blender or project changes. Expires in 30 minutes.".into()
                                        }
                                        Err(e) => e,
                                    });
                                    cx.notify();
                                }
                            ))
                            .children(self.live_ui_context.enabled().then(|| button(
                                "project-ui-context-disconnect", t("Disconnect live UI", "Отключить доступ к интерфейсу"), false, cx,
                                |s,cx| {
                                    s.live_ui_context.stop();
                                    s.project_note=Some("Temporary live-UI access disconnected.".into());
                                    cx.notify();
                                }
                            )))
                    ),
            );
        }
        if active.is_some() {
            page = page.child(small(
                t("Backups include private Notebook notes. Share only if you intend to include them.", "В резервную копию входят личные заметки. Учитывай это, если будешь делиться копией."),
            ));
        }
        if let Some(note) = self
            .project_note
            .as_ref()
            .or_else(|| list.and_then(|l| l.warning.as_ref()))
        {
            page = page.child(
                panel()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .flex_shrink_0()
                    .children(
                        self.import_busy
                            .then(|| crate::motion::busy_bar("project-work", self.animate)),
                    )
                    .child(small(note.clone())),
            );
        }
        let mut rows = div()
            .id("project-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .overflow_y_scroll();
        if let Some(list) = list {
            if list.rows.is_empty() {
                rows = rows.child(panel().p_4().child(small(
                    t("No projects yet. Create one or open a native project folder.", "Проектов пока нет. Создай проект или открой папку проекта AetherFlow."),
                )));
            }
            for (i, row) in list.rows.iter().enumerate() {
                let scoped = active.is_some_and(|p| p.root == row.root);
                let name = row
                    .info
                    .as_ref()
                    .map_or_else(|| t("Unavailable project", "Проект недоступен").into(), |p| p.name.clone());
                let path = row.root.clone();
                let available = row.info.is_some();
                rows = rows.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(BG))
                        .p_3()
                        .flex_shrink_0()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w_0()
                                .child(title(name))
                                .child(small(row.issue.clone().unwrap_or_else(|| shown(&path)))),
                        )
                        .children((available && !scoped).then(|| {
                            button(("project-switch", i), t("Open", "Открыть"), false, cx, move |s, cx| {
                                if enabled {
                                    s.project_work(Work::Open(path.clone()), cx);
                                }
                            })
                        }))
                        .children(scoped.then(|| small(t("ACTIVE", "ОТКРЫТ")))),
                );
            }
        }
        page.child(rows)
    }
}

fn shown(path: &std::path::Path) -> String {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
}
