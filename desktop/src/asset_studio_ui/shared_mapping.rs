//! Local preparation and explicit clipboard dispatch without launching a tool.
use super::*;
use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
    self, MappingRequest, ReturnStatus, ReviewKey, ReviewRow,
};

pub(super) struct MappingUi {
    key: ReviewKey,
    token: Arc<()>,
    request: Option<Arc<MappingRequest>>,
    checking: bool,
    notice: Option<String>,
}

impl Studio {
    fn mapping_row_current(&self, key: &ReviewKey) -> bool {
        self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && key.status == ReturnStatus::Accepted
            && self
                .asset_studio_ui
                .shared_rows
                .iter()
                .any(|row| &row.key == key && !row.partitioned)
    }

    fn check_shared_mapping(&mut self, key: ReviewKey, copy: bool, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, draft) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.shared_mapping_verify.is_some()
            || !self.scope_matches(&root, &pid, &draft)
            || !self.mapping_row_current(&key)
        {
            return;
        }
        let shown = if copy {
            let Some(request) = self
                .asset_studio_ui
                .shared_mapping
                .as_ref()
                .filter(|p| p.key == key && !p.checking)
                .and_then(|p| p.request.clone())
            else {
                return;
            };
            Some(request)
        } else {
            None
        };
        let token = Arc::new(());
        // Keep at most one bounded proof live even if the panel is closed
        // or replaced by a different project before its reads finish.
        self.shared_mapping_verify = Some(token.clone());
        self.asset_studio_ui.shared_mapping = Some(MappingUi {
            key: key.clone(),
            token: token.clone(),
            request: shown.clone(),
            checking: true,
            notice: None,
        });
        self.status = None;
        cx.notify();
        let (work_root, work_project, work_draft, work_key) =
            (root.clone(), pid.clone(), draft.clone(), key.clone());
        let task = cx.background_executor().spawn(async move {
            shared_sheet::desktop_mapping_request(&work_root, &work_project, &work_draft, &work_key)
        });
        cx.spawn(async move |entity, cx| {
            let checked = task.await;
            let _ = entity.update(cx, |s, cx| {
                if s.shared_mapping_verify.as_ref().is_some_and(|p| Arc::ptr_eq(p, &token)) {
                    s.shared_mapping_verify = None;
                }
                if !s
                    .asset_studio_ui
                    .shared_mapping
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(&token, &p.token))
                {
                    return;
                }
                if s.import_busy
                    || s.chat.busy()
                    || s.asset_studio_ui.picker.is_some()
                    || !s.scope_matches(&root, &pid, &draft)
                    || !s.mapping_row_current(&key)
                {
                    s.asset_studio_ui.shared_mapping = None;
                    cx.notify();
                    return;
                }
                let panel = s.asset_studio_ui.shared_mapping.as_mut().unwrap();
                panel.checking = false;
                let result = checked.and_then(|checked| {
                    checked.recheck(&root)?;
                    Ok(checked.request)
                });
                match (result, shown) {
                    (Ok(request), Some(old)) if request == *old => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(request.text));
                        panel.notice = Some(s.language.text("Mapping request copied. Nothing sent.", "Запрос на сопоставление скопирован. Ничего не отправлено.").into());
                    }
                    (Ok(request), None) => panel.request = Some(Arc::new(request)),
                    (Ok(_), Some(_)) => {
                        panel.request = None;
                        panel.notice = Some(
                            s.language.text("The inputs changed. Nothing copied; prepare the request again.", "Исходные данные изменились. Ничего не скопировано. Подготовьте запрос заново.").into(),
                        );
                    }
                    (Err(error), _) => {
                        panel.request = None;
                        panel.notice = Some(if copy {
                            format!("{error} {}", s.language.text("Nothing copied.", "Ничего не скопировано."))
                        } else {
                            error
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_shared_mapping_action(
        &self,
        row: &ReviewRow,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if row.key.status != ReturnStatus::Accepted {
            return None;
        }
        if row.partitioned {
            return Some(div().child(
                small(self.language.text("Already separated. Review Separated prop models.", "Модель уже разделена. Проверьте результат в разделе «Отделённые модели предметов».")).id(SharedString::from(
                    format!("studio-shared-mapping-complete-{}", row.key.id),
                )),
            ));
        }
        let key = row.key.clone();
        Some(div().child(button(
            SharedString::from(format!("studio-prepare-shared-mapping-{}", key.id)),
            self.language.text("Prepare component mapping", "Подготовить сопоставление частей"),
            false,
            cx,
            move |s, cx| s.check_shared_mapping(key.clone(), false, cx),
        )))
    }

    pub(super) fn studio_shared_mapping_preview(
        &self,
        row: &ReviewRow,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let prepared = self.asset_studio_ui.shared_mapping.as_ref()?;
        if prepared.key != row.key || row.partitioned {
            return None;
        }
        let key = row.key.clone();
        let close_key = key.clone();
        let mut actions = div().flex().flex_wrap().gap_2();
        if !prepared.checking && prepared.request.is_some() {
            actions = actions.child(button(
                "studio-copy-shared-mapping",
                self.language.text("Copy mapping request", "Скопировать запрос на сопоставление"),
                true,
                cx,
                move |s, cx| s.check_shared_mapping(key.clone(), true, cx),
            ));
        }
        let layout = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(self.language.text("Component mapping request", "Запрос на сопоставление частей")))
            .child(actions.child(button(
                "studio-close-shared-mapping",
                self.language.text("Close request", "Закрыть запрос"),
                false,
                cx,
                move |s, cx| {
                    if s.asset_studio_ui
                        .shared_mapping
                        .as_ref()
                        .is_some_and(|p| p.key == close_key)
                    {
                        s.asset_studio_ui.shared_mapping = None;
                        cx.notify();
                    }
                },
            )));
        let layout = layout
            .children(
                prepared
                    .checking
                    .then(|| small(self.language.text("Checking the exact shared model, sheet and references…", "Проверяю выбранную модель, лист и референсы…"))),
            )
            .children(prepared.notice.as_ref().map(|notice| small(notice.clone())));
        Some(
            div().child(layout.id("studio-shared-mapping-preview").children(
                prepared.request.as_ref().map(|request| {
                    let source = row.key.id.to_string();
                    let sheet = request.sheet_id.to_string();
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(small(format!(
                            "{} {} · {} {} · {}: {}",
                            self.language.text("Shared model", "Общая модель"), &source[..8],
                            self.language.text("Sheet", "Лист"), &sheet[..8],
                            self.language.text("References", "Референсов"), request.member_count
                        )))
                        .child(small(
                            self.language.text("Paste into your agent for this project. Copying does not run Blender or send anything.", "Вставьте запрос в чат агента по этому проекту. Копирование не запускает Blender и ничего не отправляет."),
                        ))
                        .child(
                            div()
                                .id("studio-shared-mapping-request-text")
                                .min_w_0()
                                .max_h(px(160.))
                                .overflow_y_scroll()
                                .child(small(request.text.clone())),
                        )
                }),
            )),
        )
    }
}
