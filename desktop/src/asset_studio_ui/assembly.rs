use super::*;
use crate::asset_studio_jobs::{
    assembly::{
        SceneReviewKey,
        delivery::{Latest, desktop_export, desktop_latest, desktop_open},
        desktop_build, review_scene, validate_shown,
    },
    catalog::{Decision, placement},
};
use std::path::Path;
use uuid::Uuid;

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
        self.asset_studio_ui.assembly_placement_page = None;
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

    fn assembly_placement(&self) -> Option<&placement::Review> {
        self.asset_studio_ui.assembly.as_ref()?.as_ref().ok()?.placement_proposal.as_ref()
    }

    fn open_placement_review(&mut self, id: Uuid, page: usize, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if self.assembly_matches(&project.root, &project.info.id, draft)
            && placement::pending_id(draft) == Some(id)
            && !self.import_busy
            && !self.chat.busy()
            && self.assembly_placement().is_some_and(|p| {
                p.proposal_id == id && page < p.changes.len().div_ceil(PLACEMENTS_PER_PAGE)
            })
        {
            self.asset_studio_ui.assembly_placement_page = Some((id, page));
            cx.notify();
        }
    }

    fn decide_placement(&mut self, id: Uuid, decision: Decision, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if !self.assembly_matches(&project.root, &project.info.id, draft)
            || placement::pending_id(draft) != Some(id)
            || !self.asset_studio_ui.assembly_placement_page.is_some_and(|(p, _)| p == id)
            || self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.assembly_placement().is_some_and(|p| {
                p.proposal_id == id && (!matches!(decision, Decision::Accept) || p.inputs_verified)
            })
        {
            return;
        }
        let context = (project.root.clone(), project.info.id.clone(), draft.clone());
        let (root, pid, shown) = context.clone();
        self.import_busy = true;
        self.asset_studio_ui.clear_assembly_delivery();
        self.asset_studio_ui.module_preview = None;
        self.status = Some("Checking this placement proposal before saving…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = placement::review(&root, &pid, &shown, id, decision);
            let now = result.as_ref().unwrap_or(&shown);
            let state = validate_shown(&root, &pid, now);
            let delivery = desktop_latest(&root, &pid, now);
            (result, state, delivery)
        });
        cx.spawn(async move |entity, cx| {
            let (result, state, delivery) = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.assembly_matches(&context.0, &context.1, &context.2) {
                    s.asset_studio_ui.assembly = Some(state);
                    s.asset_studio_ui.assembly_delivery = Some(delivery);
                    match result {
                        Ok(saved) => {
                            if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id) {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.assembly_placement_page = None;
                            s.status = Some(match decision {
                                Decision::Accept => "Placements accepted. Build a new scene to use them. Earlier files were kept.",
                                Decision::Reject => "Placement proposal rejected. Accepted placements and files were kept.",
                            }.into());
                        }
                        Err(why) => s.status = Some(why),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn studio_placement_review(
        &self,
        review: &placement::Review,
        cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement {
        let id = review.proposal_id;
        let mut panel = div()
            .id("studio-assembly-placement-proposal")
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Proposed placements"))
            .child(small(format!("{} changed · Proposal {id}", review.changes.len())))
            .child(small(
                "Review these changes before building or exporting. Any existing scene still uses the accepted placements.",
            ));
        if !review.inputs_verified {
            panel = panel.child(small(
                "The accepted inputs changed or could not be verified. Refresh Assembly or reject this proposal.",
            ));
        }
        let busy = self.import_busy || self.chat.busy();
        let Some((_, index)) = self.asset_studio_ui.assembly_placement_page.filter(|(p, _)| *p == id) else {
            if !busy {
                panel = panel.child(button(
                    SharedString::from(format!("studio-review-assembly-placement-{id}")),
                    "Review proposed placements", true, cx,
                    move |s, cx| s.open_placement_review(id, 0, cx),
                ));
            }
            return panel;
        };
        let pages = review.changes.len().div_ceil(PLACEMENTS_PER_PAGE);
        for row in review.changes.iter().skip(index * PLACEMENTS_PER_PAGE).take(PLACEMENTS_PER_PAGE) {
            let mut detail = div()
                .id(SharedString::from(format!("studio-assembly-placement-{}", row.instance_id)))
                .flex()
                .flex_col()
                .gap_1()
                .child(title(row.master_name.clone()))
                .child(small(format!("Instance {}", row.instance_id)))
                .child(small(format!("Master {}", row.master_id)))
                .child(small(format!("Position XYZ: {:?} → {:?}", row.position[0], row.position[1])))
                .child(small(format!("Rotation XYZ (rad): {:?} → {:?}", row.rotation[0], row.rotation[1])))
                .child(small(format!("Scale XYZ: {:?} → {:?}", row.scale[0], row.scale[1])))
                .child(small(format!("Proposed confidence: {}", row.confidence)));
            if let Some(text) = &row.earlier_evidence {
                detail = detail.child(small(format!("Earlier evidence: {text}")));
            }
            if let Some(text) = &row.evidence {
                detail = detail.child(small(format!("Proposed evidence: {text}")));
            }
            panel = panel.child(detail);
        }
        if pages > 1 {
            let mut pager = div().flex().gap_2().child(small(format!("Page {}/{pages}", index + 1)));
            if index > 0 && !busy {
                pager = pager.child(button(
                    "studio-assembly-placement-previous", "Previous changes", false, cx,
                    move |s, cx| s.open_placement_review(id, index - 1, cx),
                ));
            }
            if index + 1 < pages && !busy {
                pager = pager.child(button(
                    "studio-assembly-placement-next", "Next changes", false, cx,
                    move |s, cx| s.open_placement_review(id, index + 1, cx),
                ));
            }
            panel = panel.child(pager);
        }
        if !busy {
            let mut actions = div().flex().flex_wrap().gap_2();
            if review.inputs_verified {
                actions = actions.child(button(
                    "studio-assembly-placement-accept", "Accept placements", true, cx,
                    move |s, cx| s.decide_placement(id, Decision::Accept, cx),
                ));
            }
            actions = actions.child(button(
                "studio-assembly-placement-reject", "Reject proposal", false, cx,
                move |s, cx| s.decide_placement(id, Decision::Reject, cx),
            )).child(button(
                "studio-assembly-placement-close", "Close placement review", false, cx, |s, cx| {
                    s.asset_studio_ui.assembly_placement_page = None;
                    cx.notify();
                },
            ));
            panel = panel.child(actions);
        }
        panel
    }

    fn studio_open_export_folder(&mut self, operation: uuid::Uuid, cx: &mut Context<Self>) {
        let (Some(project), Some(shown)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.asset_studio_ui.assembly_open.is_some()
            || self.asset_studio_ui.assembly_unique.is_some()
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
        let t = |en, ru| self.language.text(en, ru);
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(draft.name.clone()))
            .child(small(t("05  ASSEMBLY", "05  СБОРКА")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "studio-back-geometry",
                        t("Back to Geometry", "К геометрии"),
                        false,
                        cx,
                        |s, cx| s.switch_studio_stage(Stage::Geometry, cx),
                    ))
                    .child(button(
                        "studio-assembly-check",
                        t("Refresh Assembly", "Перепроверить сборку"),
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
                    t("Working on the selected Assembly…", "Проверяю сборку…")
                } else {
                    t("Check the current inputs to continue.", "Проверь текущие исходные данные, чтобы продолжить.")
                })));
            }
        };
        let mode_note = match state.mode {
            Mode::Composite => {
                t("Composite places accepted models using the accepted Composition plan.", "Составной ассет размещает принятые модели по согласованному плану.")
            }
            Mode::PropSet => {
                t("Prop Set keeps separate models. It does not need placements or a scene.", "Набор объектов хранит модели отдельно. Сцена и размещения не нужны.")
            }
        };
        let ready = state.masters.iter().filter(|m| m.ready).count();
        body = body
            .child(small(mode_note))
            .child(title(if state.ready {
                t("Inputs verified", "Данные проверены")
            } else {
                t("Inputs need attention", "Проверь исходные данные")
            }))
            .child(small(format!(
                "{ready}/{} {} · {} {}",
                state.masters.len(),
                t("accepted masters", "принятых моделей"),
                state.placement_count,
                t("saved placements", "сохранённых размещений")
            )));
        for issue in &state.issues {
            body = body.child(small(issue.clone()));
        }
        if state.mode == Mode::Composite {
            body = body.child(self.studio_unique_instances(draft, cx));
            if let Some(proposal) = &state.placement_proposal {
                body = body.child(self.studio_placement_review(proposal, cx));
            }
            if let Some(pending) = &state.pending_scene {
                let id = pending.candidate_id.to_string();
                match pending.status {
                    "pending" => {
                        body = body.child(title(format!("{} · {}", t("Pending scene", "Сцена на проверке"), &id[..8])))
                            .child(small(if state.placement_proposal.is_some() {
                                t("This scene uses the accepted placements. Finish placement review before deciding on it.", "Сцена использует принятые размещения. Перед решением по сцене заверши проверку размещений.")
                            } else {
                                t("Inspect and decide on this scene before building another.", "Проверь эту сцену и прими решение, прежде чем собирать новую.")
                            }));
                        if let Some(key) = pending.key.clone()
                            && !self.import_busy && !self.chat.busy()
                        {
                            body = body.child(button(
                                SharedString::from(format!("studio-review-scene-{id}")),
                                t("Inspect scene", "Проверить сцену"), true, cx,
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
                        body = body.child(title(format!("{} · {}", t("Accepted scene", "Принятая сцена"), &id[..8])))
                            .child(small(if state.placement_proposal.is_some() {
                                t("The accepted scene is still current. New exports wait for placement review.", "Принятая сцена актуальна. Для нового экспорта заверши проверку размещений.")
                            } else {
                                t("Export uses this accepted version until another scene is accepted.", "Экспорт использует эту версию, пока не принята другая сцена.")
                            }));
                        if let Some(key) = accepted.key.clone()
                            && !self.import_busy && !self.chat.busy()
                        {
                            body = body.child(button(
                                SharedString::from(format!("studio-view-scene-{id}")),
                                t("View accepted scene", "Открыть принятую сцену"), false, cx,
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
                    t("The previous scene was rejected. You can build a new version.", "Предыдущая сцена отклонена. Можно собрать новую версию."),
                ));
            } else if state.scene_status == "stale"
                && state.pending_scene.is_none()
                && state.accepted_scene.is_none()
            {
                body = body.child(small(t("Earlier scenes remain in history.", "Прежние сцены остались в истории.")));
            }
            if let Some(surface) = self.studio_assembly_scene_surface(cx) {
                body = body.child(surface);
            }
            if state.can_build_scene && !self.import_busy && !self.chat.busy() {
                body = body.child(button(
                    "studio-assembly-build",
                    if state.scene_status == "accepted" || state.scene_status == "rejected" {
                        t("Build another scene", "Собрать новую сцену")
                    } else {
                        t("Build scene from current placements", "Собрать сцену по текущим размещениям")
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
            .child(title(t("Export files", "Экспорт файлов")));
        if state.can_export && !self.import_busy && !self.chat.busy() {
            if state.mode == Mode::Composite
                && state
                    .pending_scene
                    .as_ref()
                    .is_some_and(|p| p.status != "stale")
            {
                exports = exports.child(small(
                    t("This exports the accepted scene, not the pending replacement.", "Будет экспортирована принятая сцена, а не версия на проверке."),
                ));
            }
            exports = exports.child(button(
                "studio-assembly-export",
                if state.mode == Mode::Composite {
                    t("Export accepted scene + models", "Экспортировать принятую сцену и модели")
                } else {
                    t("Export independent models", "Экспортировать модели отдельно")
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
                let mode= if folder.scene_candidate_id.is_some() {t("Scene + models", "Сцена и модели")} else {t("Independent models", "Отдельные модели")};
                let formats=if folder.glb {"FBX + GLB"} else {"FBX"};
                exports=exports.child(small(format!("{mode} · {formats} · {} files · export {}",
                    folder.file_count,&id.to_string()[..8])));
                if self.asset_studio_ui.assembly_open.is_some() {
                    exports=exports.child(small(t("Checking the saved export folder…", "Проверяю сохранённую папку экспорта…")));
                } else if !self.import_busy && !self.chat.busy() {
                    exports=exports.child(button("studio-assembly-open-export",t("Open export folder", "Открыть папку экспорта"),
                        false,cx,move |s,cx|s.studio_open_export_folder(id,cx)));
                }
            }
            Some(Ok(Latest::Stale))=>exports=exports.child(small(
                t("No prior export matches the verified current inputs and accepted scene. Older files were kept.", "Нет экспорта для текущих данных и принятой сцены. Прежние файлы сохранены."))),
            Some(Err(why))=>exports=exports.child(small(why.clone())),
            _=>(),
        }
        body = body.child(exports);
        for row in &state.masters {
            let route = match row.master.route.as_str() {
                "module" => t("Module", "Модуль"),
                "shared-prop" => t("Shared prop", "Общий объект"),
                _ => t("Foliage", "Растительность"),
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
                        t("Verified", "Проверено")
                    } else if row.master.issues.is_empty() {
                        t("Not checked", "Не проверено")
                    } else {
                        t("Blocked", "Недоступно")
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

const PLACEMENTS_PER_PAGE: usize = 8;
