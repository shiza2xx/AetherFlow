//! Native whole-sheet chooser/drop; review remains a separate human action.
use super::{material_intake::MaterialAction, *};
use crate::asset_studio_jobs::catalog::image_roles::{
    module_return,
    shared_sheet::{self, LocalSharedResult, ReturnStatus, SharedIntakeKey},
};
use gpui::ExternalPaths;
use std::sync::atomic::{AtomicBool, Ordering};

type Target = (PathBuf, String, Draft);

impl Studio {
    fn shared_model_target(&self, key: &SharedIntakeKey) -> Option<Target> {
        let project = self.project.as_ref()?;
        let draft = self.asset_studio_ui.selected.as_ref()?;
        (self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && self.scope_matches(&project.root, &project.info.id, draft)
            && self.asset_studio_ui.shared_model_intake.as_ref()?.as_ref().ok()? == key)
            .then(|| (project.root.clone(), project.info.id.clone(), draft.clone()))
    }

    fn can_begin_shared_model(&self) -> bool {
        !self.import_busy
            && !self.chat.busy()
            && self.asset_studio_ui.picker.is_none()
            && self.asset_studio_ui.shared_model_action.is_none()
            && self.asset_studio_ui.material_action.is_none()
            && self.asset_studio_ui.handoff_action.is_none()
    }

