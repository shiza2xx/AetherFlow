use super::*;
use crate::asset_studio_jobs::Stage;

impl Studio {
    pub(super) fn switch_studio_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || self.asset_studio_ui.picker.is_some()
            || self.entry.is_some()
            || self.asset_studio_ui.brief.is_some()
            || self.asset_studio_ui.reference_preview.is_some()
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
        self.status = Some("Checking Asset Studio stage…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let saved = asset_studio_jobs::set_stage(&root, &pid, &expected, stage)?;
            let prepared = if stage == Stage::Source {
                crop::Prepared::load(&root, &saved)
            } else {
                Ok(None)
            };
            Ok::<_, String>((saved, prepared))
        });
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
                        Ok((saved, prepared)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.install_studio_source_view(prepared, cx);
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_composition(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(draft.name.clone()))
            .child(small("02  COMPOSITION"))
            .child(div().child(draft.target.clone()))
            .child(small(if draft.reference_plan.enabled {
                "Reference plan enabled. Files must be verified before use."
            } else {
                "Reference plan disabled. There is no active plan input."
            }))
            .child(small(
                "The catalog editor is not available in this build. No catalog has been generated.",
            ))
            .child(button(
                "studio-return-source",
                "Back to Source",
                false,
                cx,
                |s, cx| {
                    s.switch_studio_stage(Stage::Source, cx);
                },
            ))
    }
}
