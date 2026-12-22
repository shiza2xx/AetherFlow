//! Native chooser/drop for the exact, deliberately selected shared prop.
use super::*;
use crate::asset_studio_jobs::catalog::image_roles::{
    module_return,
    shared_sheet::{self, LocalMaterialResult, MaterialIntakeKey},
};
use gpui::ExternalPaths;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct MaterialAction {
    pub(super) modal: Option<Arc<()>>,
    pub(super) active: Arc<AtomicBool>,
}

impl Drop for MaterialAction {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

impl Studio {
    fn material_target(&self, key: &MaterialIntakeKey) -> Option<(PathBuf, String, Draft)> {
        let (project, draft) = (
            self.project.as_ref()?,
            self.asset_studio_ui.selected.as_ref()?,
        );
        (self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && self.scope_matches(&project.root, &project.info.id, draft)
            && self
                .asset_studio_ui
                .material_rows
                .iter()
                .any(|row| row.intake.as_ref() == Some(key)))
        .then(|| (project.root.clone(), project.info.id.clone(), draft.clone()))
    }

    fn can_begin_local_material(&self) -> bool {
        !self.import_busy
            && !self.chat.busy()
            && self.asset_studio_ui.picker.is_none()
            && self.asset_studio_ui.material_action.is_none()
            && self.asset_studio_ui.handoff_action.is_none()
    }

    pub(super) fn pick_studio_material(&mut self, key: MaterialIntakeKey, cx: &mut Context<Self>) {
        if !self.can_begin_local_material() {
            return;
        }
        let Some(target) = self.material_target(&key) else {
            return;
        };
        let modal = Arc::new(());
        self.asset_studio_ui.picker = Some(modal.clone());
        self.asset_studio_ui.material_action = Some(MaterialAction {
            modal: Some(modal.clone()),
            active: Arc::new(AtomicBool::new(true)),
        });
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.language.text("Choose one textured GLB, FBX, OBJ or ZIP", "Выберите один GLB, FBX, OBJ или ZIP с текстурами").into()),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let choice = picker.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .asset_studio_ui
                    .picker
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &modal))
                    || !s
                        .asset_studio_ui
                        .material_action
                        .as_ref()
                        .and_then(|a| a.modal.as_ref())
                        .is_some_and(|p| Arc::ptr_eq(p, &modal))
                {
                    return;
                }
                s.asset_studio_ui.picker = None;
                if s.material_target(&key).as_ref() != Some(&target) {
                    s.asset_studio_ui.material_action = None;
                    cx.notify();
                    return;
                }
                match choice {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        s.asset_studio_ui.material_action.as_mut().unwrap().modal = None;
                        s.stage_studio_material(target, key, paths.remove(0), cx);
                    }
                    other => {
                        s.asset_studio_ui.material_action = None;
                        match other {
                            Ok(Ok(None)) => (),
                            Ok(Ok(Some(_))) => {
                                s.status = Some(s.language.text("Choose exactly one textured GLB, FBX, OBJ or ZIP.", "Выберите ровно один GLB, FBX, OBJ или ZIP с текстурами.").into())
                            }
                            _ => s.status = Some(s.language.text("Cannot open the textured GLB, FBX, OBJ or ZIP chooser.", "Не удалось открыть окно выбора GLB, FBX, OBJ или ZIP с текстурами.").into()),
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn drop_studio_material(
        &mut self,
        key: MaterialIntakeKey,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        if !self.can_begin_local_material() {
            return;
        }
        let Some(target) = self.material_target(&key) else {
            return;
        };
        let [path] = paths.paths() else {
            self.status = Some(self.language.text("Drop exactly one textured GLB, FBX, OBJ or ZIP.", "Перетащите ровно один GLB, FBX, OBJ или ZIP с текстурами.").into());
            cx.notify();
            return;
        };
        self.asset_studio_ui.material_action = Some(MaterialAction {
            modal: None,
            active: Arc::new(AtomicBool::new(true)),
        });
        self.stage_studio_material(target, key, path.clone(), cx);
    }

    fn stage_studio_material(
        &mut self,
        target: (PathBuf, String, Draft),
        key: MaterialIntakeKey,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy
            || self.chat.busy()
            || self.material_target(&key).as_ref() != Some(&target)
        {
            self.asset_studio_ui.material_action = None;
            return;
        }
        let Some(action) = &self.asset_studio_ui.material_action else {
            return;
        };
        let active = action.active.clone();
        let work = active.clone();
        let (root, pid, expected) = target.clone();
        self.import_busy = true;
        self.status = Some(self.language.text("Verifying the model and its accepted references…", "Проверяю модель и его одобренные референсы…").into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result =
                shared_sheet::intake_local_material(&root, &pid, &expected, &key, &path, &work)?;
            let rows = match &result {
                LocalMaterialResult::Pending { draft, .. } => Some((
                    module_return::rows(&root, &pid, draft).unwrap_or_default(),
                    shared_sheet::review_rows(&root, &pid, draft).unwrap_or_default(),
                    shared_sheet::partition_review_rows(&root, &pid, draft).unwrap_or_default(),
                    shared_sheet::material_review_rows(&root, &pid, draft).unwrap_or_default(),
                )),
                LocalMaterialResult::RegisteredOnly { .. } => None,
            };
            Ok::<_, String>((result, rows))
        });
        cx.spawn(async move |entity,cx| {
            let result = task.await;
            let _ = entity.update(cx,|s,cx| {
                s.import_busy = false;
                if !s.asset_studio_ui.material_action.as_ref().is_some_and(|a| Arc::ptr_eq(&a.active,&active)) {
                    cx.notify(); return;
                }
                s.asset_studio_ui.material_action = None;
                if !s.asset_studio_ui.open || s.asset_studio_ui.new_job.is_some() || !s.scope_matches(&target.0,&target.1,&target.2) {
                    cx.notify();return;
                }
                s.status = Some(match result {
                    Ok((LocalMaterialResult::Pending {draft,candidate,reused},Some((modules,whole,parts,materials)))) => {
                        if let Some(row)=s.asset_studio_ui.rows.iter_mut().find(|d|d.id==draft.id) {*row=draft.clone();}
                        s.asset_studio_ui.selected=Some(draft);
                        s.asset_studio_ui.module_rows=modules;
                        s.asset_studio_ui.shared_rows=whole;
                        s.asset_studio_ui.partition_rows=parts;
                        s.asset_studio_ui.material_rows=materials;
                        s.asset_studio_ui.module_preview=None;
                        let id=candidate.to_string();
                        let message = if reused {
                            s.language.text("Material version is already saved", "Версия материала уже сохранена")
                        } else {
                            s.language.text("Material awaits review. Choose Review textured return","Материал ждёт проверки. Нажмите «Проверить материал»")
                        };
                        format!("{message} · {}", &id[..8])
                    },
                    Ok((LocalMaterialResult::RegisteredOnly{error},_)) => format!("{}: {error}", s.language.text("Model registered, but no material was queued", "Модель зарегистрирована, но материал не добавлен на проверку")),
                    Err(error) => error,
                    _ => s.language.text("The material return state could not be refreshed. Reopen Geometry.", "Не удалось обновить статус материала. Заново откройте «Геометрию».").into(),
                });
                cx.notify();
            });
        }).detach();
    }
}
