//! Open saved Asset Studio production drafts without changing Assets Review.
mod archive;
mod assembly;
mod assembly_unique;
mod brief;
mod crop;
mod depth_request;
mod depth_review;
mod foliage;
mod guide_review;
mod image_candidate;
mod image_prompt;
mod image_prompt_batch;
mod image_queue;
mod image_readiness;
mod image_request;
mod material_intake;
mod material_editor;
mod module_return;
mod module_workbench;
mod planner_link;
mod reference_plan;
mod shared_mapping;
mod shared_model_intake;
mod shared_sheet;
mod stage;
mod texture_handoff;
use crate::{
    Page, Studio,
    asset_studio_jobs::{self, Draft, GallerySelection, ImageMode, Mode, Stage},
    button, panel, small, title,
};
pub(crate) use planner_link::LinkedView;
use std::{path::PathBuf, sync::Arc};

use gpui::{Context, Div, PathPromptOptions, RenderImage, SharedString, div, img, prelude::*, px};

struct NewJob {
    name: String,
    target: String,
    mode: Mode,
    image_mode: ImageMode,
    source: Option<PathBuf>,
    gallery: Option<(GallerySelection, Arc<RenderImage>)>,
}

impl Default for NewJob {
    fn default() -> Self {
        Self {
            name: String::new(),
            target: String::new(),
            mode: Mode::Composite,
            image_mode: ImageMode::Codex,
            source: None,
            gallery: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Ui {
    pub open: bool,
    rows: Vec<Draft>,
    selected: Option<Draft>,
    archive_panel: Option<archive::Panel>,
    error: Option<String>,
    picker: Option<std::sync::Arc<()>>,
    new_job: Option<NewJob>,
    pasted_for: Option<Draft>,
    crop_view: Option<crop::View>,
    crop_drag: Option<crop::Drag>,
    brief: Option<brief::Form>,
    reference_preview: Option<(String, bool)>,
    composition_preview: Option<String>,
    image_request_preview: Option<image_request::Preview>,
    depth_request_preview: Option<depth_request::Preview>,
    image_readiness: Option<image_readiness::Snapshot>,
    image_prompt_batch: Option<image_prompt_batch::Panel>,
    image_review_queue: Option<image_queue::Queue>,
    shared_sheet: Option<shared_sheet::Snapshot>,
    photo_export: Option<asset_studio_jobs::catalog::image_roles::photo_export::Outcome>,
    photo_restore_offer: Option<uuid::Uuid>,
    module_rows: Vec<asset_studio_jobs::catalog::image_roles::module_return::Row>,
    shared_rows: Vec<asset_studio_jobs::catalog::image_roles::shared_sheet::ReviewRow>,
    shared_mapping: Option<shared_mapping::MappingUi>,
    shared_model_intake: Option<
        Result<asset_studio_jobs::catalog::image_roles::shared_sheet::SharedIntakeKey, String>,
    >,
    shared_model_action: Option<material_intake::MaterialAction>,
    partition_rows: Vec<asset_studio_jobs::catalog::image_roles::shared_sheet::PartitionReviewRow>,
    material_rows: Vec<asset_studio_jobs::catalog::image_roles::shared_sheet::MaterialReviewRow>,
    foliage_rows: Vec<asset_studio_jobs::catalog::image_roles::foliage::View>,
    foliage_atlas: Option<foliage::AtlasUi>,
    material_action: Option<material_intake::MaterialAction>,
    material_editor: Option<material_editor::Panel>,
    handoff_action: Option<texture_handoff::HandoffAction>,
    texture_handoff: Option<
        Result<
            Option<asset_studio_jobs::catalog::image_roles::shared_sheet::TextureHandoffSummary>,
            String,
        >,
    >,
    module_preview: Option<module_return::ModulePreviewUi>,
    module_workbench: Option<module_workbench::Panel>,
    #[cfg(test)]
    module_workbench_editor_capture:
        Option<Arc<std::sync::Mutex<Vec<crate::production::TestEditorRequest>>>>,
    assembly: Option<Result<asset_studio_jobs::assembly::Readiness, String>>,
    assembly_placement_page: Option<(uuid::Uuid, usize)>,
    assembly_unique: Option<assembly_unique::Panel>,
    assembly_delivery: Option<Result<asset_studio_jobs::assembly::delivery::Latest, String>>,
    assembly_open: Option<Arc<()>>,
    depth_review: Option<depth_review::Card>,
    guide_review: Option<guide_review::Panel>,
    image_prompt_editor: Option<image_prompt::Form>,
    image_candidate_card: Option<image_candidate::Card>,
}

impl Ui {
    pub(crate) fn live_context(&self) -> serde_json::Value {
        if !self.open || self.new_job.is_some() || self.archive_panel.is_some() {
            return serde_json::Value::Null;
        }
        self.selected.as_ref().map(|d| serde_json::json!({
            "assetJobId":d.id,
            "visibleStage":d.stage,
        })).unwrap_or(serde_json::Value::Null)
    }


    fn geometry_resume_id(&self) -> Option<String> {
        if !self.open || self.new_job.is_some() || self.picker.is_some() {
            return None;
        }
        self.selected
            .as_ref()
            .filter(|draft| matches!(draft.stage, Stage::Geometry | Stage::Assembly))
            .map(|draft| draft.id.clone())
    }

    fn manual_images_resume_id(&self) -> Option<String> {
        if !self.open
            || self.new_job.is_some()
            || self.picker.is_some()
            || self.image_prompt_editor.is_some()
        {
            return None;
        }
        self.selected
            .as_ref()
            .filter(|draft| {
                draft.stage == Stage::Images && draft.image_generation_mode == ImageMode::Manual
            })
            .map(|draft| draft.id.clone())
    }

    pub(crate) fn leave_assets(&mut self) {
        self.archive_panel = None;
        self.clear_texture_controls();
        self.crop_drag = None;
        self.image_readiness = None;
        self.image_prompt_batch = None;
        self.image_review_queue = None;
        self.shared_sheet = None;
        self.photo_export = None;
        self.photo_restore_offer = None;
        self.module_rows.clear();
        self.shared_rows.clear();
        self.partition_rows.clear();
        self.material_rows.clear();
        self.foliage_rows.clear();
        self.foliage_atlas = None;
        self.module_preview = None;
        self.assembly = None;
        self.assembly_placement_page = None;
        self.clear_assembly_delivery();
        self.brief = None;
        self.reference_preview = None;
        self.composition_preview = None;
        self.image_request_preview = None;
        self.depth_request_preview = None;
        self.depth_review = None;
        self.image_candidate_card = None;
        self.image_prompt_editor = None;
    }

    fn clear_texture_controls(&mut self) {
        self.cancel_texture_actions();
        self.texture_handoff = None;
        self.shared_model_intake = None;
    }

    fn cancel_assembly_open(&mut self) {
        self.assembly_open = None;
    }

    fn clear_assembly_delivery(&mut self) {
        self.cancel_assembly_open();
        self.assembly_unique = None;
        self.assembly_delivery = None;
    }

    fn cancel_texture_actions(&mut self) {
        self.module_workbench = None;
        self.shared_mapping = None;
        for action in [self.material_action.take(), self.shared_model_action.take()]
            .into_iter()
            .flatten()
        {
            if let Some(modal) = &action.modal
                && self.picker.as_ref().is_some_and(|p| Arc::ptr_eq(p, modal))
            {
                self.picker = None;
            }
        }
        self.handoff_action = None;
    }
}

fn checked_studio_view(
    root: &std::path::Path, project: &str, id: &str, expected_revision: u64, stage: Stage,
) -> Result<(Ui, Option<crop::Prepared>), String> {
    let rows = asset_studio_jobs::open_drafts(root, project)?;
    let exact = rows.iter().find(|job| job.id == id && job.stage == stage
        && job.exact_view_revision(project) == expected_revision)
        .cloned().ok_or("The exact active Asset Studio job or saved stage changed.")?;
    let crop = if stage == Stage::Source { crop::Prepared::load(root,&exact)? } else { None };
    Ok((Ui { open:true, rows, selected:Some(exact),..Default::default() }, crop))
}

impl Studio {
    /// Mount exactly the saved view. Do not resume readiness, change a saved
    /// stage, or run the native draft-selection actions on a remote request.
    pub(crate) fn mount_checked_studio_job(
        &mut self, id: &str, expected_revision: u64, stage: Stage, cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.page != Page::Assets || self.asset_studio_ui.open || self.import_busy || self.chat.busy()
            || self.entry.is_some() || self.asset_studio_ui.picker.is_some()
        {
            return Err("Open a clean Assets screen and request the exact saved job and stage.".into());
        }
        let project = self.project.as_ref().ok_or("Project is closed.")?;
        let (mut view, crop) = checked_studio_view(&project.root,&project.info.id,id,expected_revision,stage)?;
        view.crop_view = crop.map(|p|crop::View::new(p,cx));
        self.asset_studio_ui = view;
        self.status = None;
        cx.notify();
        Ok(())
    }

    pub(crate) fn painted_studio_job(&self) -> Option<(String, Stage, u64)> {
        let project = self.project.as_ref()?;
        let draft = self.asset_studio_ui.selected.as_ref()?;
        (self.page == Page::Assets && self.asset_studio_ui.open
         && self.asset_studio_ui.archive_panel.is_none() && self.asset_studio_ui.new_job.is_none())
            .then(|| (draft.id.clone(),draft.stage,draft.exact_view_revision(&project.info.id)))
    }

    pub(crate) fn open_asset_studio(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || !self.can_leave_studio_color_prompt(cx) {
            return;
        }
        let Some(project) = &self.project else {
            self.status = Some("Open a project before using Asset Studio.".into());
            cx.notify();
            return;
        };
        match asset_studio_jobs::open_drafts(&project.root, &project.info.id) {
            Ok(rows) => {
                self.asset_studio_ui = Ui {
                    open: true,
                    rows,
                    ..Default::default()
                };
                self.entry = None;
                self.status = None;
            }
            Err(error) => self.status = Some(error),
        }
        cx.notify();
    }

    pub(crate) fn new_studio_job_from_gallery(
        &mut self,
        concept: crate::gallery::Concept,
        frame_sha: String,
        mode: Mode,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() || self.page != Page::References {
            return;
        }
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let origin = (root.clone(), pid.clone());
        self.import_busy = true;
        self.status = Some("Verifying the selected Gallery frame…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let rows = asset_studio_jobs::open_drafts(&root, &pid)?;
            let (source, preview) = asset_studio_jobs::select_gallery_source(
                &root,
                &pid,
                &concept.id,
                concept.revision,
                &frame_sha,
            )?;
            let mut pixels = image::load_from_memory_with_format(&preview, image::ImageFormat::Png)
                .map_err(|_| "Cannot display the verified Gallery frame.")?
                .to_rgba8();
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            } // GPUI takes BGRA.
            let name = source.reference.concept_name.clone();
            Ok::<_, String>((
                rows,
                NewJob {
                    name,
                    target: concept.description,
                    mode,
                    gallery: Some((
                        source,
                        Arc::new(RenderImage::new([image::Frame::new(pixels)])),
                    )),
                    ..Default::default()
                },
            ))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.page == Page::References
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == origin.0 && p.info.id == origin.1)
                {
                    match result {
                        Ok((rows, form)) => {
                            s.page = Page::Assets;
                            s.entry = None;
                            s.status = None;
                            s.asset_studio_ui = Ui {
                                open: true,
                                rows,
                                new_job: Some(form),
                                ..Default::default()
                            };
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn resume_studio_geometry(&mut self, cx: &mut Context<Self>) {
        // Navigation drops the verified rows. Select the same saved job again:
        // its revision or stage may have changed while Geometry was hidden.
        if let Some(id) = self.asset_studio_ui.geometry_resume_id() {
            let shown = self.asset_studio_ui.selected.clone();
            self.select_studio_draft_for(&id, shown.as_ref(), cx);
        }
    }

    pub(crate) fn resume_studio_draft(&mut self, cx: &mut Context<Self>) {
        if self.asset_studio_ui.geometry_resume_id().is_some() {
            self.resume_studio_geometry(cx);
        } else if self.asset_studio_ui.manual_images_resume_id().is_some() {
            self.refresh_studio_manual_images(cx);
        } else {
            self.refresh_studio_active_sidebar(cx);
        }
    }

    fn refresh_studio_active_sidebar(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.asset_studio_ui;
        if !ui.open || ui.new_job.is_some() || ui.picker.is_some() {
            return;
        }
        let Some(project) = &self.project else { return };
        match asset_studio_jobs::open_drafts(&project.root, &project.info.id) {
            Ok(rows) => {
                if ui
                    .selected
                    .as_ref()
                    .is_some_and(|shown| !rows.iter().any(|record| record.same_lifecycle(shown)))
                {
                    ui.selected = None;
                    ui.crop_view = None;
                    ui.pasted_for = None;
                    ui.error = Some("This job’s archive state changed. Open the exact saved job again or check Archived jobs.".into());
                }
                ui.rows = rows;
            }
            Err(error) => {
                ui.selected = None;
                ui.error = Some(error);
            }
        }
        cx.notify();
    }

    fn refresh_studio_manual_images(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(project)) = (
            self.asset_studio_ui.manual_images_resume_id(),
            &self.project,
        ) else {
            return;
        };
        let ui = &mut self.asset_studio_ui;
        match asset_studio_jobs::open_drafts(&project.root, &project.info.id) {
            Ok(rows) => {
                let shown = ui.selected.as_ref();
                let next = rows
                    .iter()
                    .find(|draft| {
                        draft.id == id
                            && shown.is_some_and(|old| draft.same_lifecycle(old))
                            && draft.stage == Stage::Images
                            && draft.image_generation_mode == ImageMode::Manual
                    })
                    .cloned();
                ui.selected = next;
                ui.rows = rows;
                ui.error = ui.selected.is_none().then(|| {
                    "This job is no longer open in Manual Images. Select the job again to see its current stage.".into()
                });
            }
            Err(error) => {
                ui.selected = None;
                ui.error = Some(error);
            }
        }
        cx.notify();
    }

    fn select_studio_draft(&mut self, id: &str, cx: &mut Context<Self>) {
        self.select_studio_draft_for(id, None, cx);
    }

    fn select_studio_draft_for(
        &mut self,
        id: &str,
        resume: Option<&Draft>,
        cx: &mut Context<Self>,
    ) {
        if self.asset_studio_ui.picker.is_some()
            || self.import_busy
            || !self.can_leave_studio_color_prompt(cx)
        {
            return;
        }
        self.asset_studio_ui.archive_panel = None;
        self.asset_studio_ui.clear_texture_controls();
        self.entry = None;
        self.asset_studio_ui.new_job = None;
        self.asset_studio_ui.image_readiness = None;
        self.asset_studio_ui.image_prompt_batch = None;
        self.asset_studio_ui.image_review_queue = None;
        self.asset_studio_ui.shared_sheet = None;
        self.asset_studio_ui.photo_export = None;
        self.asset_studio_ui.photo_restore_offer = None;
        self.asset_studio_ui.module_rows.clear();
        self.asset_studio_ui.shared_rows.clear();
        self.asset_studio_ui.partition_rows.clear();
        self.asset_studio_ui.material_rows.clear();
        self.asset_studio_ui.foliage_rows.clear();
        self.asset_studio_ui.foliage_atlas = None;
        self.asset_studio_ui.module_preview = None;
        self.asset_studio_ui.assembly = None;
        self.asset_studio_ui.clear_assembly_delivery();
        self.asset_studio_ui.brief = None;
        self.asset_studio_ui.reference_preview = None;
        self.asset_studio_ui.composition_preview = None;
        self.asset_studio_ui.image_request_preview = None;
        self.asset_studio_ui.depth_request_preview = None;
        self.asset_studio_ui.depth_review = None;
        self.asset_studio_ui.image_candidate_card = None;
        self.asset_studio_ui.image_prompt_editor = None;
        self.asset_studio_ui.pasted_for = None;
        self.asset_studio_ui.crop_drag = None;
        self.asset_studio_ui.crop_view = None;
        let Some(project) = &self.project else { return };
        let result =
            asset_studio_jobs::open_drafts(&project.root, &project.info.id).and_then(|rows| {
                let draft = rows.iter().find(|r| r.id == id).cloned();
                self.asset_studio_ui.rows = rows;
                let draft = draft.ok_or("This job is no longer active. Check Archived jobs.")?;
                if resume.is_some_and(|old| !draft.same_lifecycle(old)) {
                    return Err(
                        "This job’s archive state changed. Open the saved job again.".into(),
                    );
                }
                let prepared = if draft.stage == Stage::Source {
                    crop::Prepared::load(&project.root, &draft)
                } else {
                    Ok(None)
                };
                Ok((draft, prepared))
            });
        self.asset_studio_ui.error = match result {
            Ok((draft, prepared)) => {
                self.asset_studio_ui.selected = Some(draft);
                prepared
                    .map(|view| {
                        self.asset_studio_ui.crop_view = view.map(|v| crop::View::new(v, cx));
                    })
                    .err()
            }
            Err(error) => {
                self.asset_studio_ui.selected = None;
                Some(error)
            }
        };
        self.reload_studio_photo_export(cx);
        self.reload_studio_assembly(cx);
        cx.notify();
    }

    fn pick_studio_source(&mut self, cx: &mut Context<Self>) {
        if self.asset_studio_ui.picker.is_some() || self.import_busy || self.chat.busy() {
            return;
        }
        let Some(project) = &self.project else { return };
        let expected = self.asset_studio_ui.selected.clone();
        let creating = self.asset_studio_ui.new_job.is_some();
        if !creating && expected.is_none() {
            return;
        }
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let ticket = std::sync::Arc::new(());
        self.asset_studio_ui.picker = Some(ticket.clone());
        self.asset_studio_ui.error = None;
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.language
                    .text(
                        "Choose an Asset Studio reference image",
                        "Выбрать референс для Студии ассетов",
                    )
                    .into(),
            ),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let paths = request.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .asset_studio_ui
                    .picker
                    .as_ref()
                    .is_some_and(|p| std::sync::Arc::ptr_eq(p, &ticket))
                {
                    return;
                }
                s.asset_studio_ui.picker = None;
                if !s.asset_studio_ui.open
                    || s.page != Page::Assets
                    || !s
                        .project
                        .as_ref()
                        .is_some_and(|p| p.root == root && p.info.id == pid)
                    || s.asset_studio_ui.selected != expected
                    || s.asset_studio_ui.new_job.is_some() != creating
                {
                    cx.notify();
                    return;
                }
                match paths {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        if creating {
                            s.set_studio_new_source(items.remove(0), cx);
                        } else {
                            s.save_studio_source(items.remove(0), cx);
                        }
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.asset_studio_ui.error = Some(
                            s.language
                                .text(
                                    "Cannot open the file picker. Use Paste path instead.",
                                    "Не удалось открыть выбор файла. Используй «Вставить путь».",
                                )
                                .into(),
                        )
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_studio_source_path(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        if let Some(expected) = self.asset_studio_ui.pasted_for.take()
            && self.asset_studio_ui.selected.as_ref() == Some(&expected)
        {
            self.save_studio_source(path, cx);
        }
    }

    fn save_studio_source(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || !self.asset_studio_ui.open || self.page != Page::Assets {
            return;
        }
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        let origin = root.clone();
        let project_id = pid.clone();
        self.import_busy = true;
        self.asset_studio_ui.error = None;
        self.status = Some("Checking and saving the reference image…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let saved = asset_studio_jobs::attach_local_source(&root, &pid, &expected, &path)?;
            let prepared = crop::Prepared::load(&root, &saved);
            Ok::<_, String>((saved, prepared))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if !s
                    .project
                    .as_ref()
                    .is_some_and(|p| p.root == origin && p.info.id == project_id)
                {
                    cx.notify();
                    return;
                }
                s.status = None;
                match result {
                    Ok((saved, prepared)) => {
                        for row in &mut s.asset_studio_ui.rows {
                            if row.id == saved.id {
                                *row = saved.clone();
                            }
                        }
                        if s.asset_studio_ui
                            .selected
                            .as_ref()
                            .is_some_and(|d| d.id == saved.id)
                        {
                            s.install_studio_source_view(prepared, cx);
                            s.asset_studio_ui.selected = Some(saved);
                        }
                    }
                    Err(error) => s.asset_studio_ui.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_studio_new_source(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.page == Page::Assets
            && self.asset_studio_ui.open
            && !self.import_busy
            && let Some(form) = &mut self.asset_studio_ui.new_job
        {
            form.source = Some(path);
            form.gallery = None;
            self.asset_studio_ui.error = None;
            cx.notify();
        }
    }

    pub(crate) fn set_studio_new_text(
        &mut self,
        target: bool,
        value: String,
        cx: &mut Context<Self>,
    ) {
        if self.page == Page::Assets
            && self.asset_studio_ui.open
            && !self.import_busy
            && let Some(form) = &mut self.asset_studio_ui.new_job
        {
            if target {
                form.target = value;
            } else {
                form.name = value;
            }
            self.asset_studio_ui.error = None;
            cx.notify();
        }
    }

    fn edit_studio_new_text(&mut self, target: bool, cx: &mut Context<Self>) {
        if !self.studio_form_editable() {
            return;
        }
        let Some(form) = &self.asset_studio_ui.new_job else {
            return;
        };
        let value = if target { &form.target } else { &form.name }.clone();
        self.show_path(crate::PathAction::AssetStudioNewText(target), cx);
        if let Some(entry) = &mut self.entry {
            entry.value = value;
        }
    }

    fn studio_form_editable(&self) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && !self.import_busy
            && !self.chat.busy()
            && self.asset_studio_ui.picker.is_none()
            && self.entry.is_none()
    }

    fn create_studio_job(&mut self, cx: &mut Context<Self>) {
        if !self.studio_form_editable() {
            return;
        }
        let (Some(project), Some(form)) = (&self.project, &self.asset_studio_ui.new_job) else {
            return;
        };
        let path = form.source.clone();
        let gallery = form.gallery.as_ref().map(|(source, _)| source.clone());
        if (path.is_none() && gallery.is_none())
            || form.name.trim().is_empty()
            || form.target.trim().is_empty()
        {
            self.asset_studio_ui.error = Some(
                self.language
                    .text(
                        "Enter a name and target, and choose a reference image.",
                        "Заполни название и цель и выбери референс.",
                    )
                    .into(),
            );
            cx.notify();
            return;
        }
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let origin = (root.clone(), pid.clone());
        let (name, target, mode, image_mode) = (
            form.name.clone(),
            form.target.clone(),
            form.mode,
            form.image_mode,
        );
        self.import_busy = true;
        self.asset_studio_ui.error = None;
        self.status = Some(
            self.language
                .text(
                    "Checking the source and creating the job…",
                    "Проверяю референс и создаю задачу…",
                )
                .into(),
        );
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let job = match (path, gallery) {
                (Some(path), _) => asset_studio_jobs::create_with_local_source(
                    &root, &pid, name, target, mode, image_mode, &path,
                ),
                (None, Some(source)) => asset_studio_jobs::create_with_gallery_source(
                    &root, &pid, name, target, mode, image_mode, &source,
                ),
                _ => Err("Choose a reference image.".into()),
            }?;
            let prepared = crop::Prepared::load(&root, &job);
            Ok::<_, String>((job, prepared))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.asset_studio_ui.open
                    && s.asset_studio_ui.new_job.is_some()
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == origin.0 && p.info.id == origin.1)
                {
                    s.status = None;
                    match result {
                        Ok((job, prepared)) => {
                            s.install_studio_source_view(prepared, cx);
                            s.asset_studio_ui.new_job = None;
                            s.asset_studio_ui.rows.push(job.clone());
                            s.asset_studio_ui.selected = Some(job);
                        }
                        Err(error) => s.asset_studio_ui.error = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_studio_source_view(
        &mut self,
        prepared: Result<Option<crop::Prepared>, String>,
        cx: &mut Context<Self>,
    ) {
        self.asset_studio_ui.crop_drag = None;
        self.asset_studio_ui.crop_view = match prepared {
            Ok(view) => view.map(|v| crop::View::new(v, cx)),
            Err(error) => {
                self.asset_studio_ui.error = Some(error);
                None
            }
        };
    }

    fn new_studio_job_form(&self, form: &NewJob, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let type_choices = [
            (Mode::Composite, "Composite", t("Composite", "Составной ассет")),
            (Mode::PropSet, "Prop Set", t("Prop Set", "Набор объектов")),
        ];
        let image_choices = [
            (ImageMode::Codex, "Codex", "Codex"),
            (ImageMode::Manual, "Manual", t("Manual", "Вручную")),
        ];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(t("New Job", "Новая задача")))
            .child(small(t("Name (required)", "Название (обязательно)")))
            .child(div().child(if form.name.is_empty() {
                t("No name entered.", "Без названия.").into()
            } else {
                form.name.clone()
            }))
            .child(button(
                "studio-new-name",
                t("Edit name", "Изменить название"),
                false,
                cx,
                |s, cx| s.edit_studio_new_text(false, cx),
            ))
            .child(small(t("Target (required)", "Цель (обязательно)")))
            .child(div().child(if form.target.is_empty() {
                t("No target brief entered.", "Цель не описана.").into()
            } else {
                form.target.clone()
            }))
            .child(button(
                "studio-new-target",
                t("Edit target", "Описать цель"),
                false,
                cx,
                |s, cx| s.edit_studio_new_text(true, cx),
            ))
            .child(small(t("Asset type", "Тип ассета")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(type_choices.map(|(mode, key, label)| {
                        button(
                            SharedString::from(format!("studio-new-mode-{key}")),
                            label,
                            form.mode == mode,
                            cx,
                            move |s, cx| {
                                if s.studio_form_editable()
                                    && let Some(form) = &mut s.asset_studio_ui.new_job
                                {
                                    form.mode = mode;
                                    cx.notify();
                                }
                            },
                        )
                        .into_any_element()
                    })),
            )
            .child(small(t("Image generation mode · preference only", "Режим генерации изображений (настройка)")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(image_choices.map(|(mode, key, label)| {
                        button(
                            SharedString::from(format!("studio-new-image-{key}")),
                            label,
                            form.image_mode == mode,
                            cx,
                            move |s, cx| {
                                if s.studio_form_editable()
                                    && let Some(form) = &mut s.asset_studio_ui.new_job
                                {
                                    form.image_mode = mode;
                                    cx.notify();
                                }
                            },
                        )
                        .into_any_element()
                    })),
            )
            .child(small(t("Source image (required) · PNG, JPEG or WebP", "Референс (обязательно) · PNG, JPEG или WebP")))
            .child(small(
                form.source
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .or_else(|| {
                        form.gallery.as_ref().map(|(selection, _)| {
                            format!(
                                "{} · {} · {}",
                                t("Gallery", "Галерея"),
                                selection.reference.concept_name,
                                selection.reference.image.name
                            )
                        })
                    })
                    .unwrap_or_else(|| t("No reference selected.", "Референс не выбран.").into()),
            ))
            .children(form.gallery.as_ref().map(|(_, photo)| {
                img(photo.clone())
                    .w(px(340.))
                    .h(px(174.))
                    .max_w_full()
                    .object_fit(gpui::ObjectFit::Contain)
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "studio-new-pick",
                        t("Choose reference…", "Выбрать референс…"),
                        false,
                        cx,
                        |s, cx| {
                            if s.studio_form_editable() {
                                s.pick_studio_source(cx);
                            }
                        },
                    ))
                    .child(button(
                        "studio-new-path",
                        t("Paste path", "Вставить путь"),
                        false,
                        cx,
                        |s, cx| {
                            if s.studio_form_editable() {
                                s.show_path(crate::PathAction::AssetStudioNewSource, cx);
                            }
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "studio-new-save",
                        if self.import_busy {
                            t("Creating…", "Создаётся…")
                        } else {
                            t("Create job", "Создать задачу")
                        },
                        true,
                        cx,
                        |s, cx| s.create_studio_job(cx),
                    ))
                    .child(button(
                        "studio-new-cancel",
                        t("Cancel new job", "Отмена"),
                        false,
                        cx,
                        |s, cx| {
                            if s.studio_form_editable() {
                                s.asset_studio_ui.new_job = None;
                                s.asset_studio_ui.error = None;
                                s.resume_studio_geometry(cx);
                                cx.notify();
                            }
                        },
                    )),
            )
    }

    pub(crate) fn asset_studio_page(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let back = button("asset-studio-back", t("Back to Assets", "К ассетам"), false, cx, |s, cx| {
            if s.asset_studio_ui.picker.is_some()
                || s.import_busy
                || !s.can_leave_studio_color_prompt(cx)
            {
                return;
            }
            s.asset_studio_ui = Ui::default();
            s.entry = None;
            cx.notify();
        })
        .into_any_element();
        let mut list = div()
            .id("asset-studio-drafts")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(272.))
            .max_h_full()
            .overflow_y_scroll();
        for row in &self.asset_studio_ui.rows {
            let id = row.id.clone();
            let mode = match row.mode {
                Mode::Composite => t("Composite", "Составной ассет"),
                Mode::PropSet => t("Prop Set", "Набор объектов"),
            };
            list = list.child(button(
                SharedString::from(format!("studio-job-{id}")),
                SharedString::from(format!("{mode} · {}", row.name)),
                self.asset_studio_ui
                    .selected
                    .as_ref()
                    .is_some_and(|d| d.id == id),
                cx,
                move |s, cx| s.select_studio_draft(&id, cx),
            ));
        }
        if self.asset_studio_ui.rows.is_empty() {
            list = list.child(small(t("No saved production drafts.", "Нет сохранённых черновиков.")));
        }
        let mut detail = div()
            .id("asset-studio-source")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .max_h_full()
            .overflow_y_scroll()
            .gap_2();
        if let Some(form) = &self.asset_studio_ui.new_job {
            detail = detail.child(self.new_studio_job_form(form, cx));
        } else if let Some(archive) = &self.asset_studio_ui.archive_panel {
            detail = detail.child(self.studio_archive_panel(archive, cx));
        } else if let Some(batch) = &self.asset_studio_ui.image_prompt_batch {
            detail = detail.child(self.studio_image_prompt_batch(batch, cx));
        } else if let Some(queue) = &self.asset_studio_ui.image_review_queue {
            detail = detail.child(self.studio_image_queue(queue, cx));
        } else if let Some(form) = &self.asset_studio_ui.image_prompt_editor {
            detail = detail.child(self.studio_image_prompt_form(form, cx));
        } else if let Some(preview) = &self.asset_studio_ui.depth_request_preview {
            detail = detail.child(self.studio_depth_request_preview(preview, cx));
        } else if let Some(preview) = &self.asset_studio_ui.image_request_preview {
            detail = detail.child(self.studio_image_request_preview(preview, cx));
        } else if let Some(text) = &self.asset_studio_ui.composition_preview {
            detail = detail.child(self.studio_composition_preview(text, cx));
        } else if let Some((text, current)) = &self.asset_studio_ui.reference_preview {
            detail = detail.child(self.studio_reference_preview(text, *current, cx));
        } else if let Some(form) = &self.asset_studio_ui.brief {
            detail = detail.child(self.studio_brief_form(form, cx));
        } else if let Some(editor) = &self.asset_studio_ui.material_editor {
            detail = detail.child(self.studio_material_editor(editor, cx));
        } else if let Some(workbench) = &self.asset_studio_ui.module_workbench {
            detail = detail.child(self.studio_module_workbench(workbench, cx));
        } else if let Some(draft) = &self.asset_studio_ui.selected
            && draft.stage == Stage::Geometry
        {
            detail = detail.child(self.studio_geometry(draft, cx));
        } else if let Some(draft) = &self.asset_studio_ui.selected
            && draft.stage == Stage::Assembly
        {
            detail = detail.child(self.studio_assembly(draft, cx));
        } else if let Some(draft) = &self.asset_studio_ui.selected
            && draft.stage == Stage::Images
        {
            detail = detail.child(self.studio_images(draft, cx));
        } else if let Some(draft) = &self.asset_studio_ui.selected
            && draft.stage == Stage::Composition
        {
            detail = detail.child(self.studio_composition(draft, cx));
        } else if let Some(draft) = &self.asset_studio_ui.selected {
            detail = detail
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .flex_wrap()
                        .items_center()
                        .child(title(draft.name.clone()))
                        .child(button(
                            "studio-edit-brief",
                            t("Edit brief", "Изменить описание"),
                            false,
                            cx,
                            |s, cx| {
                                s.open_studio_brief(cx);
                            },
                        ))
                        .child(button(
                            "studio-continue-composition",
                            t("Continue", "Продолжить"),
                            true,
                            cx,
                            |s, cx| {
                                s.switch_studio_stage(Stage::Composition, cx);
                            },
                        )),
                )
                .child(small(t("01  SOURCE", "01  ИСХОДНИК")))
                .child(div().child(draft.target.clone()))
                .child(small(match draft.image_generation_mode {
                    ImageMode::Codex => t("Image mode: Codex", "Изображения: Codex"),
                    ImageMode::Manual => t("Image mode: Manual", "Изображения: вручную"),
                }))
                .child(self.studio_reference_plan(draft, cx));
            if let Some(source) = &draft.source {
                if let Some(view) = &self.asset_studio_ui.crop_view {
                    detail = detail
                        .child(small(
                            t("Drag on the image to select an area. Esc cancels an active drag.", "Выделите область на изображении. Esc отменяет выделение в процессе."),
                        ))
                        .child(self.crop_canvas(view, draft, cx));
                    if let Some(crop) = &draft.crop {
                        let expected = draft.clone();
                        detail = detail.child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .child(small(format!(
                                    "{}: x {} · y {} · {} × {}",
                                    t("Selected pixels", "Область в пикселях"),
                                    crop.rect.x, crop.rect.y, crop.rect.width, crop.rect.height
                                )))
                                .child(button(
                                    "studio-clear-crop",
                                    t("Clear selection", "Снять выделение"),
                                    false,
                                    cx,
                                    move |s, cx| {
                                        s.write_studio_crop(expected.clone(), None, cx);
                                    },
                                )),
                        );
                    }
                }
                detail = detail
                    .child(small(format!(
                        "{}: {}",
                        t("Saved reference", "Сохранённый референс"),
                        source.image.name
                    )))
                    .children(
                        source
                            .gallery
                            .as_ref()
                            .map(|origin| {
                                small(format!(
                                    "{}: {}",
                                    t("From Gallery", "Из Галереи"),
                                    origin.concept_name
                                ))
                            }),
                    );
            } else {
                detail = detail.child(small(t("No source attached.", "Референс не прикреплён.")));
            }
            let label = if self.asset_studio_ui.picker.is_some() {
                t("Choosing image…", "Выбор изображения…")
            } else if self.import_busy {
                t("Saving image…", "Сохраняется…")
            } else if draft.source.is_some() {
                t("Replace reference…", "Заменить референс…")
            } else {
                t("Choose reference…", "Выбрать референс…")
            };
            detail = detail
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(button("studio-pick-source", label, false, cx, |s, cx| {
                            s.pick_studio_source(cx);
                        }))
                        .child(button(
                            "studio-paste-source",
                            t("Paste path", "Вставить путь"),
                            false,
                            cx,
                            |s, cx| {
                                if !s.asset_studio_ui.picker.is_some() && !s.import_busy {
                                    s.asset_studio_ui.pasted_for =
                                        s.asset_studio_ui.selected.clone();
                                    s.show_path(crate::PathAction::AssetStudioSource, cx);
                                }
                            },
                        )),
                )
                .child(small(
                    t("Saving a reference does not advance this draft to Composition.", "Сохранение референса не переводит задачу на этап компоновки."),
                ))
                .child(Self::saved_studio_brief(draft));
        } else {
            detail = detail.child(small(t("Choose a saved draft to open its source.", "Выберите черновик, чтобы открыть исходник.")));
        }
        if let Some(err) = &self.asset_studio_ui.error {
            detail = detail.child(small(err.clone()));
        }
        panel()
            .size_full()
            .p_3()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .child(back)
                    .child(title(t("Asset Studio", "Студия ассетов")))
                    .children(self.studio_archive_preview_button(cx))
                    .child(button(
                        "studio-archived-jobs",
                        t("Archived jobs", "Архив задач"),
                        false,
                        cx,
                        |s, cx| {
                            s.show_studio_archived_jobs(cx);
                        },
                    ))
                    .child(button("studio-new", t("New Job", "Новая задача"), false, cx, |s, cx| {
                        if s.studio_form_editable()
                            && s.asset_studio_ui.new_job.is_none()
                            && s.can_leave_studio_color_prompt(cx)
                        {
                            s.asset_studio_ui.archive_panel = None;
                            s.asset_studio_ui.cancel_texture_actions();
                            s.asset_studio_ui.cancel_assembly_open();
                            s.asset_studio_ui.assembly_unique = None;
                            s.asset_studio_ui.brief = None;
                            s.asset_studio_ui.reference_preview = None;
                            s.asset_studio_ui.composition_preview = None;
                            s.asset_studio_ui.image_request_preview = None;
                            s.asset_studio_ui.image_prompt_batch = None;
                            s.asset_studio_ui.image_review_queue = None;
                            s.asset_studio_ui.depth_request_preview = None;
                            s.asset_studio_ui.depth_review = None;
                            s.asset_studio_ui.image_candidate_card = None;
                            s.asset_studio_ui.image_prompt_editor = None;
                            s.asset_studio_ui.module_preview = None;
                            s.asset_studio_ui.foliage_atlas = None;
                            s.asset_studio_ui.new_job = Some(NewJob::default());
                            s.asset_studio_ui.error = None;
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(list)
                    .child(detail),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asset_studio_jobs::catalog::image_roles::{module_return, photo_export, readiness};

    #[test]
    fn manual_images_resume_targets_only_the_selected_manual_images_draft() {
        let temp = tempfile::tempdir().unwrap();
        let (_, current, other, _, _) = readiness::mixed_sheet_fixture(temp.path());
        let mut ui = Ui {
            open: true,
            selected: Some(current.clone()),
            rows: vec![other, current.clone()],
            ..Default::default()
        };
        assert_eq!(ui.manual_images_resume_id().as_ref(), Some(&current.id));
        assert!(ui.geometry_resume_id().is_none());
        ui.new_job = Some(NewJob::default());
        assert!(ui.manual_images_resume_id().is_none());
        ui.new_job = None;
        ui.picker = Some(Arc::new(()));
        assert!(ui.manual_images_resume_id().is_none());
        ui.picker = None;
        ui.selected.as_mut().unwrap().image_generation_mode = ImageMode::Codex;
        assert!(ui.manual_images_resume_id().is_none());
        ui.selected = None;
        assert!(ui.manual_images_resume_id().is_none());
    }


    #[test]
    fn checked_late_studio_navigation_opens_saved_stage_without_readiness_or_writes() {
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, _) = readiness::module_fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        assert_eq!(draft.stage, Stage::Geometry);
        let rev = draft.exact_view_revision(pid);
        assert!(checked_studio_view(root,pid,&draft.id,rev,Stage::Assembly).is_err());
        assert!(checked_studio_view(root,pid,&draft.id,rev.wrapping_add(1),Stage::Geometry).is_err());
        assert!(checked_studio_view(root,pid,"another-job",rev,Stage::Geometry).is_err());
        let read_all = || asset_studio_jobs::open_drafts(root,pid).unwrap();
        let before = read_all();
        let (view, crop) = checked_studio_view(root,pid,&draft.id,rev,Stage::Geometry).unwrap();
        assert!(view.open && crop.is_none() && view.photo_export.is_none() && view.assembly.is_none());
        assert_eq!(view.selected.as_ref(),Some(&draft));
        assert!(view.module_rows.is_empty() && view.shared_rows.is_empty() && view.material_rows.is_empty());
        assert_eq!(read_all(),before);

        let assembly = asset_studio_jobs::set_stage(root,pid,&draft,Stage::Assembly).unwrap();
        let before = read_all();
        assert!(checked_studio_view(root,pid,&draft.id,rev,Stage::Geometry).is_err());
        let (view,crop)=checked_studio_view(root,pid,&assembly.id,assembly.exact_view_revision(pid),Stage::Assembly).unwrap();
        assert!(view.open && crop.is_none() && view.photo_export.is_none() && view.assembly.is_none());
        assert_eq!(view.selected.as_ref(),Some(&assembly));
        assert_eq!(read_all(),before);
    }

    #[test]
    fn geometry_resume_keeps_only_the_selected_job_and_respects_new_job_and_picker() {
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, _) = readiness::module_fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        let mut ui = Ui {
            open: true,
            selected: Some(draft.clone()),
            photo_export: Some(photo_export::export(root, pid, &draft).unwrap()),
            module_rows: module_return::rows(root, pid, &draft).unwrap(),
            ..Default::default()
        };
        assert_eq!(ui.module_rows.len(), 1);
        ui.leave_assets();
        assert!(ui.photo_export.is_none() && ui.module_rows.is_empty());
        assert_eq!(ui.geometry_resume_id().as_ref(), Some(&draft.id));

        ui.new_job = Some(NewJob {
            name: "Unsaved draft".into(),
            ..Default::default()
        });
        ui.leave_assets();
        assert!(ui.geometry_resume_id().is_none());
        assert_eq!(ui.new_job.take().unwrap().name, "Unsaved draft");
        assert_eq!(ui.geometry_resume_id().as_ref(), Some(&draft.id));
        ui.picker = Some(Arc::new(()));
        assert!(ui.geometry_resume_id().is_none());
        ui.picker = None;
        ui.open = false;
        assert!(ui.geometry_resume_id().is_none());
        ui.open = true;
        ui.selected.as_mut().unwrap().stage = Stage::Images;
        assert!(ui.geometry_resume_id().is_none());
        ui.selected = None;
        assert!(ui.geometry_resume_id().is_none());
    }
}
