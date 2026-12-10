use super::*;
use asset_studio_jobs::{
    Stage,
    catalog::image_roles::module_return::{self, Binding},
};
use std::path::Path;

impl Studio {
    fn scope_matches(&self, root: &Path, pid: &str, draft: &Draft) -> bool {
        self.page == Page::Assets
            && draft.stage == Stage::Geometry
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == root && p.info.id == pid)
            && self.asset_studio_ui.selected.as_ref() == Some(draft)
    }

    fn pick_module_glb(&mut self, shown: Binding, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.scope_matches(&root, &pid, &expected)
        {
            return;
        }
        let ticket = Arc::new(());
        self.asset_studio_ui.picker = Some(ticket.clone());
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose one module GLB".into()),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let paths = picker.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .asset_studio_ui
                    .picker
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &ticket))
                {
                    return;
                }
                s.asset_studio_ui.picker = None;
                if !s.scope_matches(&root, &pid, &expected) {
                    cx.notify();
                    return;
                }
                match paths {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        s.import_module_glb(root, pid, expected, shown, items.remove(0), cx);
                    }
                    Ok(Ok(None)) => (),
                    Ok(Ok(Some(_))) => s.status = Some("Choose exactly one module GLB.".into()),
                    _ => s.status = Some("Cannot open the local module GLB chooser.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_module_glb(
        &mut self,
        root: PathBuf,
        pid: String,
        expected: Draft,
        binding: Binding,
        source: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.import_busy = true;
        self.status = Some("Verifying the module and its accepted references…".into());
        cx.notify();
        let target = (root.clone(), pid.clone(), expected.clone());
        let task = cx.background_executor().spawn(async move {
            let (saved, added) = module_return::import(&root, &pid, &expected, &binding, &source)?;
            let rows = module_return::rows(&root, &pid, &saved).unwrap_or_default();
            Ok::<_, String>((saved, added, rows))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.scope_matches(&target.0, &target.1, &target.2) {
                    match result {
                        Ok((saved, added, rows)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.module_rows = rows;
                            s.status = Some(
                                if added {
                                    "Module GLB saved as pending. Nothing approved."
                                } else {
                                    "This exact module GLB is already pending."
                                }
                                .into(),
                            );
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_module_returns(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = div().flex().flex_col().gap_2();
        let rows = &self.asset_studio_ui.module_rows;
        if rows.is_empty() {
            return panel;
        }
        panel = panel.child(title("Individual geometry"));
        for (index, row) in rows.iter().enumerate() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(small(row.name.clone()));
            if let Some(name) = &row.pending_name {
                section = section.child(small(if row.damaged {
                    format!("Saved pending GLB failed verification: {name}")
                } else {
                    format!("Pending review: {name}")
                }));
            } else if let Some(shown) = &row.binding {
                let shown = shown.clone();
                section = section.child(div().flex().child(button(
                    ("studio-return-module", index),
                    "Choose module GLB",
                    false,
                    cx,
                    move |s, cx| s.pick_module_glb(shown.clone(), cx),
                )));
            } else {
                section = section.child(small(
                    "Accept the matching Front and export current photos to import this module.",
                ));
            }
            if row.earlier > 0 {
                section = section.child(small(format!(
                    "{} saved model(s) outside the current import scope",
                    row.earlier
                )));
            }
            panel = panel.child(section);
        }
        panel.child(small(
            "Model review and acceptance are not available in this build.",
        ))
    }
}
