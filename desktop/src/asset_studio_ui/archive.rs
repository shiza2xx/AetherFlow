//! Metadata-only UI for the reversible lifetime of a saved Asset Studio job.
use super::*;
use crate::locale::Language;
use asset_studio_jobs::archive as jobs;
use std::sync::atomic::{AtomicU8, Ordering};

const QUEUED: u8 = 0;
const ADMITTED: u8 = 1;
const RETIRED: u8 = 2;
const CANCELLED: &str = "The archive view changed before the job could be saved.";

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    root: PathBuf,
    project: String,
}

enum View {
    Preview(Arc<jobs::Preview>),
    Archived {
        shown: Arc<jobs::Archived>,
        selected: Option<String>,
    },
}

pub(super) struct Panel {
    owner: Owner,
    session: Arc<()>,
    view: View,
    action: Option<Admission>,
    note: Option<String>,
}

struct Admission(Arc<AtomicU8>);

impl Drop for Admission {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(QUEUED, RETIRED, Ordering::AcqRel, Ordering::Acquire);
    }
}

enum Change {
    Archive(Arc<jobs::Preview>),
    Restore(Arc<jobs::Archived>, String),
}

fn mode(mode: Mode, language: Language) -> &'static str {
    match mode {
        Mode::Composite => language.text("Composite", "Композиция"),
        Mode::PropSet => language.text("Prop Set", "Набор объектов"),
    }
}

fn stage(stage: Stage, language: Language) -> &'static str {
    match stage {
        Stage::Source => language.text("Source", "Исходник"),
        Stage::Composition => language.text("Composition", "Компоновка"),
        Stage::Images => language.text("Images", "Изображения"),
        Stage::Geometry => language.text("Geometry", "Геометрия"),
        Stage::Assembly => language.text("Assembly", "Сборка"),
    }
}

impl Studio {
    fn studio_archive_owner(&self) -> Option<Owner> {
        let project = self.project.as_ref()?;
        (self.page == Page::Assets
            && self.asset_studio_ui.open
            && self.catalog_root.as_ref() == Some(&project.root))
        .then(|| Owner {
            root: project.root.clone(),
            project: project.info.id.clone(),
        })
    }

    fn studio_archive_idle(&self) -> bool {
        let ui = &self.asset_studio_ui;
        self.studio_form_editable()
            && ui.new_job.is_none()
            && ui.brief.is_none()
            && ui.crop_drag.is_none()
            && ui.image_prompt_editor.is_none()
            && ui.image_request_preview.is_none()
            && ui.depth_request_preview.is_none()
            && ui.depth_review.is_none()
            && ui.image_candidate_card.is_none()
            && ui.image_review_queue.is_none()
            && ui.image_prompt_batch.is_none()
            && ui.reference_preview.is_none()
            && ui.composition_preview.is_none()
            && ui.module_preview.is_none()
            && ui.module_workbench.is_none()
            && ui.foliage_atlas.is_none()
            && ui.shared_mapping.is_none()
            && ui.material_action.is_none()
            && ui.shared_model_action.is_none()
            && ui.handoff_action.is_none()
            && ui.assembly_open.is_none()
            && ui.assembly_unique.is_none()
            && self.shared_mapping_verify.is_none()
            && self.image_prompt_batch_verify.is_none()
    }

    fn show_studio_archive_preview(&mut self, shown: &Draft, cx: &mut Context<Self>) {
        let Some(owner) = self.studio_archive_owner() else {
            return;
        };
        if !self.studio_archive_idle()
            || self.asset_studio_ui.archive_panel.is_some()
            || self.asset_studio_ui.selected.as_ref() != Some(shown)
        {
            return;
        }
        match jobs::prepare(&owner.root, &owner.project, shown) {
            Ok(prepared) => {
                self.asset_studio_ui.error = None;
                self.asset_studio_ui.archive_panel = Some(Panel {
                    owner,
                    session: Arc::new(()),
                    view: View::Preview(Arc::new(prepared)),
                    action: None,
                    note: None,
                });
            }
            Err(error) => self.asset_studio_ui.error = Some(error),
        }
        cx.notify();
    }

