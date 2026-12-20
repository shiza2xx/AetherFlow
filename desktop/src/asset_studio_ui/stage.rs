use super::*;
use crate::asset_studio_jobs::Stage;

fn studio_catalog_hint(language: crate::locale::Language, reason: &str) -> String {
    if language != crate::locale::Language::Ru {
        return reason.into();
    }
    match reason {
        "Review the pending proposal before continuing to Images." =>
            "Проверь предложенный каталог перед переходом к изображениям.",
        "Accept the catalog before continuing to Images." =>
            "Прими каталог перед переходом к изображениям.",
        "The accepted catalog is out of date. Review a proposal for the current inputs." =>
            "Принятый каталог устарел. Проверь предложение для текущих исходных данных.",
        "The accepted catalog has no masters." => "В принятом каталоге нет основных моделей.",
        "Accept a non-empty placement plan before continuing to Images." =>
            "Перед переходом к изображениям прими план, в котором есть размещения.",
        _ => reason,
    }
    .into()
}

impl Studio {
    pub(super) fn switch_studio_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || self.asset_studio_ui.picker.is_some()
            || self.entry.is_some()
            || self.asset_studio_ui.brief.is_some()
            || self.asset_studio_ui.reference_preview.is_some()
            || self.asset_studio_ui.composition_preview.is_some()
            || self.asset_studio_ui.image_request_preview.is_some()
            || self.asset_studio_ui.depth_request_preview.is_some()
            || self.asset_studio_ui.depth_review.is_some()
            || self.asset_studio_ui.image_candidate_card.is_some()
            || self.asset_studio_ui.image_prompt_editor.is_some()
        {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let expected = draft.clone();
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone(), draft.id.clone());
        self.asset_studio_ui.cancel_texture_actions();
        self.asset_studio_ui.archive_panel = None;
        self.asset_studio_ui.cancel_assembly_open();
        self.asset_studio_ui.assembly_unique = None;
        self.asset_studio_ui.image_review_queue = None;
        self.asset_studio_ui.image_prompt_batch = None;
        self.asset_studio_ui.crop_drag = None;
        self.asset_studio_ui.module_preview = None;
        self.asset_studio_ui.foliage_atlas = None;
        self.asset_studio_ui.error = None;
        self.import_busy = true;
        self.status = Some(self.language.text("Checking Asset Studio stage…", "Проверяю переход между этапами…").into());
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
                            s.asset_studio_ui.image_readiness = None;
                            s.asset_studio_ui.shared_sheet = None;
                            s.asset_studio_ui.photo_export = None;
                            s.asset_studio_ui.photo_restore_offer = None;
                            s.asset_studio_ui.module_rows.clear();
                            s.asset_studio_ui.shared_rows.clear();
                            s.asset_studio_ui.partition_rows.clear();
                            s.asset_studio_ui.material_rows.clear();
                            s.asset_studio_ui.foliage_rows.clear();
                            s.asset_studio_ui.clear_texture_controls();
                            s.asset_studio_ui.assembly = None;
                            s.asset_studio_ui.clear_assembly_delivery();
                            s.install_studio_source_view(prepared, cx);
                            s.reload_studio_photo_export(cx);
                            s.reload_studio_assembly(cx);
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
        let t = |en, ru| self.language.text(en, ru);
        use asset_studio_jobs::catalog::{self, Decision};
        let review = catalog::review_text(draft);
        let pending = review.as_ref().is_some_and(|r| r.pending);
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(draft.name.clone()))
            .child(small(t("02  COMPOSITION", "02  КОМПОНОВКА")))
            .child(div().child(draft.target.clone()))
            .child(small(if draft.reference_plan.enabled {
                t("Reference plan enabled. Files must be verified before use.", "План референсов включён. Перед использованием проверь файлы.")
            } else {
                t("Reference plan disabled. There is no active plan input.", "План референсов выключен.")
            }))
            .child(small(
                t("Catalog review does not generate images or advance the stage.", "Проверка каталога не создаёт изображения и не меняет этап."),
            ));
        if !pending {
            page = page.child(button(
                "studio-prepare-composition",
                t("Prepare composition request", "Подготовить запрос на компоновку"),
                true,
                cx,
                |s, cx| s.composition_request(false, cx),
            ));
        }
        page = page.child(button(
            "studio-return-source",
            t("Back to Source", "К исходнику"),
            false,
            cx,
            |s, cx| s.switch_studio_stage(Stage::Source, cx),
        ));
        match catalog::require_images_catalog(draft) {
            Ok(()) => {
                page = page.child(button(
                    "studio-continue-images",
                    t("Continue to Images", "К изображениям"),
                    true,
                    cx,
                    |s, cx| s.switch_studio_stage(Stage::Images, cx),
                ));
            }
            Err(reason) => page = page.child(small(studio_catalog_hint(self.language, &reason))),
        }
        if let Some(review) = review {
            page = page.child(title(if review.pending {
                t("Pending catalog proposal", "Каталог на проверке")
            } else {
                t("Accepted catalog", "Принятый каталог")
            }));
            if !review.current {
                page = page.child(small(
                    t("This catalog was prepared for different saved inputs.", "Этот каталог собран для другой версии исходных данных."),
                ));
            }
            if review.unplaced_composite {
                page = page.child(small(
                    t("No placements. This composite is not ready to assemble.", "Нет размещений. Составной ассет не готов к сборке."),
                ));
            }
            if review.pending {
                let shown = draft.clone();
                let mut actions = div().flex().flex_wrap().gap_2();
                if review.current {
                    actions = actions.child(button(
                        "studio-accept-catalog",
                        t("Accept composition", "Принять компоновку"),
                        true,
                        cx,
                        move |s, cx| s.review_studio_catalog(shown.clone(), Decision::Accept, cx),
                    ));
                }
                let shown = draft.clone();
                actions = actions.child(button(
                    "studio-reject-catalog",
                    t("Request changes", "Запросить правки"),
                    false,
                    cx,
                    move |s, cx| s.review_studio_catalog(shown.clone(), Decision::Reject, cx),
                ));
                page = page.child(actions);
            }
            page = page.child(div().min_w_0().child(review.details));
        }
        page
    }
}

