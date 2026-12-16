use super::*;
use crate::asset_studio_jobs::{
    assembly::{SceneReviewKey, desktop_build, review_scene, validate_shown},
    catalog::Decision,
};
use std::path::Path;

#[derive(Clone, Copy)]
enum Action {
    Check,
    Build,
}

impl Studio {
    pub(super) fn assembly_matches(&self, root: &Path, pid: &str, draft: &Draft) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && self.entry.is_none()
            && draft.stage == Stage::Assembly
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == root && p.info.id == pid)
            && self.asset_studio_ui.selected.as_ref() == Some(draft)
    }

    pub(super) fn reload_studio_assembly(&mut self, cx: &mut Context<Self>) {
        self.studio_assembly_action(Action::Check, cx);
    }

    fn studio_assembly_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if !self.assembly_matches(&project.root, &project.info.id, draft)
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
        self.asset_studio_ui.module_preview = None;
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
                if s.assembly_matches(&context.0, &context.1, &context.2) {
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
                                    "Scene saved as Pending. Inspect it before accepting.".into(),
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

    pub(super) fn apply_assembly_scene_decision(
        &mut self,
        root: PathBuf,
        pid: String,
        shown: Draft,
        key: SceneReviewKey,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        // Called only after the shared viewer has verified the identity of
        // the selected surface, and actual paint for an Accept.
        self.import_busy = true;
        self.status = Some("Checking this scene and its accepted inputs before saving…".into());
        cx.notify();
        let context = (root.clone(), pid.clone(), shown.clone());
        let task = cx.background_executor().spawn(async move {
            let result = review_scene(&root, &pid, &shown, &key, decision);
            let state = validate_shown(&root, &pid, result.as_ref().unwrap_or(&shown));
            (result, state)
        });
        cx.spawn(async move |entity, cx| {
            let (result, state) = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.assembly_matches(&context.0, &context.1, &context.2) {
                    s.asset_studio_ui.module_preview = None;
                    s.asset_studio_ui.assembly = Some(state);
                    match result {
                        Ok(saved) => {
                            if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id) {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.status = Some(match decision {
                                Decision::Accept => "Scene accepted. Individual accepted models were not changed.",
                                Decision::Reject => "Scene rejected. Any previously accepted scene was kept.",
                            }.into());
                        }
                        Err(why) => s.status = Some(why),
                    }
                }
                cx.notify();
            });
        }).detach();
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
            if let Some(pending) = &state.pending_scene {
                let id = pending.candidate_id.to_string();
                match pending.status {
                    "pending" => {
                        body = body.child(title(format!("Pending scene · {}", &id[..8])))
                            .child(small("Inspect and decide on this scene before building another."));
                        if let Some(key) = pending.key.clone()
                            && !self.import_busy && !self.chat.busy()
                        {
                            body = body.child(button(
                                SharedString::from(format!("studio-review-scene-{id}")),
                                "Inspect scene", true, cx,
                                move |s, cx| s.open_assembly_scene_preview(key.clone(), cx),
                            ));
                        }
                    }
                    "unverified" => body = body.child(small(format!(
                        "Pending scene {} could not be verified. Restore intact scene files before reviewing it.", &id[..8]
                    ))),
                    "stale" => body = body.child(small(format!(
                        "Earlier pending scene {} is out of date. Its files were kept.", &id[..8]
                    ))),
                    _ => (),
                }
            }
            if let Some(accepted) = &state.accepted_scene {
                let id = accepted.candidate_id.to_string();
                match accepted.status {
                    "accepted" => {
                        body = body.child(title(format!("Accepted scene · {}", &id[..8])))
                            .child(small("Scene export is not available here yet."));
                        if let Some(key) = accepted.key.clone()
                            && !self.import_busy && !self.chat.busy()
                        {
                            body = body.child(button(
                                SharedString::from(format!("studio-view-scene-{id}")),
                                "View accepted scene", false, cx,
                                move |s, cx| s.open_assembly_scene_preview(key.clone(), cx),
                            ));
                        }
                    }
                    "unverified" => body = body.child(small(format!(
                        "Accepted scene {} could not be verified. Its prior decision was kept.", &id[..8]
                    ))),
                    "stale" => body = body.child(small(format!(
                        "Previously accepted scene {} is out of date. Build and inspect a current scene.", &id[..8]
                    ))),
                    _ => (),
                }
            }
            if state.scene_status == "rejected" {
                body = body.child(small(
                    "The previous scene was rejected. You can build a new version.",
                ));
            } else if state.scene_status == "stale"
                && state.pending_scene.is_none()
                && state.accepted_scene.is_none()
            {
                body = body.child(small("Earlier scenes remain in history."));
            }
            if let Some(surface) = self.studio_assembly_scene_surface(cx) {
                body = body.child(surface);
            }
            if state.can_build_scene && !self.import_busy && !self.chat.busy() {
                body = body.child(button(
                    "studio-assembly-build",
                    if state.scene_status == "accepted" || state.scene_status == "rejected" {
                        "Build another scene"
                    } else {
                        "Build scene from current placements"
                    },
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
