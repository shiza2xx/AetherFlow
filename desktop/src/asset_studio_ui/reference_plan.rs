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
        self.status = Some("Checking reference plan inputs…".into());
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
                                    s.status = Some("Analysis prompt copied. Nothing sent.".into());
                                }
                                (Action::Preview, Some(text)) => {
                                    s.asset_studio_ui.reference_preview = Some((text, current));
                                }
                                (Action::Import, _) => {
                                    s.status =
                                        Some("Reference plan saved. Still on Source.".into());
                                }
                                _ => {}
                            }
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_reference_plan(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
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
                    "Disable reference plan"
                } else {
                    "Enable reference plan"
                },
                false,
                cx,
                move |s, cx| s.reference_plan_action(Action::Toggle(!enabled), cx),
            ));
        if enabled && draft.source.is_some() {
            controls = if status == "prepared" {
                controls.child(button(
                    "studio-reference-copy",
                    "Copy analysis prompt",
                    true,
                    cx,
                    |s, cx| s.reference_plan_action(Action::CopyPrompt, cx),
                ))
            } else {
                controls.child(button(
                    "studio-reference-prepare",
                    "Prepare reference inputs",
                    true,
                    cx,
                    |s, cx| s.reference_plan_action(Action::Prepare, cx),
                ))
            };
        }
        if enabled && status == "prepared" {
            controls = controls.child(button(
                "studio-reference-import",
                "Import plan.md",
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
                    "View accepted plan"
                } else {
                    "View previous plan"
                },
                false,
                cx,
                |s, cx| s.reference_plan_action(Action::Preview, cx),
            ));
        }
        let label = if !enabled {
            "Reference plan is off."
        } else if draft.source.is_none() {
            "Attach a source image before preparing inputs."
        } else {
            match status {
                "prepared" if current => {
                    "Accepted plan recorded. Continue verifies the saved files."
                }
                "prepared" => "Inputs prepared locally. Import a completed plan.md to accept it.",
                "stale" => "The saved inputs no longer match the source, crop or brief.",
                _ => "Prepare the source files and prompt locally.",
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
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_center()
                    .child(title("Reference plan"))
                    .child(button(
                        "studio-reference-close-preview",
                        "Back to Source",
                        false,
                        cx,
                        |s, cx| {
                            s.asset_studio_ui.reference_preview = None;
                            cx.notify();
                        },
                    )),
            )
            .child(small(if current {
                "Accepted version · current source"
            } else {
                "Previous accepted version · not active for the current source"
            }))
            .child(div().min_w_0().child(text.to_owned()))
    }
}