    pub(super) fn show_studio_archived_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.studio_archive_owner() else {
            return;
        };
        if !self.studio_archive_idle() {
            self.asset_studio_ui.error = Some(
                self.language.text("Close the current card or finish its work before viewing archived jobs.",
                    "Закрой текущую карточку или дождись завершения операции, чтобы открыть архив.").into(),
            );
            cx.notify();
            return;
        }
        if self
            .asset_studio_ui
            .archive_panel
            .as_ref()
            .is_some_and(|p| p.action.is_some())
        {
            return;
        }
        match jobs::list(&owner.root, &owner.project) {
            Ok(shown) => {
                let ui = &mut self.asset_studio_ui;
                ui.leave_assets();
                ui.error = None;
                ui.selected = None;
                ui.crop_view = None;
                ui.pasted_for = None;
                ui.archive_panel = Some(Panel {
                    owner,
                    session: Arc::new(()),
                    view: View::Archived {
                        shown: Arc::new(shown),
                        selected: None,
                    },
                    action: None,
                    note: None,
                });
            }
            Err(error) => self.asset_studio_ui.error = Some(error),
        }
        cx.notify();
    }

    fn close_studio_archive(&mut self, session: &Arc<()>, cx: &mut Context<Self>) {
        let Some(panel) = self.asset_studio_ui.archive_panel.as_ref() else {
            return;
        };
        if !Arc::ptr_eq(&panel.session, session)
            || Some(&panel.owner) != self.studio_archive_owner().as_ref()
        {
            return;
        }
        let refresh = matches!(&panel.view, View::Archived { .. });
        let owner = panel.owner.clone();
        self.asset_studio_ui.archive_panel = None;
        if refresh {
            match asset_studio_jobs::open_drafts(&owner.root, &owner.project) {
                Ok(rows) => self.asset_studio_ui.rows = rows,
                Err(error) => self.asset_studio_ui.error = Some(error),
            }
        }
        cx.notify();
    }

    fn change_studio_archive(&mut self, session: Arc<()>, cx: &mut Context<Self>) {
        if !self.studio_archive_idle() {
            return;
        }
        let owner = self.studio_archive_owner();
        let language = self.language;
        let Some(panel) = self.asset_studio_ui.archive_panel.as_mut() else {
            return;
        };
        if !Arc::ptr_eq(&panel.session, &session)
            || Some(&panel.owner) != owner.as_ref()
            || panel.action.is_some()
        {
            return;
        }
        let (change, message) = match &panel.view {
            View::Preview(prepared)
                if self
                    .asset_studio_ui
                    .selected
                    .as_ref()
                    .is_some_and(|d| prepared.shows(d)) =>
            {
                (
                    Change::Archive(prepared.clone()),
                    match language {
                        Language::En if prepared.job.planner_linked => format!("Archived {}. Files, versions and the Planner link were kept.", prepared.job.name),
                        Language::En => format!("Archived {}. Files and versions were kept.", prepared.job.name),
                        Language::Ru if prepared.job.planner_linked => format!("Задача «{}» в архиве. Файлы, версии и связь с Планом сохранены.", prepared.job.name),
                        Language::Ru => format!("Задача «{}» в архиве. Файлы и версии сохранены.", prepared.job.name),
                    },
                )
            }
            View::Archived {
                shown,
                selected: Some(id),
            } if self.asset_studio_ui.selected.is_none() => {
                let Some(row) = shown.rows.iter().find(|row| row.job.id == *id) else {
                    return;
                };
                (
                    Change::Restore(shown.clone(), id.clone()),
                    match language {
                        Language::En => format!("Restored {} to {}. Open the saved job from the active list to continue.", row.job.name, stage(row.job.stage, language)),
                        Language::Ru => format!("Задача «{}» восстановлена на этапе «{}». Открой её из списка активных задач.", row.job.name, stage(row.job.stage, language)),
                    },
                )
            }
            _ => return,
        };
        let admission = Arc::new(AtomicU8::new(QUEUED));
        panel.action = Some(Admission(admission.clone()));
        panel.note = None;
        cx.notify();
        let wait = admission.clone();
        let worker = cx.background_executor().spawn(async move {
            if wait.load(Ordering::Acquire) != QUEUED {
                return Err(CANCELLED.into());
            }
            let admit = || {
                wait.compare_exchange(QUEUED, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
                    .map(|_| ())
                    .map_err(|_| CANCELLED.into())
            };
            match change {
                Change::Archive(prepared) => jobs::confirm(&prepared, admit),
                Change::Restore(shown, id) => jobs::restore(&shown, &id, admit),
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = worker.await;
            let _ = entity.update(cx, |s, cx| {
                let same = s
                    .asset_studio_ui
                    .archive_panel
                    .as_ref()
                    .is_some_and(|panel| {
                        Some(&panel.owner) == s.studio_archive_owner().as_ref()
                            && Arc::ptr_eq(&panel.session, &session)
                            && panel
                                .action
                                .as_ref()
                                .is_some_and(|action| Arc::ptr_eq(&action.0, &admission))
                    });
                if !same {
                    // Closing a view never switches it back, even if a save was
                    // already admitted. The next explicit open reads the Book.
                    return;
                }
                match result {
                    Ok(updated) => {
                        let ui = &mut s.asset_studio_ui;
                        let Some(panel) = ui.archive_panel.as_ref() else {
                            return;
                        };
                        let owner = panel.owner.clone();
                        ui.leave_assets();
                        ui.rows = updated.active;
                        ui.selected = None;
                        ui.error = None;
                        ui.crop_view = None;
                        ui.pasted_for = None;
                        ui.archive_panel = Some(Panel {
                            owner,
                            session: Arc::new(()),
                            view: View::Archived {
                                shown: Arc::new(updated.archived),
                                selected: None,
                            },
                            action: None,
                            note: Some(message),
                        });
                    }
                    Err(error) => {
                        if let Some(panel) = s.asset_studio_ui.archive_panel.as_mut() {
                            panel.action = None;
                            panel.note = Some(error);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_archive_preview_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.asset_studio_ui.archive_panel.is_some() || !self.studio_archive_idle() {
            return None;
        }
        let shown = self.asset_studio_ui.selected.clone()?;
        Some(button(
            "studio-archive-preview",
            self.language.text("Preview archive", "В архив…"),
            false,
            cx,
            move |s, cx| s.show_studio_archive_preview(&shown, cx),
        ))
    }

    pub(super) fn studio_archive_panel(
        &self,
        panel: &Panel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        let close = panel.session.clone();
        let submit = panel.session.clone();
        let busy = panel.action.is_some();
        let mut view = div()
            .flex()
            .flex_col()
            .gap_2()
            .children(panel.note.as_ref().map(|message| small(message.clone())));
        match &panel.view {
            View::Preview(prepared) => view
                .id("studio-archive-panel")
                .child(title(t("Archive this job?", "Перенести задачу в архив?")))
                .child(job_detail(&prepared.job, language))
                .child(small(t("Archiving removes it from active work. It keeps its files, versions and any Planner link. You can restore the same job from Archived jobs.", "Задача исчезнет из активных. Её файлы, версии и связь с Планом сохранятся. Задачу можно восстановить из архива.")))
                .child(small(t("This check is valid for two minutes. Archive job saves only this decision.", "Подтверди архивацию в течение двух минут. Это не удалит файлы задачи.")))
                .child(div().flex().flex_wrap().gap_2()
                    .child(button("studio-archive-cancel", if busy { t("Close", "Закрыть") } else { t("Cancel", "Отмена") }, false, cx,
                        move |s, cx| s.close_studio_archive(&close, cx)))
                    .children((!busy).then(|| button("studio-archive-confirm",t("Archive job", "Архивировать"),true,cx,
                        move |s,cx|s.change_studio_archive(submit.clone(),cx)))))
                .children(busy.then(|| small(t("Saving the archive decision…", "Переношу задачу в архив…")))),
            View::Archived { shown, selected } => {
                view = view.child(title(t("Archived jobs", "Архив задач")))
                    .child(small(t("Archived jobs do not appear in active work. Restore an exact job before opening it again.", "Чтобы открыть задачу из архива, сначала восстанови её.")))
                    .child(div().flex().flex_wrap().gap_2()
                        .child(button("studio-archive-back",t("Back to active jobs", "К активным задачам"),false,cx,
                            move |s,cx|s.close_studio_archive(&close,cx)))
                        .children((!busy).then(|| button("studio-archive-refresh",t("Refresh archive", "Обновить архив"),false,cx,
                            |s,cx|s.show_studio_archived_jobs(cx)))));
                if shown.rows.is_empty() {
                    view = view.child(small(t("No archived jobs in this project.", "В архиве пока нет задач.")));
                }
                for row in &shown.rows {
                    let id = row.job.id.clone();
                    let session = panel.session.clone();
                    let label = SharedString::from(format!("{} · {} · {}", row.job.name, stage(row.job.stage, language), id));
                    view = view.child(button(SharedString::from(format!("studio-archived-job-{id}")), label,
                        selected.as_ref() == Some(&id),cx,move |s,cx| {
                            if let Some(panel) = s.asset_studio_ui.archive_panel.as_mut()
                                && Arc::ptr_eq(&panel.session, &session)
                                && panel.action.is_none()
                                && let View::Archived { shown, selected } = &mut panel.view
                                && shown.rows.iter().any(|r| r.job.id == id)
                            {
                                *selected = Some(id.clone());
                                cx.notify();
                            }
                        }));
                }
                if let Some(row) = shown.rows.iter().find(|r| selected.as_ref() == Some(&r.job.id)) {
                    view = view.child(job_detail(&row.job, language))
                        .children((!busy).then(||button("studio-restore-archived-job",t("Restore job", "Восстановить задачу"),true,cx,
                            move |s,cx|s.change_studio_archive(submit.clone(),cx))));
                }
                div().id("studio-archived-panel").child(view)
                    .children(busy.then(||small(t("Saving the restore decision…", "Восстанавливаю задачу…"))))
            }
        }
    }
}

fn job_detail(job: &jobs::Job, language: Language) -> Div {
    let t = |en, ru| language.text(en, ru);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(small(format!(
            "{} · {} · {}",
            job.name,
            mode(job.mode, language),
            stage(job.stage, language)
        )))
        .child(small(format!("{} {}", t("Job ID:", "ID задачи:"), job.id)))
        .child(small(format!(
            "{} {}",
            t("Retained catalog masters:", "Сохранённые мастера каталога:"),
            job.retained_masters
        )))
        .children(
            job.planner_linked
                .then(|| small(t("Linked to a Planner task. The task keeps this exact job.", "Связь с задачей в Плане сохранится."))),
        )
}
