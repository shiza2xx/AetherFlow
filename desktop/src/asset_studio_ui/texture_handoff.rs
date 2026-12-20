//! The local texture package and its explicit native folder dispatch.
use super::*;
use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
    self, CheckedTextureFolder, TextureHandoffSummary,
};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

pub(super) struct HandoffAction(Arc<AtomicBool>);

impl Drop for HandoffAction {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy)]
enum Intent {
    Prepare,
    Open(Uuid),
}

enum Done {
    Prepared(TextureHandoffSummary),
    Open(CheckedTextureFolder),
}

impl Studio {
    fn use_texture_handoff(&mut self, intent: Intent, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || !self.asset_studio_ui.open
            || self.asset_studio_ui.new_job.is_some()
            || self.asset_studio_ui.picker.is_some()
            || self.asset_studio_ui.material_action.is_some()
            || self.asset_studio_ui.handoff_action.is_some()
        {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let target = (project.root.clone(), project.info.id.clone(), draft.clone());
        if !self.scope_matches(&target.0, &target.1, &target.2) {
            return;
        }
        match intent {
            Intent::Prepare
                if !self
                    .asset_studio_ui
                    .material_rows
                    .iter()
                    .any(|r| r.ready_for_handoff) =>
            {
                return;
            }
            Intent::Open(id)
                if !self.asset_studio_ui.texture_handoff.as_ref().is_some_and(
                    |r| matches!(r,Ok(Some(summary)) if summary.operation_id == id),
                ) =>
            {
                return;
            }
            _ => (),
        }
        let active = Arc::new(AtomicBool::new(true));
        self.asset_studio_ui.handoff_action = Some(HandoffAction(active.clone()));
        let signal = active.clone();
        let (root, pid, expected) = target.clone();
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match intent {
                Intent::Prepare => {
                    shared_sheet::desktop_texture_handoff_prepare(&root, &pid, &expected, &signal)
                        .map(Done::Prepared)
                }
                Intent::Open(id) => {
                    shared_sheet::desktop_texture_handoff_open(&root, &pid, &expected, id)
                        .map(Done::Open)
                }
            }
        });
        cx.spawn(async move |entity,cx| {
            let result=task.await;
            let _=entity.update(cx,|s,cx| {
                if !s.asset_studio_ui.handoff_action.as_ref().is_some_and(|a| Arc::ptr_eq(&a.0,&active)) {return;}
                if s.asset_studio_ui.open && s.asset_studio_ui.new_job.is_none() && !s.import_busy
                    && s.scope_matches(&target.0,&target.1,&target.2) {
                    match result {
                        Ok(Done::Prepared(summary)) => {
                            s.asset_studio_ui.texture_handoff=Some(Ok(Some(summary)));
                            s.status=Some(s.language.text(
                                "Texture package prepared. Choose Open texture folder to see the files.",
                                "Пакет текстур готов. Нажмите «Открыть папку текстур», чтобы увидеть файлы.",
                            ).into());
                        },
                        Ok(Done::Open(checked)) => {
                            // Off-thread verification may finish after the
                            // clicked row or directory was replaced. Compare
                            // the same scope and checked file identities now.
                            match checked.path_for_dispatch(&target.0,&target.1,&target.2) {
                                Ok(path) => {
                                    cx.open_with_system(&path);
                                    s.asset_studio_ui.texture_handoff=Some(Ok(Some(checked.summary)));
                                    s.status=None;
                                },
                                Err(why) => {
                                    s.asset_studio_ui.texture_handoff=Some(Err(why.clone()));
                                    s.status=Some(why);
                                }
                            }
                        },
                        Err(why) => {
                            let why=why.replace("Read asset_job_get again.", s.language.text(
                                "Reopen Geometry before retrying.",
                                "Заново откройте «Геометрию» и повторите действие.",
                            ));
                            if matches!(intent,Intent::Open(_)) {s.asset_studio_ui.texture_handoff=Some(Err(why.clone()));}
                            s.status=Some(why);
                        }
                    }
                }
                s.asset_studio_ui.handoff_action=None;
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_texture_handoff(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let t = |en, ru| self.language.text(en, ru);
        let mut body = div()
            .id("studio-texture-handoff-summary")
            .flex()
            .flex_col()
            .gap_1()
            .child(title(t("Texture handoff", "Пакет для текстурирования")));
        let checking = self.asset_studio_ui.handoff_action.is_some();
        let controls = !checking
            && !self.import_busy
            && !self.chat.busy()
            && self.asset_studio_ui.picker.is_none();
        let eligible = self
            .asset_studio_ui
            .material_rows
            .iter()
            .any(|r| r.ready_for_handoff);
        if checking {
            body = body.child(small(t("Checking the local texture package…", "Проверяю локальный пакет текстур…")));
        }
        if eligible && controls {
            body = body.child(div().flex().child(button(
                "studio-prepare-texture-handoff",
                t("Prepare texture package", "Подготовить пакет текстур"),
                false,
                cx,
                |s, cx| s.use_texture_handoff(Intent::Prepare, cx),
            )));
        } else if !eligible && !checking {
            body = body.child(small(
                t("Accept a separated prop model and its original color Front first.", "Сначала одобрите отделённую модель предмета и её исходный цветной вид спереди."),
            ));
        }
        match &self.asset_studio_ui.texture_handoff {
            Some(Ok(Some(value))) => {
                body = body.child(small(format!(
                    "{} · {}: {} · {}: {}",
                    if value.waiting.is_empty() {
                        t("Package ready", "Пакет готов")
                    } else {
                        t("Partial package", "Пакет готов частично")
                    },
                    t("Props", "Предметов"),
                    value.props,
                    t("Files", "Файлов"),
                    value.files
                )));
                for (item, why) in &value.waiting {
                    body = body.child(small(format!("{item}: {why}")));
                }
                if controls {
                    let id = value.operation_id;
                    body = body.child(div().flex().child(button(
                        "studio-open-texture-handoff",
                        t("Open texture folder", "Открыть папку текстур"),
                        false,
                        cx,
                        move |s, cx| s.use_texture_handoff(Intent::Open(id), cx),
                    )));
                }
            }
            Some(Err(_)) => {
                body = body.child(small(
                    t("Saved texture package is outdated or unavailable. Prepare a new package.", "Сохранённый пакет текстур устарел или недоступен. Подготовьте новый пакет."),
                ));
            }
            _ => (),
        }
        body
    }
}