#[derive(Clone, Copy)]
enum PhotoAction {
    Recreate(uuid::Uuid),
    Load,
    LoadLinked,
    Export,
    Open(uuid::Uuid),
}

impl Studio {
    pub(super) fn reload_studio_photo_export(&mut self, cx: &mut Context<Self>) {
        self.studio_photo_action(PhotoAction::Load, cx);
    }

    pub(super) fn reload_linked_studio_geometry(&mut self, cx: &mut Context<Self>) {
        self.studio_photo_action(PhotoAction::LoadLinked, cx);
    }

    fn studio_photo_action(&mut self, action: PhotoAction, cx: &mut Context<Self>) {
        use asset_studio_jobs::catalog::image_roles::{module_return, photo_export, shared_sheet};
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.asset_studio_ui.handoff_action.is_some()
            || self.page != Page::Assets
        {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        if draft.stage != Stage::Geometry {
            return;
        }
        if let PhotoAction::Recreate(id)=action
            && self.asset_studio_ui.photo_restore_offer!=Some(id) {
            return;
        }
        let (root, pid, shown) = (project.root.clone(), project.info.id.clone(), draft.clone());
        let target = (root.clone(), pid.clone(), shown.clone());
        self.import_busy = true;
        self.asset_studio_ui.photo_export = None;
        self.asset_studio_ui.photo_restore_offer = None;
        self.asset_studio_ui.module_rows.clear();
        self.asset_studio_ui.shared_rows.clear();
        self.asset_studio_ui.shared_mapping = None;
        self.asset_studio_ui.shared_model_intake = None;
        self.asset_studio_ui.partition_rows.clear();
        self.asset_studio_ui.material_rows.clear();
        self.asset_studio_ui.foliage_rows.clear();
        self.asset_studio_ui.module_preview = None;
        self.asset_studio_ui.foliage_atlas = None;
        self.status = Some(
            match action {
                PhotoAction::Export => "Verifying accepted references for export…",
                PhotoAction::Recreate(_) => "Restoring the exact saved photo package…",
                _ => "Checking the saved photo export…",
            }
            .into(),
        );
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let mut active = None;
            let report = match action {
                PhotoAction::Recreate(id) => photo_export::recreate_for_desktop(&root,&pid,&shown,id),
                PhotoAction::Load => photo_export::latest(&root, &pid, &shown, None),
                PhotoAction::LoadLinked => photo_export::latest_linked(&root, &pid, &shown),
                PhotoAction::Export => photo_export::export(&root, &pid, &shown).map(Some),
                PhotoAction::Open(id) => photo_export::latest(&root, &pid, &shown, Some(id))
                    .and_then(|report| {
                        active = Some(asset_studio_jobs::archive::pin_active(&root, &pid, &shown)?);
                        Ok(report)
                    }),
            };
            let restore = if matches!(action, PhotoAction::Load|PhotoAction::LoadLinked|PhotoAction::Open(_))
                && !report.as_ref().ok().and_then(|v|v.as_ref()).is_some() {
                photo_export::restore_offer(&root,&pid,&shown).ok().flatten()
            } else { None };
            let rows = if matches!(action, PhotoAction::LoadLinked) {
                module_return::linked_rows(&root, &pid, &shown)
            } else {
                module_return::rows(&root, &pid, &shown)
            }
            .unwrap_or_default();
            let shared = shared_sheet::review_rows(&root, &pid, &shown).unwrap_or_default();
            let shared_intake = shared_sheet::desktop_shared_model_intake(&root, &pid, &shown);
            let partition =
                shared_sheet::partition_review_rows(&root, &pid, &shown).unwrap_or_default();
            let material =
                shared_sheet::material_review_rows(&root, &pid, &shown).unwrap_or_default();
            let foliage =
                asset_studio_jobs::catalog::image_roles::foliage::views(&root, &pid, &shown)
                    .unwrap_or_default();
            let handoff = shared_sheet::desktop_texture_handoff_latest(&root, &pid, &shown);
            (
                report,
                rows,
                shared,
                shared_intake,
                partition,
                material,
                foliage,
                handoff,
                restore,
                active,
            )
        });
        cx.spawn(async move |entity, cx| {
            let (result, rows, shared, shared_intake, partition, material, foliage, handoff, restore, active) = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == target.0 && p.info.id == target.1)
                    && s.asset_studio_ui.selected.as_ref() == Some(&target.2)
                {
                    s.asset_studio_ui.module_rows = rows;
                    s.asset_studio_ui.shared_rows = shared;
                    s.asset_studio_ui.shared_model_intake = shared_intake;
                    s.asset_studio_ui.partition_rows = partition;
                    s.asset_studio_ui.material_rows = material;
                    s.asset_studio_ui.foliage_rows = foliage;
                    s.asset_studio_ui.texture_handoff = Some(handoff);
                    s.asset_studio_ui.photo_restore_offer=restore;
                    match result {
                        Ok(report) => {
                            if let PhotoAction::Open(_) = action {
                                if !active.as_ref().is_some_and(|pin| pin.recheck(&target.0).is_ok()) {
                                    s.status = Some("The job changed. Reopen Geometry before opening this folder.".into());
                                    cx.notify();
                                    return;
                                }
                                if let Some(dir) = report.as_ref().and_then(|r| r.directory.as_ref()) {
                                    cx.open_with_system(dir);
                                }
                            }
                            s.asset_studio_ui.photo_export = report;
                            if matches!(action,PhotoAction::Recreate(_)) {
                                s.status=Some("Restored the saved photo package. Its receipt did not change.".into());
                            }
                        }
                        Err(_) if restore.is_some()=>(),
                        Err(error) => {
                            s.status = Some(match action {
                                PhotoAction::Export => error,
                                _ => format!("Saved photo export unavailable: {error}"),
                            });
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_geometry(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(draft.name.clone()))
            .child(small(t("04  GEOMETRY", "04  ГЕОМЕТРИЯ")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "studio-back-images",
                        t("Back to Images", "К изображениям"),
                        false,
                        cx,
                        |s, cx| s.switch_studio_stage(Stage::Images, cx),
                    ))
                    .child(button(
                        "studio-export-photos",
                        t("Export all photos", "Экспортировать все фото"),
                        true,
                        cx,
                        |s, cx| s.studio_photo_action(PhotoAction::Export, cx),
                    ))
                    .child(button(
                        "studio-continue-assembly",
                        t("Continue to Assembly", "К сборке"),
                        false,
                        cx,
                        |s, cx| s.switch_studio_stage(Stage::Assembly, cx),
                    )),
            )
            .child(small(
                t("Photo handoff: export current accepted photos for geometry and texturing.", "Экспортируй принятые изображения для работы с геометрией и текстурами."),
            ));
        if self.asset_studio_ui.photo_export.is_none() && !self.import_busy {
            page = page.child(button(
                "studio-load-saved-photo-export",
                t("Load saved photo export", "Загрузить сохранённый экспорт фото"),
                false, cx, |s, cx| s.reload_studio_photo_export(cx),
            ));
        }
        if let Some(id)=self.asset_studio_ui.photo_restore_offer.filter(|_|!self.import_busy) {
            page=page.child(div().flex().flex_col().gap_1()
                .child(small(t("The saved photo folder is missing. Its exact original inputs are still available.", "Папка экспорта недоступна, но исходные изображения сохранились.")))
                .child(button("studio-restore-photos",t("Restore saved photo export", "Восстановить экспорт фото"),false,cx,move |s,cx|
                    s.studio_photo_action(PhotoAction::Recreate(id),cx))));
        }
        if let Some(report) = &self.asset_studio_ui.photo_export {
            page = page.child(title(
                match (&report.directory, report.current, report.waiting.is_empty()) {
                    (Some(_), false, _) => t("Saved photo export is outdated", "Экспорт фото устарел"),
                    (Some(_), true, true) => t("Photo export ready", "Экспорт фото готов"),
                    (Some(_), true, false) => t("Partial photo export", "Часть фото экспортирована"),
                    (None, _, _) => t("No current photos to export", "Нет актуальных фото для экспорта"),
                },
            ));
            if let Some(dir) = &report.directory {
                page = page
                    .child(small(format!(
                        "{} reference files · photos.json",
                        report.files
                    )))
                    .child(small(dir.display().to_string()));
            }
            if let Some(id) = report.id {
                page = page.child(div().flex().child(button(
                    "studio-open-photo-export",
                    t("Open folder", "Открыть папку"),
                    false,
                    cx,
                    move |s, cx| s.studio_photo_action(PhotoAction::Open(id), cx),
                )));
            }
            if !report.waiting.is_empty() {
                page = page.child(small(format!("{} waiting", report.waiting.len())));
                for row in &report.waiting {
                    page = page.child(small(format!(
                        "{} / {}: {}",
                        row.item_name, row.role, row.reason
                    )));
                }
            }
        }
        page = page.child(self.studio_guide_review(draft, cx));
        page = page.child(self.studio_module_returns(cx));
        if self.asset_studio_ui.shared_model_intake.is_some()
            || !self.asset_studio_ui.shared_rows.is_empty()
        {
            page = page.child(self.studio_shared_returns(cx));
        }
        if !self.asset_studio_ui.partition_rows.is_empty() {
            page = page.child(self.studio_partition_returns(cx));
        }
        if !self.asset_studio_ui.material_rows.is_empty() {
            page = page.child(self.studio_texture_handoff(cx));
            page = page.child(self.studio_material_returns(cx));
        }
        if !self.asset_studio_ui.foliage_rows.is_empty() {
            page = page.child(self.studio_foliage(cx));
        }
        page
    }

    pub(super) fn studio_images(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        use asset_studio_jobs::catalog::{
            self,
            image_roles::{self, DepthSetting},
        };
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(draft.name.clone()))
            .child(small(t("03  IMAGES", "03  ИЗОБРАЖЕНИЯ")))
            .child(button(
                "studio-back-composition",
                t("Back to Composition", "К компоновке"),
                false,
                cx,
                |s, cx| s.switch_studio_stage(Stage::Composition, cx),
            ))
            .child(button(
                "studio-continue-geometry",
                t("Continue to Geometry", "К геометрии"),
                true,
                cx,
                |s, cx| s.switch_studio_stage(Stage::Geometry, cx),
            ))
            .child(small(if draft.image_generation_mode == ImageMode::Manual {
                t("Open a color view to prepare or import it. Depth requests need the accepted matching color.", "Открой цветной ракурс для подготовки или импорта. Для запроса глубины нужен принятый цветной ракурс.")
            } else {
                t("Required views only. Image generation is not available here yet.", "Здесь показаны нужные ракурсы. Генерация пока недоступна.")
            }));
        if let Err(reason) = catalog::require_images_catalog(draft) {
            return page.child(small(studio_catalog_hint(self.language, &reason)));
        }
        if draft.image_generation_mode == ImageMode::Manual {
            page = page
                .child(self.studio_image_prompt_batch_button(draft, cx))
                .child(self.studio_image_queue_buttons(draft, cx));
        }
        let status = image_roles::depth_setting(draft);
        if let Some(setting) = status {
            let enabled = setting == DepthSetting::On;
            let shown = draft.clone();
            page = page.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button(
                        "studio-images-depth",
                        if enabled {
                            t("Disable depth maps", "Выключить карты глубины")
                        } else {
                            t("Enable depth maps", "Включить карты глубины")
                        },
                        enabled,
                        cx,
                        move |s, cx| s.set_studio_images_depth(shown.clone(), !enabled, cx),
                    ))
                    .child(small(match setting {
                        DepthSetting::On => t("Depth on for all solid masters", "Глубина включена для всех объёмных моделей"),
                        DepthSetting::Off => t("Depth off", "Глубина выключена"),
                        DepthSetting::Mixed => t("Mixed depth settings", "Настройки глубины различаются"),
                    })),
            );
        } else {
            page = page.child(small(t("Foliage uses color views only.", "Для растительности нужны только цветные ракурсы.")));
        }
        page = page
            .child(title(t("Required views", "Нужные ракурсы")))
            .child(self.studio_image_readiness(draft, cx));
        page = page.child(self.studio_shared_sheet(draft, cx));
        let shown = Arc::new(draft.clone());
        for row in image_roles::requirements(draft) {
            if draft.image_generation_mode != ImageMode::Manual {
                page = page.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(small(row.name))
                        .child(small(format!("Color: {}", row.color_roles.join(", "))))
                        .when(!row.required_depth_roles.is_empty(), |line| {
                            line.child(small(format!(
                                "Depth: {}",
                                row.required_depth_roles.join(", ")
                            )))
                        }),
                );
                continue;
            }
            let mut tools = div().flex().flex_wrap().gap_2();
            for role in row.color_roles {
                let key = SharedString::from(format!("studio-request-{}-{role}", row.item_id));
                let label = match role.split_once(':').map(|(_, view)| view) {
                    Some("front") => t("Front request", "Запрос: спереди"),
                    Some("side") => t("Side request", "Запрос: сбоку"),
                    Some("back") => t("Back request", "Запрос: сзади"),
                    Some("top") => t("Top request", "Запрос: сверху"),
                    _ => continue,
                };
                let target = image_request::Target {
                    item_id: row.item_id,
                    role,
                };
                let shown = shown.clone();
                tools = tools.child(button(key, label, false, cx, move |s, cx| {
                    s.studio_image_request((*shown).clone(), target.clone(), false, cx);
                }));
            }
            let mut depth = div().flex().flex_wrap().gap_2();
            for role in row.required_depth_roles {
                let key = SharedString::from(format!("studio-request-{}-{role}", row.item_id));
                let label = match role.as_str() {
                    "depth:front" => t("Depth front request", "Глубина: спереди"),
                    "depth:side" => t("Depth side request", "Глубина: сбоку"),
                    _ => continue,
                };
                let target = depth_request::Target {
                    item_id: row.item_id,
                    role,
                };
                let shown = shown.clone();
                depth = depth.child(button(key, label, false, cx, move |s, cx| {
                    s.studio_depth_request((*shown).clone(), target.clone(), false, cx);
                }));
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(row.name))
                    .child(tools)
                    .child(depth),
            );
        }
        page
    }

    fn set_studio_images_depth(&mut self, shown: Draft, enabled: bool, cx: &mut Context<Self>) {
        use asset_studio_jobs::catalog::image_roles;
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || !self.asset_studio_ui.open
            || self.asset_studio_ui.selected.as_ref() != Some(&shown)
        {
            return;
        }
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone(), shown.id.clone());
        self.import_busy = true;
        self.status = Some("Checking the saved Images job…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { image_roles::set_depth(&root, &pid, &shown, enabled) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets
                    && s.asset_studio_ui.open
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui
                        .selected
                        .as_ref()
                        .is_some_and(|d| d.id == scope.2)
                {
                    match result {
                        Ok(saved) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn review_studio_catalog(
        &mut self,
        shown: Draft,
        decision: asset_studio_jobs::catalog::Decision,
        cx: &mut Context<Self>,
    ) {
        use asset_studio_jobs::catalog::{self, Decision};
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || !self.asset_studio_ui.open
            || self.asset_studio_ui.selected.as_ref() != Some(&shown)
        {
            return;
        }
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone(), shown.id.clone());
        self.import_busy = true;
        self.status = Some(self.language.text("Checking the displayed composition…", "Проверяю компоновку…").into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { catalog::review(&root, &pid, &shown, decision) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets
                    && s.asset_studio_ui.open
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui
                        .selected
                        .as_ref()
                        .is_some_and(|d| d.id == scope.2)
                {
                    match result {
                        Ok(saved) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.status = Some(
                                match decision {
                                    Decision::Accept => {
                                        "Composition accepted. Still on Composition."
                                    }
                                    Decision::Reject => {
                                        "Changes requested. The accepted catalog was not changed."
                                    }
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

    fn composition_request(&mut self, copy: bool, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Assets
            || !self.asset_studio_ui.open
        {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let shown = self.asset_studio_ui.composition_preview.clone();
        if draft.stage != Stage::Composition || copy != shown.is_some() {
            return;
        }
        let expected = draft.clone();
        let same_draft = expected.clone();
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone());
        self.status = Some(self.language.text("Checking saved composition inputs…", "Проверяю исходные данные для компоновки…").into());
        self.import_busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { asset_studio_jobs::composition::prepare(&root, &pid, &expected) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.page == Page::Assets && s.asset_studio_ui.open
                    && s.project.as_ref().is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui.selected.as_ref() == Some(&same_draft)
                    && s.asset_studio_ui.composition_preview == shown
                {
                    match (result, shown) {
                        (Ok(text), None) => s.asset_studio_ui.composition_preview = Some(text),
                        (Ok(text), Some(shown)) if text == shown => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            s.status = Some(
                                s.language
                                    .text("Composition request copied. Nothing sent.", "Запрос скопирован. Ничего не отправлено.")
                                    .into(),
                            );
                        }
                        (Ok(_), Some(_)) => {
                            s.status = Some("Composition inputs changed. Nothing copied; prepare the request again.".into());
                        }
                        (Err(error), _) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_composition_preview(&self, text: &str, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .child(title(t("Composition request", "Запрос на компоновку")))
                    .child(button(
                        "studio-copy-composition",
                        t("Copy request", "Скопировать запрос"),
                        true,
                        cx,
                        |s, cx| {
                            s.composition_request(true, cx);
                        },
                    ))
                    .child(button(
                        "studio-close-composition",
                        t("Back to Composition", "К компоновке"),
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.asset_studio_ui.composition_preview = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    )),
            )
            .child(small(
                t("Local preview only. Nothing has been submitted or generated.", "Это локальный предпросмотр. Ничего не отправлено и не сгенерировано."),
            ))
            .child(div().min_w_0().child(text.to_owned()))
    }
}
