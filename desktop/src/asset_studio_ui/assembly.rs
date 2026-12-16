use super::*;
use crate::asset_studio_jobs::assembly::{desktop_build, validate_shown};

#[derive(Clone, Copy)]
enum Action {
    Check,
    Build,
}

impl Studio {
    pub(super) fn reload_studio_assembly(&mut self, cx: &mut Context<Self>) {
        self.studio_assembly_action(Action::Check, cx);
    }

    fn studio_assembly_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if self.page != Page::Assets
            || !self.asset_studio_ui.open
            || draft.stage != Stage::Assembly
            || self.asset_studio_ui.new_job.is_some()
            || self.asset_studio_ui.picker.is_some()
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        let context = (root.clone(), pid.clone(), expected.clone());
        self.import_busy = true;
        self.status = Some(
            match action {
                Action::Check => "Checking accepted models and placements…",
                Action::Build => "Building the Composite scene with local Blender…",
            }
            .into(),
        );
        self.asset_studio_ui.assembly = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let saved = match action {
                Action::Check => asset_studio_jobs::open_drafts(&root, &pid)?
                    .into_iter()
                    .find(|row| row.id == expected.id && row.stage == Stage::Assembly)
                    .ok_or("This job is no longer in Assembly. Select the job again.")?,
                Action::Build => desktop_build(&root, &pid, &expected)?,
            };
            // Keep a confirmed successful Build intact even if the subsequent
            // read discovers a later edit. It was saved as Pending, never accepted.
            let state = validate_shown(&root, &pid, &saved);
            Ok::<_, String>((saved, state))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets
                    && s.asset_studio_ui.open
                    && s.asset_studio_ui.new_job.is_none()
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == context.0 && p.info.id == context.1)
                    && s.asset_studio_ui.selected.as_ref() == Some(&context.2)
                {
                    match result {
                        Ok((saved, state)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.assembly = Some(state);
                            if matches!(action, Action::Build) {
                                s.status = Some(
                                    "Scene saved for review. Nothing was accepted or exported."
                                        .into(),
                                );
                            }
                        }
                        Err(error) => s.asset_studio_ui.assembly = Some(Err(error)),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_assembly(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(draft.name.clone()))
            .child(small("05  ASSEMBLY"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "studio-back-geometry",
                        "Back to Geometry",
                        false,
                        cx,
                        |s, cx| s.switch_studio_stage(Stage::Geometry, cx),
                    ))
                    .child(button(
                        "studio-assembly-check",
                        "Check inputs again",
                        false,
                        cx,
                        |s, cx| s.studio_assembly_action(Action::Check, cx),
                    )),
            );
        let mut body = div()
            .id("studio-assembly-readiness")
            .flex()
            .flex_col()
            .gap_2();
        let state = match self.asset_studio_ui.assembly.as_ref() {
            Some(Ok(state)) if state.id == draft.id && state.stage == Stage::Assembly => state,
            Some(Err(error)) => return page.child(body.child(small(error.clone()))),
            _ => {
                return page.child(body.child(small(if self.import_busy {
                    "Working on the selected Assembly…"
                } else {
                    "Check the current inputs to continue."
                })));
            }
        };
        let mode_note = match state.mode {
            Mode::Composite => {
                "Composite places accepted models using the accepted Composition plan."
            }
            Mode::PropSet => {
                "Prop Set keeps separate models. It does not need placements or a scene."
            }
        };
        let ready = state.masters.iter().filter(|m| m.ready).count();
        body = body
            .child(small(mode_note))
            .child(title(if state.ready {
                "Inputs verified"
            } else {
                "Inputs need attention"
            }))
            .child(small(format!(
                "{ready}/{} accepted masters · {} saved placements",
                state.masters.len(),
                state.placement_count
            )));
        for issue in &state.issues {
            body = body.child(small(issue.clone()));
        }
        if state.mode == Mode::Composite {
            match state.scene_status {
                "pending" => {
                    let caption = state.scene_candidate.map_or_else(|| "Pending scene".to_owned(),
                        |id| format!("Pending scene · {}", &id.to_string()[..8]));
                    body = body.child(title(caption)).child(small(
                        "Packed BLEND and full GLB saved. Manual scene review and export are not available here yet.",
                    ));
                }
                "stale" => body = body.child(small("A previous scene is no longer current. Its files were kept.")),
                "unverified" => body = body.child(small("Saved scene files could not be verified. Restore an intact backup before using them.")),
                _ => (),
            }
            if state.can_build_scene && !self.import_busy && !self.chat.busy() {
                body = body.child(button(
                    "studio-assembly-build",
                    "Build scene from current placements",
                    true,
                    cx,
                    |s, cx| s.studio_assembly_action(Action::Build, cx),
                ));
            }
        } else if state.ready {
            body = body.child(small("Independent model export is not available here yet."));
        }
        for row in &state.masters {
            let route = match row.master.route.as_str() {
                "module" => "Module",
                "shared-prop" => "Shared prop",
                _ => "Foliage",
            };
            let mut master = div()
                .id(SharedString::from(format!(
                    "studio-assembly-master-{}",
                    row.master.id
                )))
                .flex()
                .flex_col()
                .gap_1()
                .child(small(format!(
                    "{} · {route} · {}",
                    row.master.name,
                    if row.ready {
                        "Verified"
                    } else if row.master.issues.is_empty() {
                        "Not checked"
                    } else {
                        "Blocked"
                    }
                )));
            for reason in &row.master.issues {
                master = master.child(small(reason.clone()));
            }
            body = body.child(master);
        }
        for warning in &state.warnings {
            body = body.child(small(warning.clone()));
        }
        page = page.child(body);
        page
    }
}