    fn pick_shared_model(&mut self, key: SharedIntakeKey, cx: &mut Context<Self>) {
        if !self.can_begin_shared_model() {
            return;
        }
        let Some(target) = self.shared_model_target(&key) else { return; };
        let modal = Arc::new(());
        self.asset_studio_ui.picker = Some(modal.clone());
        self.asset_studio_ui.shared_model_action = Some(MaterialAction {
            modal: Some(modal.clone()),
            active: Arc::new(AtomicBool::new(true)),
        });
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.language.text("Choose one shared model (GLB, FBX, OBJ or ZIP)", "Выберите одну общую модель (GLB, FBX, OBJ или ZIP)").into()),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let reply = choice.await;
            let _ = entity.update(cx, |s, cx| {
                let ours = |token: Option<&Arc<()>>| {
                    token.is_some_and(|token| Arc::ptr_eq(&modal, token))
                };
                if !ours(s.asset_studio_ui.picker.as_ref())
                    || !ours(s.asset_studio_ui.shared_model_action.as_ref().and_then(|a| a.modal.as_ref()))
                {
                    return;
                }
                s.asset_studio_ui.picker = None;
                if s.shared_model_target(&key).as_ref() != Some(&target) {
                    s.asset_studio_ui.shared_model_action = None;
                    cx.notify();
                    return;
                }
                match reply {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        s.asset_studio_ui.shared_model_action.as_mut().unwrap().modal = None;
                        s.stage_shared_model(target, key, paths.remove(0), cx);
                    }
                    other => {
                        s.asset_studio_ui.shared_model_action = None;
                        match other {
                            Ok(Ok(None)) => (),
                            Ok(Ok(Some(_))) => s.status = Some(s.language.text("Choose exactly one shared model (GLB, FBX, OBJ or ZIP).", "Выберите ровно одну общую модель (GLB, FBX, OBJ или ZIP).").into()),
                            _ => s.status = Some(s.language.text("Cannot open the shared model file chooser.", "Не удалось открыть окно выбора файла общей модели.").into()),
                        }
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn drop_shared_model(&mut self, key: SharedIntakeKey, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if !self.can_begin_shared_model() {
            return;
        }
        let Some(target) = self.shared_model_target(&key) else { return; };
        let [path] = paths.paths() else {
            self.status = Some(self.language.text("Drop exactly one shared model (GLB, FBX, OBJ or ZIP).", "Перетащите ровно одну общую модель (GLB, FBX, OBJ или ZIP).").into());
            cx.notify();
            return;
        };
        self.asset_studio_ui.shared_model_action = Some(MaterialAction {
            modal: None,
            active: Arc::new(AtomicBool::new(true)),
        });
        self.stage_shared_model(target, key, path.clone(), cx);
    }

    fn stage_shared_model(&mut self, target: Target, key: SharedIntakeKey, path: PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || self.shared_model_target(&key).as_ref() != Some(&target) {
            self.asset_studio_ui.shared_model_action = None;
            return;
        }
        let Some(action) = &self.asset_studio_ui.shared_model_action else { return; };
        let active = action.active.clone();
        let work = active.clone();
        let (root, pid, expected) = target.clone();
        self.import_busy = true;
        self.status = Some(self.language.text("Checking the shared model against its accepted sheet…", "Сверяю общую модель с одобренным листом…").into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = shared_sheet::intake_local_shared_model(&root, &pid, &expected, &key, &path, &work)?;
            let rows = match &result {
                LocalSharedResult::Submitted { draft, .. } => Some((
                    shared_sheet::review_rows(&root, &pid, draft),
                    shared_sheet::desktop_shared_model_intake(&root, &pid, draft),
                    module_return::rows(&root, &pid, draft).unwrap_or_default(),
                    shared_sheet::partition_review_rows(&root, &pid, draft).unwrap_or_default(),
                    shared_sheet::material_review_rows(&root, &pid, draft).unwrap_or_default(),
                )),
                LocalSharedResult::RegisteredOnly { .. } => None,
            };
            Ok::<_, String>((result, rows))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if !s.asset_studio_ui.shared_model_action.as_ref().is_some_and(|a| Arc::ptr_eq(&a.active, &active)) {
                    cx.notify();
                    return;
                }
                // Removing our action drops it and retires the token; read
                // whether the user actually cancelled before that retirement.
                let still_active = active.load(Ordering::Acquire);
                s.asset_studio_ui.shared_model_action = None;
                if !s.asset_studio_ui.open || s.asset_studio_ui.new_job.is_some()
                    || !s.scope_matches(&target.0, &target.1, &target.2)
                {
                    cx.notify();
                    return;
                }
                s.status = Some(match result {
                    Ok((LocalSharedResult::Submitted { draft, candidate, status, reused }, Some((whole, intake, modules, parts, materials)))) => {
                        if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|row| row.id == draft.id) {
                            *row = draft.clone();
                        }
                        s.asset_studio_ui.selected = Some(draft);
                        s.asset_studio_ui.shared_model_intake = intake;
                        s.asset_studio_ui.module_rows = modules;
                        s.asset_studio_ui.partition_rows = parts;
                        s.asset_studio_ui.material_rows = materials;
                        if !reused {
                            s.asset_studio_ui.module_preview = None;
                            s.asset_studio_ui.foliage_atlas = None;
                        }
                        let shown = whole.as_ref().is_ok_and(|rows| rows.iter().any(|row| row.key.id == candidate));
                        s.asset_studio_ui.shared_rows = whole.unwrap_or_default();
                        let id = candidate.to_string();
                        if !shown {
                            format!("{} · {}", s.language.text("Shared version is saved. Reopen Geometry to refresh its review", "Общая модель сохранена. Заново откройте «Геометрию»"), &id[..8])
                        } else if status == ReturnStatus::Accepted {
                            format!("{} · {}", s.language.text("Shared version is accepted. Choose View shared model","Общая модель уже одобрена. Нажмите «Посмотреть общую модель»"), &id[..8])
                        } else if reused {
                            format!("{} · {}", s.language.text("Shared version is already pending. Choose Review shared model","Общая модель уже ждёт проверки. Нажмите «Проверить общую модель»"), &id[..8])
                        } else {
                            format!("{} · {}", s.language.text("Shared version is pending. Choose Review shared model","Общая модель ждёт проверки. Нажмите «Проверить общую модель»"), &id[..8])
                        }
                    },
                    Ok((LocalSharedResult::RegisteredOnly { error }, _)) => {
                        format!("{}: {error}", s.language.text("File registered, but no shared model was queued", "Файл зарегистрирован, но общая модель не добавлена на проверку"))
                    },
                    Err(error) if still_active => error,
                    Err(_) => s.language.text("Shared return stopped before a new registration or review was saved.", "Импорт общей модели остановлен до сохранения новой версии.").into(),
                    _ => s.language.text("Reopen Geometry to refresh the shared model state.", "Заново откройте «Геометрию», чтобы обновить статус общей модели.").into(),
                });
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_shared_model_controls(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mut panel = div().flex().flex_col().gap_1();
        let Some(state) = &self.asset_studio_ui.shared_model_intake else { return panel; };
        let key = match state {
            Ok(key) => key,
            Err(error) => return panel.child(small(error.clone())),
        };
        panel = panel.child(small(format!(
            "{} {} · {}: {}",
            t("Accepted sheet", "Одобренный лист"),
            &key.sheet_id().to_string()[..8],
            t("Shared references", "Референсов"),
            key.members()
        )));
        if let Some(action) = &self.asset_studio_ui.shared_model_action {
            if action.modal.is_none() {
                if action.active.load(Ordering::Acquire) {
                    let active = action.active.clone();
                    panel = panel.child(div().flex().child(button(
                        "studio-shared-model-cancel", t("Cancel shared return", "Отменить импорт общей модели"), false, cx,
                        move |s, cx| {
                            if s.asset_studio_ui.shared_model_action.as_ref().is_some_and(|a| Arc::ptr_eq(&active, &a.active)) {
                                active.store(false, Ordering::Release);
                                s.status = Some(s.language.text("Cancel requested. A save that has already started may finish.", "Отмена запрошена. Если сохранение уже началось, оно может завершиться.").into());
                                cx.notify();
                            }
                        },
                    )));
                } else {
                    panel = panel.child(small(t("Cancel requested…", "Отмена запрошена…")));
                }
            }
            return panel;
        }
        if !self.can_begin_shared_model() {
            return panel;
        }
        let (pick, drop_key) = (key.clone(), key.clone());
        div().child(panel.id("studio-shared-model-drop")
            .child(small(t("Drop one segmented shared model here or choose a GLB, FBX, OBJ or ZIP file.", "Перетащите сюда одну сегментированную общую модель или выберите GLB, FBX, OBJ или ZIP.")))
            .child(div().flex().child(button(
                "studio-shared-model-choose", t("Choose shared model", "Выбрать общую модель"), false, cx,
                move |s, cx| s.pick_shared_model(pick.clone(), cx),
            )))
            .on_drop(cx.listener(move |s, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                s.drop_shared_model(drop_key.clone(), paths, cx);
            })))
    }
}
