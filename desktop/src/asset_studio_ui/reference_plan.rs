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
                        Ok((saved, prompt)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            if let Some(prompt) = prompt {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(prompt));
                                s.status = Some("Analysis prompt copied. Nothing sent.".into());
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
        let mut controls = div().flex().gap_1().items_center().child(button(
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
        let label = if !enabled {
            "Reference plan is off."
        } else if draft.source.is_none() {
            "Attach a source image before preparing inputs."
        } else {
            match status {
                "prepared" => "Inputs prepared locally. No analysis started.",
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
}
