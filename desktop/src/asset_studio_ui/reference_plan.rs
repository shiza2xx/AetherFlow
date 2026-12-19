use super::*;
use crate::asset_studio_jobs::reference_plan::{self, Action};

impl Studio {
    fn reference_plan_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || self.asset_studio_ui.picker.is_some()
            || self.entry.is_some()
        {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let expected = draft.clone();
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone(), draft.id.clone());
        self.asset_studio_ui.crop_drag = None;
        self.asset_studio_ui.error = None;
        self.import_busy = true;
        self.status = Some(self.language.text("Checking reference plan inputs…", "Проверка исходных данных для плана…").into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { reference_plan::apply(&root, &pid, &expected, action) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui
                        .selected
                        .as_ref()
                        .is_some_and(|d| d.id == scope.2)
                {
                    match result {
                        Ok((saved, content)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            let current = saved.reference_plan.plan_current(&saved);
                            s.asset_studio_ui.selected = Some(saved);
                            match (action, content) {
                                (Action::CopyPrompt, Some(prompt)) => {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(prompt));
                                    s.status = Some(s.language.text("Analysis prompt copied. Nothing sent.", "Запрос на анализ скопирован. Ничего не отправлено.").into());
                                }
                                (Action::Preview, Some(text)) => {
                                    s.asset_studio_ui.reference_preview = Some((text, current));
                                }
                                (Action::Import, _) => {
                                    s.status =
                                        Some(s.language.text("Reference plan saved. Still on Source.", "План референсов сохранён. Ты по-прежнему на этапе «Исходник».").into());
                                }
                                _ => {}
                            }
                        }
                        Err(error) => {
                            let summary = match action {
                                Action::Toggle(_) => "Не удалось переключить план референсов.",
                                Action::Prepare => "Не удалось подготовить данные для плана.",
                                Action::CopyPrompt => "Не удалось скопировать запрос на анализ.",
                                Action::Import if error.starts_with("Cannot read plan.md from the current input folder:") =>
                                    "Не удалось прочитать plan.md. Проверь файл в папке подготовленных данных.",
                                Action::Import => "Не удалось импортировать plan.md.",
                                Action::Preview => "Не удалось открыть сохранённый план референсов.",
                            };
                            let localized = s.language.text("", summary);
                            s.status = Some(if localized.is_empty() {
                                error
                            } else {
                                format!("{localized} {error}")
                            });
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_reference_plan(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let enabled = draft.reference_plan.enabled;
        let status = draft.reference_plan.status(draft);
        let mut controls = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child(button(
                "studio-reference-toggle",
                if enabled {
                    t("Disable reference plan", "Выключить план референсов")
                } else {
                    t("Enable reference plan", "Включить план референсов")
                },
                false,
                cx,
                move |s, cx| s.reference_plan_action(Action::Toggle(!enabled), cx),
            ));
        if enabled && draft.source.is_some() {
            controls = if status == "prepared" {
                controls.child(button(
                    "studio-reference-copy",
                    t("Copy analysis prompt", "Скопировать запрос на анализ"),
                    true,
                    cx,
                    |s, cx| s.reference_plan_action(Action::CopyPrompt, cx),
                ))
            } else {
                controls.child(button(
                    "studio-reference-prepare",
                    t("Prepare reference inputs", "Подготовить данные для плана"),
                    true,
                    cx,
                    |s, cx| s.reference_plan_action(Action::Prepare, cx),
                ))
            };
        }
        if enabled && status == "prepared" {
            controls = controls.child(button(
                "studio-reference-import",
                t("Import plan.md", "Импортировать plan.md"),
                false,
                cx,
                |s, cx| s.reference_plan_action(Action::Import, cx),
            ));
        }
        let current = draft.reference_plan.plan_current(draft);
        if draft.reference_plan.has_plan() {
            controls = controls.child(button(
                "studio-reference-preview",
                if current {
                    t("View accepted plan", "Открыть принятый план")
                } else {
                    t("View previous plan", "Открыть предыдущий план")
                },
                false,
                cx,
                |s, cx| s.reference_plan_action(Action::Preview, cx),
            ));
        }
        let label = if !enabled {
            t("Reference plan is off.", "План референсов выключен.")
        } else if draft.source.is_none() {
            t("Attach a source image before preparing inputs.", "Сначала добавь исходное изображение.")
        } else {
            match status {
                "prepared" if current => {
                    t("Accepted plan recorded. Continue verifies the saved files.", "План принят. При переходе дальше приложение проверит сохранённые файлы.")
                }
                "prepared" => t("Inputs prepared locally. Import a completed plan.md to accept it.", "Данные подготовлены локально. Импортируй заполненный файл plan.md."),
                "stale" => t("The saved inputs no longer match the source, crop or brief.", "Сохранённые данные не соответствуют текущему исходнику, обрезке или заданию."),
                _ => t("Prepare the source files and prompt locally.", "Подготовь исходные файлы и запрос локально."),
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(controls)
            .child(small(label))
    }

    pub(super) fn studio_reference_preview(
        &self,
        text: &str,
        current: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_center()
                    .child(title(t("Reference plan", "План референсов")))
                    .child(button(
                        "studio-reference-close-preview",
                        t("Back to Source", "К исходнику"),
                        false,
                        cx,
                        |s, cx| {
                            s.asset_studio_ui.reference_preview = None;
                            cx.notify();
                        },
                    )),
            )
            .child(small(if current {
                t("Accepted version · current source", "Принятая версия · текущий исходник")
            } else {
                t("Previous accepted version · not active for the current source", "Предыдущая принятая версия · не используется для текущего исходника")
            }))
            .child(div().min_w_0().child(text.to_owned()))
    }
}
