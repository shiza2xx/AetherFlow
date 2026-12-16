use super::*;
use crate::asset_studio_jobs::{
    assembly::{
        SceneReviewKey,
        delivery::{Latest, desktop_export, desktop_latest, desktop_open},
        desktop_build, review_scene, validate_shown,
    },
    catalog::Decision,
};
use std::path::Path;

#[derive(Clone, Copy)]
enum Action {
    Check,
    Build,
    Export,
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
                Action::Export => "Exporting the accepted models with local Blender…",
            }
            .into(),
        );
        self.asset_studio_ui.assembly = None;
        self.asset_studio_ui.clear_assembly_delivery();
        self.asset_studio_ui.module_preview = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let saved = match action {
                Action::Check => asset_studio_jobs::open_drafts(&root, &pid)?
                    .into_iter()
                    .find(|row| row.id == expected.id && row.stage == Stage::Assembly)
                    .ok_or("This job is no longer in Assembly. Select the job again.")?,
                Action::Build => desktop_build(&root, &pid, &expected)?,
                Action::Export => {
                    desktop_export(&root, &pid, &expected)?;
                    expected
                }
            };
            // Keep a confirmed successful Build intact even if the subsequent
            // read discovers a later edit. It was saved as Pending, never accepted.
            let state = validate_shown(&root, &pid, &saved);
            let delivery = desktop_latest(&root, &pid, &saved);
            Ok::<_, String>((saved, state, delivery))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.assembly_matches(&context.0, &context.1, &context.2) {
                    match result {
                        Ok((saved, state, delivery)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.assembly = Some(state);
                            s.asset_studio_ui.assembly_delivery = Some(delivery);
                            if matches!(action, Action::Build) {
                                s.status = Some(
                                    "Scene saved as Pending. Inspect it before accepting.".into(),
                                );
                            } else if matches!(action, Action::Export) {
                                s.status = Some("Export saved in the project.".into());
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
        self.asset_studio_ui.clear_assembly_delivery();
        self.status = Some("Checking this scene and its accepted inputs before saving…".into());
        cx.notify();
        let context = (root.clone(), pid.clone(), shown.clone());
        let task = cx.background_executor().spawn(async move {
            let result = review_scene(&root, &pid, &shown, &key, decision);
            let state = validate_shown(&root, &pid, result.as_ref().unwrap_or(&shown));
            let delivery = desktop_latest(&root, &pid, result.as_ref().unwrap_or(&shown));
            (result, state, delivery)
        });
        cx.spawn(async move |entity, cx| {
            let (result, state, delivery) = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.assembly_matches(&context.0, &context.1, &context.2) {
                    s.asset_studio_ui.module_preview = None;
                    s.asset_studio_ui.assembly = Some(state);
                    s.asset_studio_ui.assembly_delivery = Some(delivery);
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

    fn studio_open_export_folder(&mut self, operation: uuid::Uuid, cx: &mut Context<Self>) {
        let (Some(project), Some(shown)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.asset_studio_ui.assembly_open.is_some()
            || !self.assembly_matches(&project.root, &project.info.id, shown)
            || !matches!(self.asset_studio_ui.assembly_delivery.as_ref(),
                Some(Ok(Latest::Current(s))) if s.operation_id == operation)
        {
            return;
        }
        let (root, pid, shown) = (project.root.clone(), project.info.id.clone(), shown.clone());
        let context = (root.clone(), pid.clone(), shown.clone());
        let ticket = Arc::new(());
        self.asset_studio_ui.assembly_open = Some(ticket.clone());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { desktop_open(&root, &pid, &shown, operation) });
        cx.spawn(async move |entity, cx| {
            let checked = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .asset_studio_ui
                    .assembly_open
                    .as_ref()
                    .is_some_and(|t| Arc::ptr_eq(t, &ticket))
                {
                    return;
                }
                s.asset_studio_ui.assembly_open = None;
                if !s.import_busy
                    && !s.chat.busy()
                    && s.asset_studio_ui.picker.is_none()
                    && s.assembly_matches(&context.0, &context.1, &context.2)
                    && matches!(s.asset_studio_ui.assembly_delivery.as_ref(),
                        Some(Ok(Latest::Current(r))) if r.operation_id == operation)
                {
                    match checked
                        .and_then(|c| c.path_for_dispatch(&context.0, &context.1, &context.2))
                    {
                        Ok(path) => cx.open_with_system(&path),
                        Err(why) => s.status = Some(format!("Cannot open this export: {why}")),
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
                            .child(small("Export uses this accepted version until another scene is accepted."));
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
        }
        let mut exports = div()
            .id("studio-assembly-export-summary")
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Export files"));
        if state.can_export && !self.import_busy && !self.chat.busy() {
            if state.mode == Mode::Composite
                && state
                    .pending_scene
                    .as_ref()
                    .is_some_and(|p| p.status != "stale")
            {
                exports = exports.child(small(
                    "This exports the accepted scene, not the pending replacement.",
                ));
            }
            exports = exports.child(button(
                "studio-assembly-export",
                if state.mode == Mode::Composite {
                    "Export accepted scene + models"
                } else {
                    "Export independent models"
                },
                true,
                cx,
                |s, cx| s.studio_assembly_action(Action::Export, cx),
            ));
        } else if let Some(why) = &state.export_blocker {
            exports = exports.child(small(why.clone()));
        }
        match self.asset_studio_ui.assembly_delivery.as_ref() {
            Some(Ok(Latest::Current(folder))) => {
                let id=folder.operation_id;
                let mode= if folder.scene_candidate_id.is_some() {"Scene + models"} else {"Independent models"};
                let formats=if folder.glb {"FBX + GLB"} else {"FBX"};
                exports=exports.child(small(format!("{mode} · {formats} · {} files · export {}",
                    folder.file_count,&id.to_string()[..8])));
                if self.asset_studio_ui.assembly_open.is_some() {
                    exports=exports.child(small("Checking the saved export folder…"));
                } else if !self.import_busy && !self.chat.busy() {
                    exports=exports.child(button("studio-assembly-open-export","Open export folder",
                        false,cx,move |s,cx|s.studio_open_export_folder(id,cx)));
                }
            }
            Some(Ok(Latest::Stale))=>exports=exports.child(small(
                "No prior export matches the verified current inputs and accepted scene. Older files were kept.")),
            Some(Err(why))=>exports=exports.child(small(why.clone())),
            _=>(),
        }
        body = body.child(exports);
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
