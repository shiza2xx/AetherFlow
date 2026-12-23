use super::*;
use crate::{model_surface::ModelSurface, raster};
use asset_studio_jobs::{
    Stage,
    assembly::{SceneReviewKey, preview_scene},
    catalog::{
        Decision,
        image_roles::{
            foliage,
            module_return::{self, Binding, ReviewKey as ModuleReviewKey},
            shared_sheet::{
                self, MaterialReviewKey, PartitionReviewKey, ReturnStatus,
                ReviewKey as SharedReviewKey,
            },
        },
    },
};
use gpui::{
    Entity, ExternalPaths, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollDelta,
    ScrollWheelEvent, Subscription, rgb,
};
use std::path::Path;

pub(super) struct ModulePreviewUi {
    name: String,
    model_name: String,
    surface: Entity<ModelSurface>,
    key: ReviewTarget,
    _frame_observer: Subscription,
    view: raster::View,
    drag: Option<Point<Pixels>>,
    material: Option<MaterialPreviewInfo>,
}

struct MaterialPreviewInfo {
    front_id: String,
    front_sha256: String,
    warnings: Vec<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReviewTarget {
    Module(ModuleReviewKey),
    Shared(SharedReviewKey),
    PartitionProp(PartitionReviewKey),
    PartitionMaterial(MaterialReviewKey),
    Scene(SceneReviewKey),
    Foliage(foliage::Key),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReviewKind {
    Module,
    Shared,
    PartitionProp,
    PartitionMaterial,
    Scene,
    Foliage,
}

impl ReviewTarget {
    fn kind(&self) -> ReviewKind {
        match self {
            Self::Module(_) => ReviewKind::Module,
            Self::Shared(_) => ReviewKind::Shared,
            Self::PartitionProp(_) => ReviewKind::PartitionProp,
            Self::PartitionMaterial(_) => ReviewKind::PartitionMaterial,
            Self::Scene(_) => ReviewKind::Scene,
            Self::Foliage(_) => ReviewKind::Foliage,
        }
    }

    fn can_decide(&self) -> bool {
        match self {
            Self::Module(_) => true,
            Self::Shared(key) => key.status == ReturnStatus::Pending,
            Self::PartitionProp(key) => key.status == ReturnStatus::Pending,
            Self::PartitionMaterial(key) => key.status == ReturnStatus::Pending,
            Self::Scene(key) => key.can_decide(),
            Self::Foliage(key) => key.can_decide(foliage::ReviewRole::Cards),
        }
    }

    fn is_module_correction(&self) -> bool {
        matches!(self, Self::Module(key) if key.is_correction())
    }
}

impl Studio {
    pub(super) fn scope_matches(&self, root: &Path, pid: &str, draft: &Draft) -> bool {
        self.page == Page::Assets
            && draft.stage == Stage::Geometry
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == root && p.info.id == pid)
            && self.asset_studio_ui.selected.as_ref() == Some(draft)
    }

    fn review_surface_matches(
        &self,
        root: &Path,
        pid: &str,
        draft: &Draft,
        kind: ReviewKind,
    ) -> bool {
        if kind == ReviewKind::Scene {
            self.assembly_matches(root, pid, draft)
        } else if kind == ReviewKind::Foliage {
            self.asset_studio_ui.new_job.is_none() && self.scope_matches(root, pid, draft)
        } else {
            self.scope_matches(root, pid, draft)
        }
    }

    pub(super) fn open_assembly_scene_preview(
        &mut self,
        key: SceneReviewKey,
        cx: &mut Context<Self>,
    ) {
        self.asset_studio_ui.cancel_assembly_open();
        self.asset_studio_ui.assembly_unique = None;
        self.open_geometry_preview(ReviewTarget::Scene(key), cx);
    }

    pub(super) fn studio_assembly_scene_surface(&self, cx: &mut Context<Self>) -> Option<Div> {
        let preview = self.asset_studio_ui.module_preview.as_ref()?;
        (preview.key.kind() == ReviewKind::Scene).then(|| self.studio_geometry_preview(preview, cx))
    }

    pub(super) fn open_foliage_card_preview(&mut self, key: foliage::Key, cx: &mut Context<Self>) {
        self.open_geometry_preview(ReviewTarget::Foliage(key), cx);
    }

    pub(super) fn studio_foliage_card_surface(&self, cx: &mut Context<Self>) -> Option<Div> {
        let preview = self.asset_studio_ui.module_preview.as_ref()?;
        (preview.key.kind() == ReviewKind::Foliage)
            .then(|| self.studio_geometry_preview(preview, cx))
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
            prompt: Some("Choose one module model (GLB, FBX, OBJ or ZIP)".into()),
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
                    Ok(Ok(Some(_))) => s.status = Some("Choose exactly one module model (GLB, FBX, OBJ or ZIP).".into()),
                    _ => s.status = Some("Cannot open the local module model chooser.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_module_glb(
        &mut self,
        root: &Path,
        pid: &str,
        draft: &Draft,
        shown: &Binding,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.asset_studio_ui.open
            || !self.scope_matches(root, pid, draft)
            || !self
                .asset_studio_ui
                .module_rows
                .iter()
                .any(|r| r.binding.as_ref() == Some(shown))
        {
            return;
        }
        let [path] = paths.paths() else {
            self.status = Some("Drop exactly one GLB, FBX, OBJ or ZIP into this module.".into());
            cx.notify();
            return;
        };
        self.import_module_glb(
            root.to_path_buf(),
            pid.into(),
            draft.clone(),
            shown.clone(),
            path.clone(),
            cx,
        );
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
            let shared = shared_sheet::review_rows(&root, &pid, &saved).unwrap_or_default();
            let partition =
                shared_sheet::partition_review_rows(&root, &pid, &saved).unwrap_or_default();
            let material =
                shared_sheet::material_review_rows(&root, &pid, &saved).unwrap_or_default();
            Ok::<_, String>((saved, added, rows, shared, partition, material))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.scope_matches(&target.0, &target.1, &target.2) {
                    match result {
                        Ok((saved, added, rows, shared, partition, material)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.module_rows = rows;
                            s.asset_studio_ui.shared_rows = shared;
                            s.asset_studio_ui.partition_rows = partition;
                            s.asset_studio_ui.material_rows = material;
                            if s.asset_studio_ui.module_preview.as_ref().is_some_and(|p| p.key.kind() != ReviewKind::Module) {
                                s.asset_studio_ui.module_preview = None;
                            }
                            s.status = Some(
                                if added {
                                    "Module model saved as pending. Nothing approved."
                                } else {
                                    "This exact module model is already registered for these references."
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

    fn open_geometry_preview(&mut self, shown: ReviewTarget, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || self.asset_studio_ui.module_workbench.is_some()
            || !self.review_surface_matches(&root, &pid, &expected, shown.kind())
        {
            return;
        }
        self.asset_studio_ui.shared_mapping = None;
        self.asset_studio_ui.module_preview = None;
        self.import_busy = true;
        self.status = Some(
            match shown.kind() {
                ReviewKind::Module => "Verifying the pending module for 3D review…",
                ReviewKind::Shared => "Verifying the shared model for 3D review…",
                ReviewKind::PartitionProp => "Verifying this separated prop for 3D review…",
                ReviewKind::PartitionMaterial => "Verifying this textured return for 3D review…",
                ReviewKind::Scene => "Verifying this exact assembled scene…",
                ReviewKind::Foliage => "Verifying the exact pending foliage cards…",
            }
            .into(),
        );
        self.asset_studio_ui.foliage_atlas = None;
        cx.notify();
        let target = (root.clone(), pid.clone(), expected.clone());
        let key = shown.clone();
        let task = cx.background_executor().spawn(async move {
            match shown {
                ReviewTarget::Module(key) => module_return::preview(&root, &pid, &expected, &key)
                    .map(|loaded| (loaded.name, loaded.model, None)),
                ReviewTarget::Shared(key) => {
                    shared_sheet::preview_source(&root, &pid, &expected, &key)
                        .map(|(name, scene)| (name, scene, None))
                }
                ReviewTarget::PartitionProp(key) => {
                    shared_sheet::preview_partition_prop(&root, &pid, &expected, &key)
                        .map(|(name, scene)| (name, scene, None))
                }
                ReviewTarget::PartitionMaterial(key) => shared_sheet::preview_prop_material(
                    &root, &pid, &expected, &key,
                )
                .map(|loaded| {
                    let info = MaterialPreviewInfo {
                        front_id: loaded.front_id.to_string(),
                        front_sha256: loaded.front_sha256,
                        warnings: loaded.warnings,
                    };
                    (loaded.name, loaded.scene, Some(info))
                }),
                ReviewTarget::Scene(key) => preview_scene(&root, &pid, &expected, &key)
                    .map(|(name, scene)| (name, scene, None)),
                ReviewTarget::Foliage(key) => foliage::preview_cards(&root, &pid, &expected, &key)
                    .map(|(name, scene)| (name, scene, None)),
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.asset_studio_ui.open
                    && s.review_surface_matches(&target.0, &target.1, &target.2, key.kind())
                {
                    match result {
                        Ok((name, loaded, material)) => {
                            let model_name = match &key {
                                ReviewTarget::PartitionProp(prop) => format!(
                                    "Version {} · {} faces",
                                    &prop.id.to_string()[..8],
                                    prop.faces
                                ),
                                ReviewTarget::PartitionMaterial(prop) => format!(
                                    "Version {} · {} audited faces",
                                    &prop.id.to_string()[..8],
                                    prop.faces
                                ),
                                ReviewTarget::Scene(scene) => format!(
                                    "Scene {} · {} placements · {} triangles",
                                    &scene.id.to_string()[..8],
                                    scene.instance_count,
                                    scene.triangle_count
                                ),
                                ReviewTarget::Foliage(k) => format!(
                                    "Package {} · 12 triangles",
                                    &k.operation_id.to_string()[..8]
                                ),
                                _ => loaded.name.clone(),
                            };
                            let surface_model = Arc::new(loaded);
                            let view = module_view(0., 0.);
                            let surface = cx.new(|_| {
                                if key.kind() == ReviewKind::Foliage {
                                    ModelSurface::new_foliage_review(surface_model, view)
                                } else {
                                    ModelSurface::new_review(surface_model, view)
                                }
                            });
                            let observed_key = key.clone();
                            let mut reported = false;
                            let mut foliage_generation = None;
                            let frame_observer = cx.observe(&surface, move |s, rendered, cx| {
                                if !s.asset_studio_ui.module_preview.as_ref().is_some_and(|p| {
                                    p.key == observed_key
                                        && p.surface.entity_id() == rendered.entity_id()
                                }) {
                                    return;
                                }
                                if observed_key.kind() == ReviewKind::Foliage {
                                    let next = rendered.read(cx).foliage_review_generation();
                                    if next != foliage_generation {
                                        foliage_generation = next;
                                        cx.notify();
                                    }
                                } else if !reported && rendered.read(cx).review_frame_ready() {
                                    reported = true;
                                    cx.notify();
                                }
                            });
                            s.asset_studio_ui.module_preview = Some(ModulePreviewUi {
                                name,
                                model_name,
                                surface,
                                key,
                                _frame_observer: frame_observer,
                                view,
                                drag: None,
                                material,
                            });
                        }
                        Err(why) => {
                            s.status = Some(format!(
                                "{} preview unavailable: {why}",
                                match key.kind() {
                                    ReviewKind::Shared => "Shared model",
                                    ReviewKind::Module => "Pending module",
                                    ReviewKind::PartitionProp => "Separated prop",
                                    ReviewKind::PartitionMaterial => "Textured return",
                                    ReviewKind::Scene => "Assembly scene",
                                    ReviewKind::Foliage => "Foliage cards",
                                }
                            ))
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn decide_geometry_model(
        &mut self,
        key: ReviewTarget,
        surface: gpui::EntityId,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(draft), Some(preview)) = (
            &self.project,
            &self.asset_studio_ui.selected,
            &self.asset_studio_ui.module_preview,
        ) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.asset_studio_ui.open
            || !self.review_surface_matches(&root, &pid, &expected, key.kind())
            || preview.key != key
            || !key.can_decide()
            || preview.surface.entity_id() != surface
            || (matches!(decision, Decision::Accept)
                && (!preview.surface.read(cx).review_frame_ready()
                    || (key.is_module_correction() && preview.view.look != raster::Look::Material)))
        {
            return;
        }
        if let ReviewTarget::Scene(shown) = key {
            self.apply_assembly_scene_decision(root, pid, expected, shown, decision, cx);
            return;
        }
        if let ReviewTarget::Foliage(shown) = key {
            self.apply_foliage_decision(
                root,
                pid,
                expected,
                shown,
                foliage::ReviewRole::Cards,
                decision,
                cx,
            );
            return;
        }
        let kind = key.kind();
        let saving = match kind {
            ReviewKind::Shared => "Verifying this shared model before saving the decision…",
            ReviewKind::Module => "Verifying this module before saving the decision…",
            ReviewKind::PartitionProp => {
                "Verifying this separated prop before saving the decision…"
            }
            ReviewKind::PartitionMaterial => "Verifying this material before saving the decision…",
            ReviewKind::Scene | ReviewKind::Foliage => return,
        };
        self.import_busy = true;
        self.status = Some(saving.into());
        cx.notify();
        let target = (root.clone(), pid.clone(), expected.clone());
        let task = cx.background_executor().spawn(async move {
            let saved = match key {
                ReviewTarget::Module(key) => {
                    module_return::review_pending(&root, &pid, &expected, &key, decision)?
                }
                ReviewTarget::Shared(key) => {
                    shared_sheet::review_source(&root, &pid, &expected, &key, decision)?
                }
                ReviewTarget::PartitionProp(key) => {
                    shared_sheet::review_partition_prop(&root, &pid, &expected, &key, decision)?
                }
                ReviewTarget::PartitionMaterial(key) => {
                    shared_sheet::review_prop_material(&root, &pid, &expected, &key, decision)?
                }
                ReviewTarget::Scene(_) => return Err("Use the exact Assembly scene review.".into()),
                ReviewTarget::Foliage(_) => return Err("Foliage previews are view only.".into()),
            };
            let rows = module_return::rows(&root, &pid, &saved).unwrap_or_default();
            let shared = shared_sheet::review_rows(&root, &pid, &saved).unwrap_or_default();
            let partition =
                shared_sheet::partition_review_rows(&root, &pid, &saved).unwrap_or_default();
            let material =
                shared_sheet::material_review_rows(&root, &pid, &saved).unwrap_or_default();
            Ok::<_, String>((saved, rows, shared, partition, material))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.asset_studio_ui.open && s.scope_matches(&target.0, &target.1, &target.2) {
                    s.asset_studio_ui.module_preview = None;
                    match result {
                        Ok((saved, rows, shared, partition, material)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.module_rows = rows;
                            s.asset_studio_ui.shared_rows = shared;
                            s.asset_studio_ui.partition_rows = partition;
                            s.asset_studio_ui.material_rows = material;
                            s.status = Some(match (kind, decision) {
                                (ReviewKind::Module, Decision::Accept) => "Module candidate accepted.",
                                (ReviewKind::Module, Decision::Reject) => "Module candidate rejected. Existing accepted models were not changed.",
                                (ReviewKind::Shared, Decision::Accept) => "Shared model accepted for later separation. No items were changed.",
                                (ReviewKind::Shared, Decision::Reject) => "Shared model rejected. Other versions were not changed.",
                                (ReviewKind::PartitionProp, Decision::Accept) => "Separated prop accepted. Other props were not changed.",
                                (ReviewKind::PartitionProp, Decision::Reject) => "Separated prop rejected. Its previously accepted version was not changed.",
                                (ReviewKind::PartitionMaterial, Decision::Accept) => "Material accepted. The separated model was not changed.",
                                (ReviewKind::PartitionMaterial, Decision::Reject) => "Material rejected. Its previously accepted version was not changed.",
                                (ReviewKind::Scene, _) => "Use the exact Assembly scene review.",
                                (ReviewKind::Foliage, _) => "Foliage previews are view only.",
                            }.into());
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn set_module_view(
        &mut self,
        change: impl FnOnce(&mut ModulePreviewUi),
        cx: &mut Context<Self>,
    ) {
        if let Some(preview) = &mut self.asset_studio_ui.module_preview {
            change(preview);
            preview.surface.update(cx, |s, cx| {
                s.set_view(preview.view, preview.drag.is_some(), cx)
            });
            cx.notify();
        }
    }

    fn studio_geometry_preview(&self, preview: &ModulePreviewUi, cx: &mut Context<Self>) -> Div {

        let t = |en, ru| self.language.text(en, ru);        use std::f32::consts::{FRAC_PI_2, PI};
        let (view_id, close_id, accept_id, reject_id, surface_id_label, accept_label) =
            match preview.key.kind() {
                ReviewKind::Shared => (
                    "shared-view",
                    "shared-preview-close",
                    "shared-review-accept",
                    "shared-review-reject",
                    "shared-review-surface",
                    t("Accept shared model", "Одобрить общую модель"),
                ),
                ReviewKind::Module => (
                    "module-view",
                    "module-preview-close",
                    "module-review-accept",
                    "module-review-reject",
                    "module-review-surface",
                    t("Accept candidate", "Одобрить версию"),
                ),
                ReviewKind::PartitionProp => (
                    "partition-view",
                    "partition-preview-close",
                    "partition-review-accept",
                    "partition-review-reject",
                    "partition-review-surface",
                    t("Accept candidate", "Одобрить версию"),
                ),
                ReviewKind::PartitionMaterial => (
                    "material-view",
                    "material-preview-close",
                    "material-review-accept",
                    "material-review-reject",
                    "material-review-surface",
                    t("Accept material", "Одобрить материал"),
                ),
                ReviewKind::Scene => (
                    "scene-view",
                    "scene-preview-close",
                    "scene-review-accept",
                    "scene-review-reject",
                    "scene-review-surface",
                    t("Accept scene", "Одобрить сцену"),
                ),
                ReviewKind::Foliage => (
                    "foliage-view",
                    "foliage-preview-close",
                    "foliage-cards-accept",
                    "foliage-cards-reject",
                    "foliage-review-surface",
                    t("Accept cards", "Одобрить карточки листвы"),
                ),
            };
        let mut controls = div().flex().flex_wrap().gap_1();
        for (i, (label, yaw)) in [("Front", 0.), ("Side", FRAC_PI_2), ("Back", PI)]
            .into_iter()
            .enumerate()
        {
            controls = controls.child(button(
                (view_id, i),
                label,
                preview.view.yaw == yaw && preview.view.pitch == 0.,
                cx,
                move |s, cx| {
                    s.set_module_view(
                        |p| {
                            p.drag = None;
                            let look = p.view.look;
                            p.view = module_view(yaw, 0.);
                            if p.key.kind() == ReviewKind::Foliage {
                                p.view.look = look;
                            }
                        },
                        cx,
                    )
                },
            ));
        }
        controls = controls.child(button(close_id, t("Close preview", "Закрыть просмотр"), false, cx, |s, cx| {
            s.asset_studio_ui.module_preview = None;
            cx.notify();
        }));
        if preview.key.kind() == ReviewKind::Foliage {
            for (id, label, look) in [
                ("foliage-look-material", "Material", raster::Look::Material),
                ("foliage-look-clay", "Clay", raster::Look::Clay),
                ("foliage-look-wire", "Wire", raster::Look::Wire),
            ] {
                controls = controls.child(button(
                    id,
                    label,
                    preview.view.look == look,
                    cx,
                    move |s, cx| {
                        s.set_module_view(
                            |p| {
                                p.drag = None;
                                p.view.look = look;
                            },
                            cx,
                        );
                    },
                ));
            }
        }
        let surface_id = preview.surface.entity_id();
        let seen = preview.surface.read(cx).review_frame_ready()
            && (!preview.key.is_module_correction() || preview.view.look == raster::Look::Material);
        let reviewing = preview.key.can_decide();
        let mut decisions = div().flex().flex_wrap().gap_1();
        if !reviewing {
            // Reopening an accepted model is read-only, not a review.
        } else if self.import_busy || self.chat.busy() {
            decisions = decisions.child(small(t("Saving decision…", "Сохраняю решение…")));
        } else {
            if seen {
                let key = preview.key.clone();
                decisions =
                    decisions.child(button(accept_id, accept_label, true, cx, move |s, cx| {
                        s.decide_geometry_model(key.clone(), surface_id, Decision::Accept, cx)
                    }));
            } else {
                decisions = decisions.child(
                    div()
                        .px_2()
                        .py_1()
                        .border_1()
                        .border_color(rgb(0x3c3c3c))
                        .text_size(px(12.))
                        .text_color(rgb(0x818181))
                        .child(accept_label),
                );
            }
            let key = preview.key.clone();
            let reject_label = match preview.key.kind() {
                ReviewKind::Scene => t("Reject scene", "Отклонить сцену"),
                ReviewKind::Foliage => t("Reject cards", "Отклонить карточки листвы"),
                _ => t("Reject", "Отклонить"),
            };
            decisions =
                decisions.child(button(reject_id, reject_label, false, cx, move |s, cx| {
                    s.decide_geometry_model(key.clone(), surface_id, Decision::Reject, cx)
                }));
        }
        let is_material = preview.key.kind() == ReviewKind::PartitionMaterial;
        let is_scene = preview.key.kind() == ReviewKind::Scene;
        let is_foliage = preview.key.kind() == ReviewKind::Foliage;
        let viewport = if is_foliage {
            // Anchor the nested canvas to the clipped viewport. The scrolling
            // Geometry flex tree can otherwise resolve its percentage width
            // to zero even when the surrounding review box has a real size.
            div()
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .left_0()
                .flex()
                .child(preview.surface.clone())
                .into_any_element()
        } else {
            preview.surface.clone().into_any_element()
        };
        let foliage_label = if let ReviewTarget::Foliage(key) = &preview.key {
            Some(format!(
                "Cards: {}{}",
                super::foliage::visible_status(key, foliage::ReviewRole::Cards),
                if reviewing {
                    " · Awaiting review"
                } else {
                    " · View only"
                }
            ))
        } else {
            None
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(format!(
                "{} · {}",
                if is_scene {
                    t("Scene review", "Проверка сцены")
                } else if is_material {
                    t("Material review", "Проверка материала")
                } else if is_foliage {
                    t("Foliage card preview", "Просмотр карточек листвы")
                } else {
                    t("Model review", "Проверка модели")
                },
                preview.name
            )))
            .child(small(format!(
                "{} · {}{}",
                preview.model_name,
                if let Some(label) = foliage_label.as_deref() {
                    label
                } else if reviewing {
                    t("Pending review", "Ожидает проверки")
                } else if matches!(&preview.key, ReviewTarget::Scene(key) if key.pending()) {
                    t("Pending scene · Placement review first · View only", "Сцена на проверке · Сначала проверьте расстановку · Только просмотр")
                } else if is_scene {
                    t("Accepted scene · View only", "Сцена одобрена · Только просмотр")
                } else if is_material {
                    t("Accepted material · View only", "Материал одобрен · Только просмотр")
                } else if preview.key.kind() == ReviewKind::PartitionProp {
                    t("Accepted prop model", "Модель предмета одобрена")
                } else {
                    t("Accepted shared model", "Общая модель одобрена")
                },
                if seen || !reviewing {
                    ""
                } else if is_scene {
                    " · Bring the scene into view to accept"
                } else if is_foliage {
                    " · Bring the cards into view in Material mode to accept"
                } else {
                    " · Bring the model into view to accept"
                }
            )));
        if reviewing && is_foliage {
            body=body.child(small("Inspect the cutout, reverse faces and crown. Rejecting these cards closes this pair."));
        }
        if let Some(info) = &preview.material {
            body = body
                .child(small(format!(
                    "Original color Front · Reference {} · SHA {}",
                    &info.front_id[..8],
                    &info.front_sha256[..8]
                )))
                .child(small(
                    t("Derived preview. Large textures may be reduced; the original is unchanged.", "В предпросмотре крупные текстуры могут быть уменьшены. Исходник не меняется."),
                ));
            if !info.warnings.is_empty() {
                let mut list = div()
                    .id("material-review-warnings")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(t("Compatibility warnings · Review before accepting", "Предупреждения о совместимости · Проверьте перед одобрением")));
                for warning in &info.warnings {
                    list = list.child(small(*warning));
                }
                body = body.child(list);
            }
        }
        body.child(controls)
            .child(decisions)
            .child(
                div()
                    .id(surface_id_label)
                    .h(px(396.))
                    .w_full()
                    .when(is_foliage, |frame| frame.relative())
                    .overflow_hidden()
                    .bg(rgb(0x171717))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, event: &MouseDownEvent, _, cx| {
                            s.set_module_view(|p| p.drag = Some(event.position), cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| s.set_module_view(|p| p.drag = None, cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| s.set_module_view(|p| p.drag = None, cx)),
                    )
                    .on_mouse_move(cx.listener(|s, event: &MouseMoveEvent, _, cx| {
                        if !s
                            .asset_studio_ui
                            .module_preview
                            .as_ref()
                            .is_some_and(|p| p.drag.is_some())
                        {
                            return;
                        }
                        s.set_module_view(
                            |p| {
                                if !event.dragging() {
                                    p.drag = None;
                                    return;
                                }
                                let Some(last) = p.drag.replace(event.position) else {
                                    return;
                                };
                                let d = event.position - last;
                                if event.modifiers.shift {
                                    p.view.pan = (p.view.pan
                                        + glam::Vec2::new(f32::from(d.x), f32::from(d.y)) * 0.002)
                                        .clamp(glam::Vec2::splat(-3.), glam::Vec2::splat(3.));
                                } else {
                                    p.view.yaw = (p.view.yaw - f32::from(d.x) * 0.01)
                                        .rem_euclid(std::f32::consts::TAU);
                                    p.view.pitch =
                                        (p.view.pitch + f32::from(d.y) * 0.009).clamp(-1.45, 1.45);
                                }
                            },
                            cx,
                        );
                    }))
                    .on_scroll_wheel(cx.listener(move |s, event: &ScrollWheelEvent, _, cx| {
                        let delta = match event.delta {
                            ScrollDelta::Pixels(p) => f32::from(p.y) * 0.006,
                            ScrollDelta::Lines(p) => p.y * 0.16,
                        };
                        let Some(preview) = &s.asset_studio_ui.module_preview else {
                            return;
                        };
                        if delta == 0.
                            || !delta.is_finite()
                            || preview.surface.entity_id() != surface_id
                            || !preview.surface.read(cx).review_zoom_enabled()
                        {
                            return;
                        }
                        // Also consume at the zoom limits; never move the page
                        // underneath a user who is examining a visible model.
                        cx.stop_propagation();
                        let zoom = (preview.view.zoom * delta.clamp(-2., 2.).exp()).clamp(0.35, 7.);
                        if preview.view.zoom == zoom {
                            return;
                        }
                        s.set_module_view(|p| p.view.zoom = zoom, cx);
                    }))
                    .child(viewport),
            )
            .child(small(t("Drag to orbit. Shift + drag to pan. Scroll to zoom.", "Перетаскивание вращает камеру. Shift + перетаскивание смещает её. Колесо меняет масштаб.")))
    }

    pub(super) fn studio_module_returns(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = div().flex().flex_col().gap_2();
        let rows = &self.asset_studio_ui.module_rows;
        if rows.is_empty() {
            return panel;
        }
        panel = panel.child(title("Individual geometry"));
        let target = self
            .project
            .as_ref()
            .zip(self.asset_studio_ui.selected.as_ref());
        for (index, row) in rows.iter().enumerate() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(small(row.name.clone()));
            if let Some(name) = &row.pending_name {
                section = section.child(small(if row.damaged {
                    format!("Saved pending GLB failed verification: {name}")
                } else if row.pending_correction {
                    format!("Audited position correction awaiting review: {name}")
                } else {
                    format!("Pending review: {name}")
                }));
            } else if let Some(shown) = &row.binding {
                let shown = shown.clone();
                section = section
                    .child(small("Drop one GLB here or choose a file."))
                    .child(div().flex().child(button(
                        ("studio-return-module", index),
                        "Choose module GLB, FBX, OBJ or ZIP",
                        false,
                        cx,
                        move |s, cx| s.pick_module_glb(shown.clone(), cx),
                    )));
            } else if row.accepted_name.is_none() {
                section = section.child(small(
                    "Accept the matching Front and export current photos to import this module.",
                ));
            }
            if let Some(name) = &row.accepted_name {
                section = section.child(small(if row.accepted_damaged {
                    format!("Saved accepted GLB failed verification: {name}")
                } else if row.accepted_inherited {
                    format!("Accepted by inheritance from the original Module: {name}")
                } else {
                    format!("Accepted: {name}")
                }));
            }
            if let Some(shown) = &row.workbench {
                let shown = shown.clone();
                section = section.child(div().flex().child(button(
                    SharedString::from(format!("studio-module-workbench-{}", shown.item_id())),
                    "Correct in Module Workbench",
                    false,
                    cx,
                    move |s, cx| s.open_module_workbench(shown.clone(), cx),
                )));
            }
            if row.rejected > 0 {
                section = section.child(small(format!(
                    "{} rejected model(s) kept in history",
                    row.rejected
                )));
            }
            if let Some(shown) = &row.review {
                let shown = shown.clone();
                section = section.child(div().flex().child(button(
                    ("studio-review-module", index),
                    "Review model",
                    false,
                    cx,
                    move |s, cx| s.open_geometry_preview(ReviewTarget::Module(shown.clone()), cx),
                )));
            }
            if row.earlier > 0 {
                section = section.child(small(format!(
                    "{} earlier model(s) kept in history",
                    row.earlier
                )));
            }
            if let (Some(shown), Some((project, draft))) = (&row.binding, target) {
                let (root, pid, draft, shown) = (
                    project.root.clone(),
                    project.info.id.clone(),
                    draft.clone(),
                    shown.clone(),
                );
                panel = panel.child(section.id(("studio-module-drop", index)).on_drop(
                    cx.listener(move |s, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        s.drop_module_glb(&root, &pid, &draft, &shown, paths, cx);
                    }),
                ));
            } else {
                panel = panel.child(section);
            }
        }
        if let Some(preview) = &self.asset_studio_ui.module_preview
            && preview.key.kind() == ReviewKind::Module
        {
            panel = panel.child(self.studio_geometry_preview(preview, cx));
        }
        panel
    }

    pub(super) fn studio_shared_returns(&self, cx: &mut Context<Self>) -> Div {

        let t = |en, ru| self.language.text(en, ru);        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(t("Shared prop model", "Общая модель предметов")))
            .child(self.studio_shared_model_controls(cx));
        for row in &self.asset_studio_ui.shared_rows {
            let key = row.key.clone();
            let id = key.id.to_string();
            let accepted = key.status == ReturnStatus::Accepted;
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(format!(
                        "{} · {} · {}: {} · {}",
                        row.name,
                        if accepted {
                            t("Accepted", "Одобрено")
                        } else {
                            t("Awaiting review", "Ожидает проверки")
                        },
                        t("References", "Референсов"), row.members,
                        &id[..8],
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(button(
                                SharedString::from(format!("studio-review-shared-{id}")),
                                if accepted {
                                    self.language.text("View shared model", "Посмотреть общую модель")
                                } else {
                                    self.language.text("Review shared model", "Проверить общую модель")
                                },
                                false,
                                cx,
                                move |s, cx| {
                                    s.open_geometry_preview(ReviewTarget::Shared(key.clone()), cx)
                                },
                            ))
                            .children(self.studio_shared_mapping_action(row, cx)),
                    )
                    .children(self.studio_shared_mapping_preview(row, cx)),
            );
        }
        if let Some(preview) = &self.asset_studio_ui.module_preview
            && preview.key.kind() == ReviewKind::Shared
        {
            panel = panel.child(self.studio_geometry_preview(preview, cx));
        }
        panel
    }

    pub(super) fn studio_partition_returns(&self, cx: &mut Context<Self>) -> Div {

        let t = |en, ru| self.language.text(en, ru);        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(t("Separated prop models", "Отделённые модели предметов")));
        for row in &self.asset_studio_ui.partition_rows {
            let mut section = div()
                .flex()
                .flex_col()
                .gap_1()
                .id(SharedString::from(format!(
                    "studio-partition-item-{}",
                    row.item_id
                )))
                .child(small(row.name.clone()));
            if row.pending.is_empty() && row.accepted.is_none() {
                section = section.child(small(t("Waiting for assignment", "Ожидает назначения")));
            }
            for key in row.pending.iter().chain(row.accepted.iter()) {
                let shown = key.clone();
                let id = key.id.to_string();
                let pending = key.status == ReturnStatus::Pending;
                section = section.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(small(format!(
                            "{} · {}: {} · {}",
                            if pending {
                                t("Awaiting review", "Ожидает проверки")
                            } else {
                                t("Accepted", "Одобрено")
                            },
                            t("Faces", "Граней"), key.faces,
                            &id[..8]
                        )))
                        .child(button(
                            SharedString::from(format!("studio-review-partition-{id}")),
                            if pending {
                                t("Review candidate", "Проверить версию")
                            } else {
                                t("View accepted model", "Посмотреть одобренную модель")
                            },
                            false,
                            cx,
                            move |s, cx| {
                                s.open_geometry_preview(
                                    ReviewTarget::PartitionProp(shown.clone()),
                                    cx,
                                )
                            },
                        )),
                );
            }
            if row.earlier > 0 {
                section = section.child(small(format!(
                    "{} earlier version(s) kept in history",
                    row.earlier
                )));
            }
            panel = panel.child(section);
        }
        if let Some(preview) = &self.asset_studio_ui.module_preview
            && preview.key.kind() == ReviewKind::PartitionProp
        {
            panel = panel.child(self.studio_geometry_preview(preview, cx));
        }
        panel
    }

    pub(super) fn studio_material_returns(&self, cx: &mut Context<Self>) -> Div {

        let t = |en, ru| self.language.text(en, ru);        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(t("Shared prop textures", "Текстуры отделённых предметов")));
        for row in &self.asset_studio_ui.material_rows {
            let mut section = div()
                .flex()
                .flex_col()
                .gap_1()
                .id(SharedString::from(format!(
                    "studio-material-item-{}",
                    row.item_id
                )))
                .child(small(row.name.clone()));
            if row.pending.is_none() && row.accepted.is_none() {
                section = section.child(small(row.next));
            }
            if let Some(key) = &row.intake {
                let picker = key.clone();
                let drop_key = key.clone();
                section = section
                    .child(div().flex().child(button(
                        SharedString::from(format!("studio-choose-material-{}", row.item_id)),
                        t("Choose textured GLB", "Выбрать GLB с текстурами"),
                        false,
                        cx,
                        move |s, cx| s.pick_studio_material(picker.clone(), cx),
                    )))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "studio-material-drop-{}",
                                row.item_id
                            )))
                            .child(small(t("Drop one GLB here", "Перетащите сюда один GLB")))
                            .on_drop(cx.listener(move |s, paths: &ExternalPaths, _, cx| {
                                cx.stop_propagation();
                                s.drop_studio_material(drop_key.clone(), paths, cx);
                            })),
                    );
            }
            for key in row.pending.iter().chain(row.accepted.iter()) {
                let id = key.id.to_string();
                let shown = key.clone();
                let pending = key.status == ReturnStatus::Pending;
                section = section.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(small(format!(
                            "{} · {} {}",
                            if pending {
                                t("Awaiting material review", "Материал ждёт проверки")
                            } else {
                                t("Accepted material", "Материал одобрен")
                            },
                            t("Version", "Версия"), &id[..8]
                        )))
                        .child(button(
                            SharedString::from(format!("studio-review-material-{id}")),
                            if pending {
                                self.language.text("Review textured return", "Проверить материал")
                            } else {
                                self.language.text("View accepted material", "Посмотреть одобренный материал")
                            },
                            false,
                            cx,
                            move |s, cx| {
                                s.open_geometry_preview(
                                    ReviewTarget::PartitionMaterial(shown.clone()),
                                    cx,
                                )
                            },
                        )),
                );
            }
            if row.earlier > 0 || row.rejected > 0 {
                section = section.child(small(format!(
                    "{}: {} {} · {} {}",
                    t("History", "История"), t("earlier", "раньше"), row.earlier,
                    t("rejected", "отклонено"), row.rejected
                )));
            }
            panel = panel.child(section);
        }
        if let Some(preview) = &self.asset_studio_ui.module_preview
            && preview.key.kind() == ReviewKind::PartitionMaterial
        {
            panel = panel.child(self.studio_geometry_preview(preview, cx));
        }
        panel
    }
}

fn module_view(yaw: f32, pitch: f32) -> raster::View {
    raster::View {
        yaw,
        pitch,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
