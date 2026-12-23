use crate::{
    Page, PathAction, Studio, button,
    model_surface::ModelSurface,
    panel, raster, small, title, workbench,
    workbench_marks::{Book, Target},
};
use gpui::{
    Context, Div, Entity, MouseButton, MouseDownEvent, PathPromptOptions, RenderImage, div,
    prelude::*, px, rgb,
};
mod map_notes;

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Details {
    #[default]
    Objects,
    Materials,
    Bones,
    Actions,
    Marks,
}

#[derive(Clone, Copy)]
enum ClipSelection {
    Inspected(usize),
    FbxStack((i64, i64)),
}

struct Motion {
    clip: Arc<crate::glb_animation::Clip>,
    anchor_ms: u32,
    start: Option<std::time::Instant>,
    token: u64,
    prepared: Option<workbench::MotionProof>,
    local_clip_index: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CharacterMapOrigin {
    pub root: PathBuf,
    pub project: String,
    pub card: String,
    pub revision: u64,
    pub artifact: String,
}

struct MapSelection {
    request: workbench::MapRequest,
    source: PathBuf,
    target: Target,
    project: Option<PathBuf>,
    managed: Option<(Arc<crate::workbench_asset::Opened>, workbench::ManagedMap)>,
    character: Option<CharacterMapOrigin>,
}

struct MapPixels {
    image: Arc<RenderImage>,
    thumbnail: Option<(u32, u32)>,
    dimensions: (u32, u32),
}

struct MapView {
    selection: Arc<MapSelection>,
    result: Option<Result<MapPixels, String>>,
    notes: map_notes::MapNotes,
}

#[derive(Default)]
pub struct WorkbenchUi {
    last: Option<PathBuf>,
    character_origin: Option<CharacterMapOrigin>,
    asset_origin: Option<Arc<crate::workbench_asset::Opened>>,
    copy_origin: Option<Arc<crate::workbench_asset::Opened>>,
    geometry_audit: Option<(Arc<crate::workbench_asset::Opened>, String)>,
    geometry_result: Option<(
        Arc<crate::workbench_asset::Opened>,
        Arc<crate::production::GeometryAudit>,
    )>,
    asset_maps: Vec<workbench::ManagedMap>,
    source: Option<PathBuf>,
    inspection: Option<workbench::Inspection>,
    preview: Option<Entity<ModelSurface>>,
    name: String,
    details: Details,
    marks_root: Option<PathBuf>,
    book: Option<Book>,
    marks_issue: Option<String>,
    marking: bool,
    pending: Option<raster::Anchor>,
    focused_pin: Option<u64>,
    selected_marks: BTreeSet<u64>,
    packet_task: Option<crate::workbench_packet::TaskScope>,
    motion: Option<Motion>,
    glb_catalog: Option<Arc<crate::glb_animation::Catalog>>,
    parked_preview: Option<Entity<ModelSurface>>,
    map_view: Option<MapView>,
    map_running: bool,
    retired_map_images: Vec<Arc<RenderImage>>,
}

impl WorkbenchUi {
    fn target(&self) -> Option<Target> {
        let p = self.inspection.as_ref()?;
        Some(Target {
            source: p.source_sha256.clone(),
            geometry: p.geometry_sha256.clone(),
            frame: p.sampled.as_ref().map(|p| (p.action_index, p.frame)),
        })
    }
}

impl Studio {
    // Only an explicitly opened, managed inspection owns linked artwork.
    // Standalone local model and 2D map views have no such scope.
    pub(super) fn workbench_reference_owner(&self, root: &std::path::Path) -> Option<(bool,String)> {
        let ui = &self.workbench_ui;
        if self.page != Page::Workbench || self.import_busy || ui.preview.is_none()
            || ui.inspection.is_none() || ui.map_view.is_some() || ui.motion.is_some()
            || ui.glb_catalog.is_some() || self.project.as_ref()?.root != root {
            return None;
        }
        if let Some(origin) = &ui.asset_origin {
            if origin.request.root == root && self.assets.selected().is_some_and(|a| a.id == origin.request.asset) {
                return Some((true,origin.request.asset.clone()));
            }
        } else if let Some(origin) = &ui.character_origin {
            if origin.root == root && self.project.as_ref()?.info.id == origin.project
                && self.catalog.selected().is_some_and(|c| c.id == origin.card) {
                return Some((false,origin.card.clone()));
            }
        }
        None
    }

    pub(crate) fn suspend_workbench_map_for_tab(&mut self) {
        // Retain the painted inspection and brush view, not any write authorization.
        // Any managed copy/audit must be requested again after returning.
        self.workbench_ui.copy_origin = None;
        self.workbench_ui.geometry_audit = None;
        self.workbench_ui.geometry_result = None;
    }

    pub(crate) fn close_workbench_map(&mut self) {
        if self.entry.as_ref().is_some_and(|e| {
            matches!(
                e.action,
                PathAction::WorkbenchMapNote
                    | PathAction::WorkbenchMarkupExport(_)
                    | PathAction::WorkbenchTextureIssue
                    | PathAction::WorkbenchTextureRequest
                    | PathAction::WorkbenchAssetBlendCopy
                    | PathAction::WorkbenchTextureCopyAudit
                    | PathAction::WorkbenchGeometryObject
                    | PathAction::WorkbenchGeometryCopyAudit
            )
        }) {
            self.entry = None;
        }
        let ui = &mut self.workbench_ui;
        ui.copy_origin = None;
        ui.geometry_audit = None;
        ui.geometry_result = None;
        if let Some(mut view) = ui.map_view.take() {
            if let Some(Ok(pixels)) = view.result {
                ui.retired_map_images.push(pixels.image);
            }
            if let Some(overlay) = view.notes.take_brush_overlay() {
                ui.retired_map_images.push(overlay);
            }
            if let Some(images) = view.notes.take_crop_images() {
                ui.retired_map_images.extend(images);
            }
        }
    }

    fn can_copy_asset(&self, origin: &crate::workbench_asset::Opened) -> bool {
        origin.request.slot == crate::workspace::Slot::Current
            && self.catalog_root.as_ref() == Some(&origin.request.root)
            && self.assets.get(&origin.request.asset).is_some_and(|card| {
                self.asset_reviews.get(&card.id).is_some_and(|review| {
                    card.export_ready(review)
                        && review
                            .current
                            .as_ref()
                            .is_some_and(|r| r.id() == origin.request.digest)
                })
            })
    }

    fn choose_asset_copy_folder(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Workbench
            || self.import_busy
            || self.chat.busy()
            || self.entry.is_some()
        {
            return;
        }
        let Some(origin) = self.workbench_ui.asset_origin.clone() else {
            return;
        };
        if !self.can_copy_asset(&origin) {
            return;
        }
        self.workbench_ui.copy_origin = Some(origin);
        self.show_path(PathAction::WorkbenchAssetBlendCopy, cx);
    }

    pub(crate) fn select_workbench_geometry_object(
        &mut self,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() {
            return;
        }
        let Some(origin) = self.workbench_ui.asset_origin.clone() else {
            return;
        };
        if !self.can_copy_asset(&origin) {
            return;
        }
        if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
            self.status = Some("Enter one exact Blender mesh object name.".into());
            self.show_path(PathAction::WorkbenchGeometryObject, cx);
            return;
        }
        self.workbench_ui.geometry_audit = Some((origin, name));
        self.show_path(PathAction::WorkbenchGeometryCopyAudit, cx);
    }

    pub(crate) fn audit_workbench_geometry_copy(
        &mut self,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some((origin, name)) = self.workbench_ui.geometry_audit.take() else {
            return;
        };
        if self.page != Page::Workbench
            || self.import_busy
            || self.chat.busy()
            || !self.can_copy_asset(&origin)
            || self
                .workbench_ui
                .asset_origin
                .as_ref()
                .is_none_or(|o| !Arc::ptr_eq(o, &origin))
        {
            self.status = Some("The selected approved Current asset changed.".into());
            cx.notify();
            return;
        }
        self.workbench_ui.geometry_result = None;
        self.import_busy = true;
        self.status = Some(format!("Auditing saved vertex edits to {name}…"));
        cx.notify();
        let bound = origin.clone();
        let selected = name.clone();
        let task = cx.background_executor().spawn(async move {
            crate::production::audit_asset_copy_geometry(&bound, &selected, &folder)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.page == Page::Workbench && s.can_copy_asset(&origin)
                    && s.workbench_ui.asset_origin.as_ref().is_some_and(|o| Arc::ptr_eq(o, &origin))
                {
                    s.status = Some(match result {
                        Ok(report) => {
                            let line = format!("Geometry audit passed: {name}, {} / {} vertices moved. No Candidate created.",
                                report.changed_vertices, report.total_vertices);
                            s.workbench_ui.geometry_result = Some((origin.clone(), Arc::new(report)));
                            line
                        }
                        Err(e) => format!("Geometry audit refused: {e}"),
                    });
                }
                cx.notify();
            });
        }).detach();
    }

    fn submit_workbench_geometry_candidate(&mut self, cx: &mut Context<Self>) {
        if self.entry.is_some()
            || self.import_busy
            || self.chat.busy()
            || self.page != Page::Workbench
        {
            return;
        }
        let Some((origin, audit)) = self.workbench_ui.geometry_result.clone() else {
            return;
        };
        if !self.can_copy_asset(&origin)
            || self
                .workbench_ui
                .asset_origin
                .as_ref()
                .is_none_or(|o| !Arc::ptr_eq(o, &origin))
        {
            return;
        }
        self.import_busy = true;
        self.status = Some("Rechecking the saved mesh and preparing a separate Candidate…".into());
        cx.notify();
        let bound = origin.clone();
        let job = cx
            .background_executor()
            .spawn(async move { crate::production::submit_geometry_candidate(&bound, &audit) });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                match result {
                    Ok((review, scene)) => {
                        if s.catalog_root.as_ref() == Some(&origin.request.root) {
                            s.asset_reviews.insert(origin.request.asset.clone(), review.clone());
                        }
                        if s.page == Page::Workbench
                            && s.catalog_root.as_ref() == Some(&origin.request.root)
                            && s.workspace.as_ref() == Some(&origin.request.folder())
                            && s.workbench_ui.asset_origin.as_ref().is_some_and(|o| Arc::ptr_eq(o, &origin))
                        {
                            s.review_state = review;
                            s.close_workbench_map();
                            s.show_revision(crate::workspace::Slot::Candidate, Arc::new(scene), cx);
                        }
                        s.status = Some("Audited geometry Candidate is ready for review. Current was not changed.".into());
                    }
                    Err(e) => {
                        s.workbench_ui.geometry_result = None;
                        s.status = Some(format!("No geometry Candidate was created: {e}"));
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(crate) fn cancel_asset_copy_folder(&mut self) {
        self.workbench_ui.copy_origin = None;
        self.workbench_ui.geometry_audit = None;
    }

    pub(crate) fn browse_asset_copy_folder(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.workbench_ui.copy_origin.clone() else {
            return;
        };
        if !self
            .entry
            .as_ref()
            .is_some_and(|e| e.action == PathAction::WorkbenchAssetBlendCopy)
        {
            return;
        }
        let reply = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select a folder for the Blender working copy".into()),
        });
        cx.spawn(async move |entity, cx| {
            let result = reply.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .entry
                    .as_ref()
                    .is_some_and(|e| e.action == PathAction::WorkbenchAssetBlendCopy)
                    || s.workbench_ui
                        .copy_origin
                        .as_ref()
                        .is_none_or(|o| !Arc::ptr_eq(o, &origin))
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        s.entry = None;
                        s.create_asset_workbench_copy(paths.remove(0), cx);
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.status = Some(
                            "The folder picker is unavailable. Paste an absolute path instead."
                                .into(),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn create_asset_workbench_copy(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        let Some(origin) = self.workbench_ui.copy_origin.take() else {
            return;
        };
        if self.page != Page::Workbench
            || self.import_busy
            || self.chat.busy()
            || self
                .workbench_ui
                .asset_origin
                .as_ref()
                .is_none_or(|o| !Arc::ptr_eq(o, &origin))
            || !self.can_copy_asset(&origin)
        {
            self.status = Some("The selected approved Current asset changed.".into());
            cx.notify();
            return;
        }
        self.import_busy = true;
        self.status = Some("Creating and independently reopening the Blender working copy…".into());
        cx.notify();
        let job = cx
            .background_executor()
            .spawn(async move { crate::production::export_asset_working_copy(&origin, &dest) });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = Some(match result {
                    Ok(dir) => format!(
                        "Verified Blender working copy: {}",
                        dir.join("working.blend").display()
                    ),
                    Err(e) => format!("Working copy not created: {e}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn release_workbench_map_images(&mut self, window: &mut gpui::Window) {
        for image in self.workbench_ui.retired_map_images.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    fn select_workbench_map(&mut self, material: usize, binding: usize, cx: &mut Context<Self>) {
        let ui = &self.workbench_ui;
        if self.page != Page::Workbench
            || ui.details != Details::Materials
            || self.import_busy
            || self.chat.busy()
            || ui.motion.is_some()
        {
            return;
        }
        let (Some(proof), Some(source), Some(target)) = (&ui.inspection, &ui.source, ui.target())
        else {
            return;
        };
        let Some(request) = workbench::MapRequest::from_inspection(proof, material, binding) else {
            return;
        };
        let source = source.clone();
        let character=ui.character_origin.clone().filter(|o|
            o.artifact==proof.source_sha256
            && proof.materials.get(material).and_then(|m|m.bindings.get(binding))
                .is_some_and(|m|m.status==workbench::MapStatus::Verified));
        self.close_workbench_map();
        self.workbench_ui.map_view = Some(MapView {
            selection: Arc::new(MapSelection {
                request,
                source,
                target,
                project: self.catalog_root.clone(),
                managed: None,
                character,
            }),
            result: None,
            notes: Default::default(),
        });
        self.start_workbench_map(cx);
        cx.notify();
    }

    fn show_managed_map(&mut self, index: usize, cx: &mut Context<Self>) {
        let ui = &self.workbench_ui;
        if self.page != Page::Workbench
            || ui.details != Details::Materials
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        let (Some(origin), Some(map), Some(target)) =
            (&ui.asset_origin, ui.asset_maps.get(index), ui.target())
        else {
            return;
        };
        let selection = MapSelection {
            request: map.request.clone(),
            source: PathBuf::new(),
            target,
            project: None, // This scope must never load or save standalone notes.
            managed: Some((origin.clone(), map.clone())),
            character: None,
        };
        self.close_workbench_map();
        self.workbench_ui.map_view = Some(MapView {
            selection: Arc::new(selection),
            result: None,
            notes: Default::default(),
        });
        self.start_workbench_map(cx);
        cx.notify();
    }

    fn map_source_matches(&self, selection: &MapSelection) -> bool {
        let ui = &self.workbench_ui;
        if let Some((origin, _)) = &selection.managed {
            ui.asset_origin
                .as_ref()
                .is_some_and(|o| Arc::ptr_eq(o, origin))
                && self.catalog_root.as_ref() == Some(&origin.request.root)
        } else {
            ui.source.as_ref() == Some(&selection.source) && self.catalog_root == selection.project
                && selection.character.as_ref().is_none_or(|p|ui.character_origin.as_ref()==Some(p))
        }
    }

    fn map_delivery_check(&self, selection: &MapSelection) -> Result<(), String> {
        if self.page != Page::Workbench || !self.map_source_matches(selection) {
            return Err("The selected map view changed.".into());
        }
        if let Some((origin, _)) = &selection.managed {
            origin.recheck()?;
        }
        Ok(())
    }

    fn start_workbench_map(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.workbench_ui;
        let Some(view) = &ui.map_view else { return };
        if ui.map_running {
            return;
        }
        if view.result.is_some() {
            self.start_map_crop(cx);
            return;
        }
        ui.map_running = true;
        let selection = view.selection.clone();
        let job = selection.clone();
        let task = cx.background_executor().spawn(async move {
            let pixels = match &job.managed {
                Some((origin, map)) => map.preview(origin),
                None => workbench::preview_map(&job.source, &job.request),
            };
            pixels.map(|p: workbench::MapPreview| {
                let mut pixels = p.pixels;
                let dimensions = pixels.dimensions();
                let thumbnail = p.downsampled.then_some(dimensions);
                // GPUI's direct RenderImage path expects BGRA bytes.
                for pixel in pixels.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                let managed = map_notes::brush::load_managed(&job, dimensions);
                let character = map_notes::brush::load_character(&job, dimensions);
                (
                    MapPixels {
                        image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
                        thumbnail,
                        dimensions,
                    },
                    managed,
                    character,
                )
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                let result = if selection.managed.is_some() {
                    result.and_then(|pixels| s.map_delivery_check(&selection).map(|_| pixels))
                } else {
                    result
                };
                let ui = &mut s.workbench_ui;
                ui.map_running = false;
                if let Some(view) = &mut ui.map_view
                    && Arc::ptr_eq(&view.selection, &selection)
                {
                    view.result = Some(result.map(|(pixels, managed, character)| {
                        view.notes.load(&selection, managed, character);
                        pixels
                    }));
                }
                // A superseded or closed job can never supply pixels to the
                // current selection. Run only the newest still-open request.
                s.start_workbench_map(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn workbench_map_panel(&self, view: &MapView, cx: &mut Context<Self>) -> Div {
        let req = &view.selection.request;
        let base = panel()
            .p_3()
            .gap_2()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(title("Packed map preview"))
                    .child(button(
                        "close-packed-map",
                        "Back to model",
                        false,
                        cx,
                        |s, cx| {
                            s.close_workbench_map();
                            cx.notify();
                        },
                    )),
            )
            .child(small(format!(
                "{} / {} / {}",
                req.material,
                req.channel_label(),
                req.image
            )))
            .child(small(format!(
                "Original {}×{} · {} · SHA-256 {}",
                req.width,
                req.height,
                req.color_space,
                &req.payload_sha256[..12]
            )))
            .child(small(
                "Decoded image pixels only. No UVs, shading or Blender color management.",
            ))
            .children(view.selection.managed.as_ref().map(|(_, map)| {
                let sha = req.payload_sha256.clone();
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(small(format!(
                        "Image source · glTF material #{} / image #{} · declares TEXCOORD_{}",
                        map.material_index + 1,
                        map.image_index + 1,
                        map.tex_coord
                    )))
                    .child(button(
                        "copy-managed-image-sha",
                        "Copy image SHA-256",
                        false,
                        cx,
                        move |_, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(sha.clone()))
                        },
                    ))
            }));
        match &view.result {
            None => base.child(small("Rechecking original source and selected packed map…")),
            Some(Err(message)) => base.child(small(format!("Map not opened: {message}"))),
            Some(Ok(_)) if let Some(detail) = self.map_crop_panel(cx) => base.child(detail),
            Some(Ok(p)) => base
                .child(small(match p.thumbnail {
                    Some((w, h)) => format!("Downsampled preview: {w}×{h} (8-bit display)"),
                    None => "Original resolution (8-bit display; fits the pane)".into(),
                }))
                .child(self.workbench_map_image(view, p, cx))
                .child(self.workbench_map_controls(view, cx)),
        }
    }

    fn choose_workbench_source(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open BLEND, FBX, OBJ or animated GLB".into()),
        });
        cx.spawn(async move |this, cx| {
            let choice = reply.await;
            let _ = this.update(cx, |s, cx| {
                if s.page != Page::Workbench || s.import_busy || s.chat.busy() {
                    return;
                }
                match choice {
                    Ok(Ok(Some(mut p))) if p.len() == 1 => {
                        s.inspect_workbench_source(p.remove(0), cx)
                    }
                    Ok(Ok(_)) => (),
                    _ => s.show_path(PathAction::WorkbenchSource, cx),
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_asset_workbench(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Review
            || !self.in_asset_scope()
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        let (
            Some(root),
            Some(card),
            Some(slot @ (crate::workspace::Slot::Current | crate::workspace::Slot::Candidate)),
        ) = (self.catalog_root.clone(), self.assets.selected(), self.slot)
        else {
            return;
        };
        let Some(revision) = self.review_state.get(slot) else {
            return;
        };
        let req = crate::workbench_asset::Request {
            root,
            asset: card.id.clone(),
            slot,
            digest: revision.id().into(),
        };
        self.import_busy = true;
        self.status = Some("Verifying the selected asset revision…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let (opened, scene) = req.open()?;
            let proof = workbench::describe_managed_glb(&scene, &opened.request.digest)?;
            let maps = workbench::managed_maps(&opened)?;
            Ok::<_, String>((opened, scene, proof, maps))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                let result = result.and_then(|(opened, scene, proof, maps)| {
                    let req = &opened.request;
                    if s.page != Page::Review
                        || s.catalog_root.as_ref() != Some(&req.root)
                        || s.workspace.as_ref() != Some(&req.folder())
                        || s.slot != Some(req.slot)
                        || s.review_state.get(req.slot) != Some(&opened.revision)
                    {
                        return Err("The selected asset revision is no longer open.".into());
                    }
                    opened.recheck()?;
                    Ok((opened, scene, proof, maps))
                });
                match result {
                    Ok((opened, scene, proof, maps)) => {
                        s.stop_workbench_motion(cx);
                        s.close_workbench_map();
                        if let Some(old) = s.workbench_ui.preview.take() {
                            s.retired = Some(old);
                        }
                        let model = Arc::new(scene);
                        s.workbench_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(model, guide(0., 0.))));
                        s.workbench_ui.parked_preview = None;
                        s.workbench_ui.motion = None;
                        s.workbench_ui.glb_catalog = None;
                        s.workbench_ui.last = None;
                        s.workbench_ui.source = None;
                        s.workbench_ui.name = opened.revision.display_name().to_owned();
                        s.workbench_ui.inspection = Some(proof);
                        s.workbench_ui.details = Details::Objects;
                        s.workbench_ui.character_origin = None;
                        s.workbench_ui.asset_origin = Some(Arc::new(opened));
                        s.workbench_ui.asset_maps = maps;
                        s.reload_workbench_marks(cx);
                        s.navigate(Page::Workbench, cx);
                        s.status = None;
                    }
                    Err(e) => s.status = Some(format!("{e} Workbench preview unchanged.")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn return_asset_workbench(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() {
            return;
        }
        let Some(origin) = self.workbench_ui.asset_origin.as_ref() else {
            return;
        };
        let req = &origin.request;
        if self.catalog_root.as_ref() != Some(&req.root)
            || self.workspace.as_ref() != Some(&req.folder())
            || self.slot != Some(req.slot)
            || self.review_state.get(req.slot) != Some(&origin.revision)
        {
            self.status = Some(
                "The original Review is no longer active. Reopen the asset from Assets.".into(),
            );
        } else if let Err(e) = origin.recheck() {
            self.status = Some(format!("{e} Reopen the asset from Assets."));
        } else {
            // Keep the original Model Review selection and camera. No selection
            // write is needed; Workbench did not touch those saved slots.
            self.close_workbench_map();
            self.entry = None;
            self.page = Page::Review;
            self.status = None;
        }
        cx.notify();
    }

    pub(crate) fn show_character_workbench_inspection(
        &mut self,
        checked: crate::production::CharacterInspection,
        origin: CharacterMapOrigin,
        label: String,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::Workbench, cx);
        if self.page != Page::Workbench { return; }
        self.stop_workbench_motion(cx);
        self.close_workbench_map();
        if let Some(old) = self.workbench_ui.preview.take() {
            self.retired = Some(old);
        }
        let model = Arc::new(checked.scene);
        self.workbench_ui.preview = Some(cx.new(|_| ModelSurface::new(model, guide(0., 0.))));
        self.workbench_ui.last = None;
        self.workbench_ui.parked_preview = None;
        self.workbench_ui.motion = None;
        self.workbench_ui.glb_catalog = None;
        self.workbench_ui.asset_origin = None;
        self.workbench_ui.asset_maps.clear();
        self.workbench_ui.source = Some(checked.source);
        self.workbench_ui.inspection = Some(checked.inspection);
        self.workbench_ui.details = Details::Materials;
        self.workbench_ui.name = label;
        self.workbench_ui.character_origin = Some(origin);
        self.reload_workbench_marks(cx);
    }

    fn return_character_workbench(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = &self.workbench_ui.character_origin else { return; };
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() { return; }
        if self.project.as_ref().is_some_and(|p| p.root==origin.root && p.info.id==origin.project)
            && self.catalog.selected().is_some_and(|c| c.id==origin.card)
        {
            self.close_workbench_map();
            self.workbench_ui.character_origin = None;
            self.open_production(cx);
        } else {
            self.status = Some("The Character is no longer active. Open it again from Characters.".into());
            cx.notify();
        }
    }

    pub fn inspect_workbench_source(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() {
            return;
        }
        self.close_workbench_map();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
        {
            self.open_workbench_motion(path, cx);
            return;
        }
        self.stop_workbench_motion(cx);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect::<String>();
        self.entry = None;
        self.workbench_ui.last = Some(path.clone());
        self.status = Some("Checking the source and building a read-only preview…".into());
        self.import_busy = true;
        cx.notify();
        let opened = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { workbench::inspect(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                match result {
                    Ok((inspection, model)) => {
                        if let Some(old) = s.workbench_ui.preview.take() {
                            s.retired = Some(old);
                        }
                        let scene = Arc::new(model);
                        s.workbench_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide(0., 0.))));
                        s.workbench_ui.asset_origin = None;
                        s.workbench_ui.asset_maps.clear();
                        s.workbench_ui.character_origin = None;
                        s.workbench_ui.motion = None;
                        s.workbench_ui.glb_catalog = None;
                        s.workbench_ui.parked_preview = None;
                        s.workbench_ui.inspection = Some(inspection);
                        s.workbench_ui.name = name;
                        s.workbench_ui.source = Some(opened);
                        s.workbench_ui.details = Details::Objects;
                        s.status = None;
                        s.reload_workbench_marks(cx);
                    }
                    Err(e) => {
                        s.status = Some(if s.workbench_ui.inspection.is_some() {
                            format!("{e} Previous preview unchanged.")
                        } else {
                            e
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sample_workbench_frame(&mut self, index: usize, input: &str, cx: &mut Context<Self>) {
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() {
            return;
        }
        let ui = &self.workbench_ui;
        let (Some(proof), Some(path)) = (&ui.inspection, &ui.source) else {
            return;
        };
        let Some((lo, hi)) = proof.actions.get(index).and_then(|a| a.frame_range()) else {
            self.status = Some("This clip has no supported, unambiguous armature slot.".into());
            cx.notify();
            return;
        };
        let Ok(frame) = input.trim().parse::<i32>() else {
            self.status = Some(format!(
                "Enter a whole frame from {lo} to {hi}. Previous preview unchanged."
            ));
            cx.notify();
            return;
        };
        if !(lo..=hi).contains(&frame) {
            self.status = Some(format!(
                "Frame is outside {lo}–{hi}. Previous preview unchanged."
            ));
            cx.notify();
            return;
        }
        if proof
            .sampled
            .as_ref()
            .is_some_and(|s| s.action_index == index && s.frame == frame)
        {
            self.status = None;
            cx.notify();
            return;
        }
        let path = path.clone();
        let hash = proof.source_sha256.clone();
        self.close_workbench_map();
        self.import_busy = true;
        self.status = Some(format!("Sampling frame {frame} from the inspected source…"));
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { workbench::sample_frame(&path, &hash, index, frame) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                match result {
                    Ok((inspection, model)) => {
                        let view = s
                            .workbench_ui
                            .preview
                            .as_ref()
                            .map(|p| p.read(cx).camera_view())
                            .unwrap_or_else(|| guide(0., 0.));
                        if let Some(old) = s.workbench_ui.preview.take() {
                            s.retired = Some(old);
                        }
                        let model = Arc::new(model);
                        s.workbench_ui.preview = Some(cx.new(|_| ModelSurface::new(model, view)));
                        s.workbench_ui.inspection = Some(inspection);
                        s.status = None;
                        s.reload_workbench_marks(cx);
                    }
                    Err(e) => s.status = Some(format!("{e} Previous preview unchanged.")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reset_workbench_for_project(&mut self) {
        if let Some(old) = self.workbench_ui.preview.take() {
            self.retired = Some(old);
        }
        self.close_workbench_map();
        self.workbench_ui = WorkbenchUi {
            map_running: self.workbench_ui.map_running,
            retired_map_images: std::mem::take(&mut self.workbench_ui.retired_map_images),
            ..Default::default()
        };
    }

    fn reload_workbench_marks(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.workbench_ui;
        ui.marks_root = if ui.asset_origin.is_none() {
            self.catalog_root.clone()
        } else {
            None
        };
        ui.pending = None;
        ui.marking = false;
        ui.focused_pin = None;
        ui.selected_marks.clear();
        ui.packet_task = None;
        ui.marks_issue = None;
        ui.book = None;
        if let Some(root) = ui.marks_root.as_ref() {
            match Book::load(root) {
                Ok(book) => ui.book = Some(book),
                Err(e) => ui.marks_issue = Some(e),
            }
        }
        self.sync_workbench_pins(cx);
    }

    fn sync_workbench_pins(&self, cx: &mut Context<Self>) {
        let ui = &self.workbench_ui;
        let (Some(target), Some(surface)) = (ui.target(), ui.preview.as_ref()) else {
            return;
        };
        let mut pins: Vec<_> = ui
            .book
            .as_ref()
            .map(|b| {
                b.matching(&target)
                    .map(|p| (p.anchor, ui.focused_pin == Some(p.id)))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(anchor) = ui.pending {
            pins.push((anchor, true));
        }
        surface.update(cx, |p, cx| p.set_pins(pins, cx));
    }

    fn toggle_workbench_mark(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.workbench_ui;
        if ui.book.is_none()
            || ui.marks_root != self.catalog_root
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        ui.marking = !ui.marking;
        ui.pending = None;
        ui.details = Details::Marks;
        self.status = None;
        self.entry = None;
        self.sync_workbench_pins(cx);
        cx.notify();
    }

    fn pick_workbench_mark(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let ui = &mut self.workbench_ui;
        if !ui.marking
            || ui.marks_root != self.catalog_root
            || ui.book.is_none()
            || self.entry.is_some()
            || self.import_busy
            || self.chat.busy()
        {
            return;
        }
        let Some(surface) = &ui.preview else { return };
        match surface.read(cx).pick_at(e.position) {
            Ok(Some(anchor)) => {
                ui.pending = Some(anchor);
                ui.focused_pin = None;
                ui.marks_issue = None;
                self.show_path(PathAction::WorkbenchMark, cx);
                self.sync_workbench_pins(cx);
            }
            Ok(None) => {
                // Keep the viewport geometry fixed; a top banner would move the model under the mouse.
                ui.marks_issue =
                    Some("Click a visible part of the model, not the background.".into());
            }
            Err(e) => ui.marks_issue = Some(e.into()),
        }
        cx.notify();
    }

    pub fn cancel_pending_workbench_mark(&mut self, cx: &mut Context<Self>) {
        self.workbench_ui.pending = None;
        self.workbench_ui.marks_issue = None;
        self.sync_workbench_pins(cx);
    }

    pub fn save_workbench_mark(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() {
            return;
        }
        let ui = &mut self.workbench_ui;
        let (Some(root), Some(target), Some(book), Some(anchor), Some(surface)) = (
            &ui.marks_root,
            ui.target(),
            &ui.book,
            ui.pending,
            &ui.preview,
        ) else {
            return;
        };
        if self.catalog_root.as_ref() != Some(root) || !surface.read(cx).accepts_pin(anchor) {
            return;
        }
        match book.add(root, target, anchor, text) {
            Ok(book) => {
                ui.book = Some(book);
                ui.pending = None;
                ui.marking = false;
                ui.marks_issue = None;
            }
            Err(e) => {
                ui.marks_issue = Some(e);
                self.show_path(PathAction::WorkbenchMark, cx);
                if let Some(entry) = &mut self.entry {
                    entry.value = text.to_owned();
                }
            }
        }
        self.sync_workbench_pins(cx);
        cx.notify();
    }

    fn remove_workbench_mark(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let ui = &mut self.workbench_ui;
        let (Some(root), Some(book), Some(target)) = (&ui.marks_root, &ui.book, ui.target()) else {
            return;
        };
        if self.catalog_root.as_ref() != Some(root) {
            return;
        }
        match book.remove(root, &target, id) {
            Ok(book) => {
                ui.book = Some(book);
                ui.focused_pin = None;
                ui.selected_marks.remove(&id);
                ui.marks_issue = None;
            }
            Err(e) => ui.marks_issue = Some(e),
        }
        self.sync_workbench_pins(cx);
        cx.notify();
    }

    fn handoff_workbench_marks(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Workbench
            || self.import_busy
            || self.chat.busy()
            || self.workbench_ui.motion.is_some()
        {
            return;
        }
        let ui = &self.workbench_ui;
        let (Some(project), Some(root), Some(target), Some(book), Some(proof)) = (
            &self.project,
            &ui.marks_root,
            ui.target(),
            &ui.book,
            &ui.inspection,
        ) else {
            return;
        };
        if self.catalog_root.as_ref() != Some(root) || ui.selected_marks.is_empty() {
            return;
        }
        let clip = proof
            .sampled
            .as_ref()
            .and_then(|frame| proof.actions.get(frame.action_index))
            .map(|a| a.name.clone());
        let marks: Vec<_> = book
            .matching(&target)
            .filter(|m| ui.selected_marks.contains(&m.id))
            .map(|m| crate::plan::WorkbenchEvidence {
                mark_id: m.id,
                target: target.clone(),
                source_name: ui.name.clone(),
                clip: clip.clone(),
                text: m.text.clone(),
            })
            .collect();
        if marks.len() != ui.selected_marks.len() {
            self.workbench_ui.marks_issue =
                Some("The marked pose changed. Choose the saved marks again.".into());
            cx.notify();
            return;
        }
        self.begin_workbench_task_link(project.info.id.clone(), marks, cx);
    }

    pub(crate) fn workbench_packet_target(&self) -> Option<Target> {
        let ui = &self.workbench_ui;
        (self.catalog_root.is_some() && self.catalog_root == ui.marks_root && ui.motion.is_none())
            .then(|| ui.target())
            .flatten()
    }

    pub(crate) fn prepare_workbench_task_packet(
        &mut self,
        task: crate::workbench_packet::TaskScope,
        cx: &mut Context<Self>,
    ) {
        if self.workbench_packet_target().as_ref() != Some(&task.target)
            || self
                .project
                .as_ref()
                .is_none_or(|p| p.info.id != task.project_id)
        {
            return;
        }
        self.navigate(Page::Workbench, cx);
        if self.page == Page::Workbench {
            self.workbench_ui.packet_task = Some(task);
            self.workbench_ui.details = Details::Marks;
            self.status = None;
            cx.notify();
        }
    }

    pub(crate) fn clear_workbench_packet_task(&mut self) {
        self.workbench_ui.packet_task = None;
    }

    fn choose_workbench_packet_destination(&mut self, task_only: bool, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let task = task_only
            .then(|| self.workbench_ui.packet_task.clone())
            .flatten();
        if task_only && task.is_none() {
            return;
        }
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if task_only {
                    "Choose a folder for the task packet"
                } else {
                    "Choose a folder for the Workbench review"
                }
                .into(),
            ),
        });
        let origin = self.catalog_root.clone();
        let target = self.workbench_ui.target();
        cx.spawn(async move |entity, cx| {
            let result = result.await;
            let _ = entity.update(cx, |s, cx| {
                if s.page != Page::Workbench
                    || s.import_busy
                    || s.chat.busy()
                    || s.catalog_root != origin
                    || s.workbench_ui.target() != target
                    || (task_only && s.workbench_ui.packet_task != task)
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(mut p))) if p.len() == 1 => {
                        s.export_workbench_packet(p.remove(0), task_only, cx)
                    }
                    Ok(Ok(_)) => (),
                    _ => s.show_path(
                        if task_only {
                            PathAction::WorkbenchTaskExport
                        } else {
                            PathAction::WorkbenchReviewExport
                        },
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    pub fn export_workbench_packet(
        &mut self,
        destination: PathBuf,
        task_only: bool,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Workbench || self.import_busy || self.chat.busy() {
            return;
        }
        let ui = &self.workbench_ui;
        let (Some(root), Some(target), Some(proof), Some(book), Some(surface)) = (
            &ui.marks_root,
            ui.target(),
            &ui.inspection,
            &ui.book,
            &ui.preview,
        ) else {
            return;
        };
        if self.catalog_root.as_ref() != Some(root) {
            return;
        }
        let task = task_only.then(|| ui.packet_task.clone()).flatten();
        if task_only && task.as_ref().is_none_or(|task| task.target != target) {
            return;
        }
        let marks = if task_only {
            vec![]
        } else {
            book.matching(&target).cloned().collect()
        };
        if !task_only && marks.is_empty() {
            return;
        }
        let scene = surface.read(cx).snapshot();
        let source = crate::workbench_packet::Source {
            name: ui.name.clone(),
            format: proof.source_format.clone(),
            target,
            preview_sha256: proof.preview_sha256.clone(),
            clip: proof
                .sampled
                .as_ref()
                .map(|p| proof.actions[p.action_index].name.clone()),
            driver_lists_disabled: proof.preflight.driver_lists_disabled,
            neutral_preview: proof.neutral_preview,
        };
        let root = root.clone();
        let origin = root.clone();
        self.entry = None;
        self.import_busy = true;
        self.status = Some("Rendering and verifying three views…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match task {
                Some(task) => {
                    crate::workbench_packet::export_task(&root, &destination, source, &scene, task)
                }
                None => crate::workbench_packet::export(&root, &destination, source, &scene, marks),
            }
        });
        cx.spawn(async move |e, cx| {
            let result = task.await;
            let _ = e.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() != Some(&origin) {
                    cx.notify();
                    return;
                }
                s.status = Some(match result {
                    Ok(path) => {
                        if task_only {
                            s.clear_workbench_packet_task();
                        }
                        format!(
                            "{} exported: {}",
                            if task_only {
                                "Task packet"
                            } else {
                                "Review package"
                            },
                            path.file_name().unwrap_or_default().to_string_lossy()
                        )
                    }
                    Err(e) => e,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn open_workbench_motion(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.stop_workbench_motion(cx);
        self.entry = None;
        self.workbench_ui.last = Some(path.clone());
        self.import_busy = true;
        self.status = Some("Loading the saved GLB animation clips…".into());
        cx.notify();
        let expected=path.clone();
        let task = cx.background_executor().spawn(async move {
            let catalog=Arc::new(crate::glb_animation::inspect_local(&path)?);
            let first=catalog.clip(0);
            Ok::<_,String>((catalog,first))
        });
        cx.spawn(async move |this,cx| {
            let res=task.await;
            let _=this.update(cx,|s,cx|{
                s.import_busy=false;
                if s.page!=Page::Workbench || s.workbench_ui.last.as_ref()!=Some(&expected) {
                    cx.notify();return;
                }
                match res {
                    Ok((catalog,selected)) => {
                        s.close_workbench_map();
                        if let Some(old)=s.workbench_ui.preview.take(){s.retired=Some(old);}
                        s.workbench_ui.asset_origin=None;
                        s.workbench_ui.asset_maps.clear();
                        s.workbench_ui.name=catalog.base.name.chars().filter(|c|!c.is_control()).take(120).collect();
                        s.workbench_ui.parked_preview=None;
                        s.workbench_ui.inspection=None;
                        s.workbench_ui.source=None;
                        s.workbench_ui.character_origin=None;
                        s.workbench_ui.motion=None;
                        s.workbench_ui.glb_catalog=Some(catalog.clone());
                        if let Ok(clip)=selected {
                            s.set_local_glb_clip(clip,0,cx);
                        } else {
                            let reason=selected.err().unwrap();
                            s.workbench_ui.preview=Some(cx.new(|_|ModelSurface::new(catalog.base.clone(),guide(0.,0.))));
                            s.status=Some(format!("{reason} The GLB is available at rest."));
                        }
                        s.reload_workbench_marks(cx);
                    }
                    Err(e)=>{
                        s.status=Some(if s.workbench_ui.preview.is_some(){format!("{e} Previous preview unchanged.")}else{e});
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn set_local_glb_clip(&mut self,clip:crate::glb_animation::Clip,index:usize,cx:&mut Context<Self>){
        let view=self.workbench_ui.preview.as_ref().map_or_else(||guide(0.,0.),|p|p.read(cx).camera_view());
        if let Some(old)=self.workbench_ui.preview.take(){self.retired=Some(old);}
        let clip=Arc::new(clip);
        let playback=clip.clone();
        self.workbench_ui.preview=Some(cx.new(|_|ModelSurface::new_motion(playback,view)));
        self.workbench_ui.motion=Some(Motion{clip,anchor_ms:0,start:None,token:0,prepared:None,local_clip_index:Some(index)});
        self.status=None;
    }

    fn select_saved_glb_clip(&mut self,index:usize,cx:&mut Context<Self>){
        if self.page!=Page::Workbench || self.import_busy || self.chat.busy()
            || self.workbench_ui.motion.as_ref().and_then(|m|m.local_clip_index)==Some(index) {return;}
        let Some(table)=self.workbench_ui.glb_catalog.clone() else{return;};
        if table.names.get(index).is_none(){return;}
        self.stop_workbench_motion(cx);
        self.import_busy=true;
        self.status=Some(format!("Checking saved clip {}…",index+1));
        let worker=table.clone();
        let task=cx.background_executor().spawn(async move{worker.clip(index)});
        cx.notify();
        cx.spawn(async move |this,cx|{
            let result=task.await;
            let _=this.update(cx,|s,cx|{
                s.import_busy=false;
                if s.page==Page::Workbench
                    && s.workbench_ui.glb_catalog.as_ref().is_some_and(|view|Arc::ptr_eq(view,&table)) {
                    match result{
                        Ok(clip)=>s.set_local_glb_clip(clip,index,cx),
                        Err(e)=>s.status=Some(format!("{e} Previous preview unchanged.")),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn saved_glb_clip_panel(&self,cx:&mut Context<Self>)->Option<Div>{
        let table=self.workbench_ui.glb_catalog.as_ref()?;
        if table.names.len()==1 && self.workbench_ui.motion.is_some(){return None;}
        let selected=self.workbench_ui.motion.as_ref().and_then(|m|m.local_clip_index);
        let options=table.names.iter().enumerate().fold(div().flex().flex_wrap().gap_1(),|row,(i,name)|
            row.child(button(gpui::SharedString::from(format!("glb-saved-clip-{}",i+1)),
                gpui::SharedString::from(format!("{} · {}",i+1,name)),selected==Some(i),cx,
                move |s,cx|s.select_saved_glb_clip(i,cx))));
        Some(div().flex().flex_col().gap_1().child(small(self.language.text("Saved GLB clips", "Сохранённые клипы GLB"))).child(options))
    }

    fn play_inspected_clip(&mut self, index: usize, cx: &mut Context<Self>) {
        self.play_workbench_selection(ClipSelection::Inspected(index), cx);
    }

    fn play_workbench_selection(&mut self, selection: ClipSelection, cx: &mut Context<Self>) {
        if self.page != Page::Workbench
            || self.import_busy
            || self.chat.busy()
            || self.workbench_ui.motion.is_some()
            || self.entry.is_some()
        {
            return;
        }
        let ui = &self.workbench_ui;
        let (Some(proof), Some(path), Some(surface)) = (&ui.inspection, &ui.source, &ui.preview)
        else {
            return;
        };
        let request = match selection {
            ClipSelection::Inspected(index) => proof.motion_request(index),
            ClipSelection::FbxStack(ids) => proof.fbx_stack_request(ids),
        };
        let Some(request) = request else {
            return;
        };
        let path = path.clone();
        let worker_path = path.clone();
        let worker_request = request.clone();
        let project = self.catalog_root.clone();
        let origin = surface.clone();
        let action = match selection {
            ClipSelection::Inspected(index) => proof.actions[index].name.as_str(),
            ClipSelection::FbxStack(_) => request.title(),
        }
        .to_owned();
        self.close_workbench_map();
        self.import_busy = true;
        self.status = Some(format!("Preparing a temporary playback copy of {action}…"));
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { workbench::prepare_motion(&worker_path, &worker_request) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                if s.page != Page::Workbench
                    || s.catalog_root != project
                    || s.workbench_ui.preview.as_ref() != Some(&origin)
                    || s.workbench_ui.source.as_deref() != Some(path.as_path())
                    || !s.workbench_ui.inspection.as_ref().is_some_and(|i| {
                        i.source_sha256 == request.source_hash()
                            && match selection {
                                ClipSelection::Inspected(_) => true,
                                ClipSelection::FbxStack(ids) => {
                                    i.fbx_choices.iter().any(|c| c.ids() == ids)
                                }
                            }
                    })
                {
                    s.status = None;
                    cx.notify();
                    return;
                }
                let res = res.and_then(|prepared| {
                    request.check_dispatch(&path)?;
                    Ok(prepared)
                });
                match res {
                    Ok((proof, clip)) => {
                        let v = origin.read(cx).camera_view();
                        let clip = Arc::new(clip);
                        let model = clip.clone();
                        s.retired = Some(origin.clone());
                        s.workbench_ui.parked_preview = s.workbench_ui.preview.take();
                        s.workbench_ui.preview =
                            Some(cx.new(|_| ModelSurface::new_motion(model, v)));
                        s.workbench_ui.motion = Some(Motion {
                            clip,
                            anchor_ms: 0,
                            start: None,
                            token: 0,
                            local_clip_index:None,
                            prepared: Some(proof),
                        });
                        s.status = None;
                        // Starting this clip was the explicit button action.
                        s.toggle_workbench_motion(cx);
                    }
                    Err(e) => s.status = Some(format!("{e} Previous preview unchanged.")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn return_from_inspected_clip(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.workbench_ui.parked_preview.is_none() {
            return;
        }
        self.stop_workbench_motion(cx);
        if let Some(old) = self.workbench_ui.preview.take() {
            self.retired = Some(old);
        }
        self.workbench_ui.preview = self.workbench_ui.parked_preview.take();
        self.workbench_ui.motion = None;
        self.status = None;
        cx.notify();
    }

    fn stop_workbench_motion(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.workbench_ui;
        if let (Some(m), Some(surface)) = (&mut ui.motion, &ui.preview) {
            if m.start.take().is_some() {
                m.token = m.token.wrapping_add(1);
                m.anchor_ms = surface.read(cx).presented_time_ms();
                surface.update(cx, |p, cx| p.set_motion(m.anchor_ms, false, cx));
            }
        }
    }

    fn toggle_workbench_motion(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if self
            .workbench_ui
            .motion
            .as_ref()
            .is_some_and(|m| m.start.is_some())
        {
            self.stop_workbench_motion(cx);
            cx.notify();
            return;
        }
        let ui = &mut self.workbench_ui;
        let (Some(m), Some(surface)) = (&mut ui.motion, &ui.preview) else {
            return;
        };
        if m.anchor_ms >= m.clip.length_ms {
            m.anchor_ms = 0;
        }
        m.start = Some(std::time::Instant::now());
        m.token = m.token.wrapping_add(1);
        let token = m.token;
        let surface_id=surface.entity_id();
        surface.update(cx, |p, cx| p.set_motion(m.anchor_ms, true, cx));
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                timer.timer(std::time::Duration::from_millis(50)).await;
                let active = this.update(cx, |s, cx| {
                    let ui = &mut s.workbench_ui;
                    let (Some(m), Some(surface)) = (&mut ui.motion, &ui.preview) else {
                        return false;
                    };
                    if m.token != token || surface.entity_id()!=surface_id {
                        return false;
                    }
                    if s.page != Page::Workbench || surface.read(cx).motion_error() {
                        s.stop_workbench_motion(cx);
                        cx.notify();
                        return false;
                    }
                    let Some(start) = m.start else { return false };
                    let t = (m.anchor_ms as u128 + start.elapsed().as_millis())
                        .min(m.clip.length_ms as u128) as u32;
                    let active = t < m.clip.length_ms;
                    if !active {
                        m.start = None;
                        m.anchor_ms = t;
                    }
                    surface.update(cx, |p, cx| p.set_motion(t, active, cx));
                    if !active {
                        cx.notify();
                    }
                    active
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn seek_workbench_motion(&mut self, delta: i32, reset: bool, cx: &mut Context<Self>) {
        self.stop_workbench_motion(cx);
        if let (Some(m), Some(surface)) =
            (&mut self.workbench_ui.motion, &self.workbench_ui.preview)
        {
            m.anchor_ms = if reset {
                0
            } else {
                (m.anchor_ms as i64 + i64::from(delta)).clamp(0, i64::from(m.clip.length_ms)) as u32
            };
            surface.update(cx, |p, cx| p.set_motion(m.anchor_ms, false, cx));
        }
        cx.notify();
    }

    fn workbench_motion_panel(
        &self,
        m: &Motion,
        surface: Entity<ModelSurface>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mut views = div().flex().flex_wrap().gap_1();
        for (id, label, yaw, pitch) in [
            ("motion-front", t("Front", "Спереди"), 0., 0.),
            ("motion-side", t("Side", "Сбоку"), std::f32::consts::FRAC_PI_2, 0.),
            ("motion-back", t("Back", "Сзади"), std::f32::consts::PI, 0.),
            ("motion-orbit", t("Oblique", "Под углом"), 0.48, 0.15),
        ] {
            views = views.child(button(id, label, false, cx, move |s, cx| {
                if let (Some(surface), Some(m)) = (&s.workbench_ui.preview, &s.workbench_ui.motion)
                {
                    let mut view = guide(yaw, pitch);
                    view.frame = Some(m.clip.bounds);
                    surface.update(cx, |p, cx| p.set_view(view, false, cx));
                }
            }));
        }
        let playing = m.start.is_some();
        let controls = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(button(
                "motion-toggle",
                if playing { t("Pause", "Пауза") } else { t("Play", "Пуск") },
                true,
                cx,
                |s, cx| s.toggle_workbench_motion(cx),
            ))
            .child(button("motion-rewind", t("Reset", "В начало"), false, cx, |s, cx| {
                s.seek_workbench_motion(0, true, cx)
            }))
            .child(button("motion-prev", t("−0.25 s", "−0,25 с"), false, cx, |s, cx| {
                s.seek_workbench_motion(-250, false, cx)
            }))
            .child(button("motion-next", t("+0.25 s", "+0,25 с"), false, cx, |s, cx| {
                s.seek_workbench_motion(250, false, cx)
            }))
            .children(m.prepared.is_some().then(|| {
                button(
                    if m.prepared
                        .as_ref()
                        .is_some_and(workbench::MotionProof::is_fbx)
                    {
                        "motion-return-fbx"
                    } else {
                        "motion-return-blend"
                    },
                    t("Back to inspection", "К просмотру модели"),
                    false,
                    cx,
                    |s, cx| s.return_from_inspected_clip(cx),
                )
            }));
        let choice = m
            .prepared
            .as_ref()
            .and_then(workbench::MotionProof::fbx_choice);
        let mut source_details = if let Some(proof) = &m.prepared {
            format!(
                "Frames {}–{} at {} fps · {} SHA-256 {}",
                proof.frame_range.0,
                proof.frame_range.1,
                proof.fps,
                if proof.is_fbx() { "FBX" } else { "BLEND" },
                &proof.source_sha256[..12]
            )
        } else {
            format!(
                "Read-only playback · SHA-256 {} · BLEND frame marks are separate",
                &m.clip.source_sha256[..12]
            )
        };
        if let Some(c) = choice {
            source_details.push_str(&format!(" · Stack #{:x}", c.ids().0));
        }
        panel()
            .p_2()
            .gap_2()
            .flex_1()
            .min_h_0()
            .child(title(choice.map_or(m.clip.name.as_str(), |c| c.caption.as_str()).to_owned()))
            .child(small(format!(
                "{} · {} {} · {} {} · {}",
                self.workbench_ui.name, m.clip.base.bones, t("bones", "костей"),
                m.clip.base.triangles, t("triangles", "треуг."),
                match m.prepared.as_ref() {
                    Some(p) if p.is_fbx() => t("FBX clip preview", "Просмотр клипа FBX"),
                    Some(_) => t("BLEND clip preview", "Просмотр клипа BLEND"),
                    None => t("GLB motion", "Анимация GLB"),
                }
            )))
            .children(self.saved_glb_clip_panel(cx))
            .child(controls)
            .child(views)
            .child(div().flex_1().min_h_0().child(surface))
            .child(small(source_details))
            .children(m.prepared.as_ref().and_then(|b| {
                if b.preserve_volume_approx && b.driver_lists_disabled>0 {
                    Some(small("Linear skinning approximates Preserve Volume; driver-based correctives are disabled. Sample a frame to inspect its evaluated geometry."))
                } else if b.preserve_volume_approx {
                    Some(small(if b.is_fbx() {
                        "Linear skinning approximates Preserve Volume in this preview."
                    } else {
                        "Linear skinning approximates Preserve Volume; sample a frame for evaluated geometry."
                    }))
                } else if b.driver_lists_disabled>0 {
                    Some(small("Driver-based correctives are disabled in this preview."))
                } else {None}
            }))
    }

    pub fn workbench_page(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let ui = &self.workbench_ui;
        let heading = panel()
            .p_3()
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(title(t("3D Workbench", "3D-мастерская")))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(ui.character_origin.as_ref().map(|_| {
                                button("return-character-textures",t("Back to Texture repair", "К исправлению текстур"),true,cx,
                                    |s,cx|s.return_character_workbench(cx))
                            }))
                            .children(ui.asset_origin.as_ref().map(|_| {
                                button(
                                    "return-asset-review",
                                    t("Back to Asset Review", "К просмотру ассета"),
                                    true,
                                    cx,
                                    |s, cx| s.return_asset_workbench(cx),
                                )
                            }))
                            .child(button("workbench-open", t("Open model", "Открыть модель"), true, cx, |s, cx| {
                                s.choose_workbench_source(cx)
                            }))
                            .child(button(
                                "workbench-open-path",
                                t("Open path", "Открыть по пути"),
                                false,
                                cx,
                                |s, cx| {
                                    if !s.import_busy {
                                        s.show_path(PathAction::WorkbenchSource, cx);
                                    }
                                },
                            ))
                            .children(ui.last.is_some().then(|| {
                                button("workbench-retry", t("Reinspect", "Проверить заново"), false, cx, |s, cx| {
                                    if let Some(p) = s.workbench_ui.last.clone() {
                                        s.inspect_workbench_source(p, cx);
                                    }
                                })
                            })),
                    ),
            )
            .children(ui.asset_origin.as_ref().map(|o| {
                let digest = o.request.digest.clone();
                let binding = format!(
                    "{} · {} · {} · SHA-256 {}",
                    o.title,
                    match o.request.slot {
                        crate::workspace::Slot::Current => t("Current", "Текущая"),
                        _ => t("Candidate", "На проверке"),
                    },
                    o.request.asset,
                    &digest[..12]
                );
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(small(binding))
                    .child(button(
                        "copy-asset-digest",
                        t("Copy revision SHA-256", "Копировать SHA-256 версии"),
                        false,
                        cx,
                        move |_, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(digest.clone()))
                        },
                    ))
                    .children((self.can_copy_asset(o) && !self.import_busy).then(|| {
                        button(
                            "asset-blend-working-copy",
                            t("Create Blender working copy", "Создать рабочую копию для Blender"),
                            false,
                            cx,
                            |s, cx| s.choose_asset_copy_folder(cx),
                        )
                    }))
                    .children((self.can_copy_asset(o) && !self.import_busy).then(|| {
                        button(
                            "asset-blend-geometry-audit",
                            t("Audit saved geometry edit", "Проверить сохранённую правку геометрии"),
                            false,
                            cx,
                            |s, cx| {
                                if s.entry.is_none() && !s.chat.busy() {
                                    s.show_path(PathAction::WorkbenchGeometryObject, cx);
                                }
                            },
                        )
                    }))
                    .children(
                        (!self.import_busy
                            && self.can_copy_asset(o)
                            && ui
                                .geometry_result
                                .as_ref()
                                .is_some_and(|(bound, _)| Arc::ptr_eq(bound, o)))
                        .then(|| {
                            button(
                                "asset-blend-geometry-submit",
                                t("Submit audited geometry edit", "Отправить проверенную геометрию"),
                                false,
                                cx,
                                |s, cx| s.submit_workbench_geometry_candidate(cx),
                            )
                        }),
                    )
            }))
            .child(small(if ui.character_origin.is_some() {
                t("Read-only · Exact Character BLEND · Packed maps", "Только просмотр · BLEND персонажа · Встроенные карты")
            } else if ui.asset_origin.is_some() {
                t("Read-only · Exact managed asset GLB · Static preview", "Только просмотр · GLB ассета · Статичный вид")
            } else if let Some(proof) = ui.motion.as_ref().and_then(|m| m.prepared.as_ref()) {
                if proof.is_fbx() {
                    t("Read-only · Temporary FBX clip · Original and review slots untouched", "Только просмотр · Временный FBX-клип · Исходник и версии не меняются")
                } else {
                    t("Read-only · Temporary BLEND clip · Original and review slots untouched", "Только просмотр · Временный BLEND-клип · Исходник и версии не меняются")
                }
            } else if ui.motion.is_some() {
                t("Read-only · Local GLB motion · Original and review slots untouched", "Только просмотр · Локальная анимация GLB · Исходник и версии не меняются")
            } else if ui
                .inspection
                .as_ref()
                .is_some_and(|p| p.source_format == "obj")
            {
                t("Read-only · Native OBJ geometry · Original and review slots untouched", "Только просмотр · Геометрия OBJ · Исходник и версии не меняются")
            } else {
                t("Read-only · Static inspection · Original and review slots untouched", "Только просмотр · Статичный режим · Исходник и версии не меняются")
            }));
        let outer = div().flex().flex_col().size_full().gap_2().child(heading);
        if let (Some(m), Some(surface)) = (&ui.motion, &ui.preview) {
            return outer.child(self.workbench_motion_panel(m, surface.clone(), cx));
        }
        if ui.glb_catalog.is_some() && let Some(surface)=&ui.preview {
            return outer.child(panel().p_2().gap_2().flex_1().min_h_0()
                .child(title(t("GLB at rest", "GLB в исходной позе"))).children(self.saved_glb_clip_panel(cx))
                .child(div().flex_1().min_h_0().child(surface.clone())));
        }
        let (Some(proof), Some(surface)) = (&ui.inspection, &ui.preview) else {
            return outer.child(panel().p_3().gap_2().child(title(t("No model inspected", "Модель не открыта")))
                .child(small(t("Open a packed BLEND saved by Blender 5.0–5.3 or a binary FBX with no textures or embedded PNG/JPEG maps. OBJ is geometry only. To play motion, use an animated GLB or an eligible BLEND or FBX clip. Linked files are never loaded.", "Открой BLEND из Blender 5.0–5.3 с упакованными ресурсами или бинарный FBX без текстур либо со встроенными PNG/JPEG. В OBJ доступна только геометрия. Для просмотра движения открой анимированный GLB или поддерживаемый клип BLEND/FBX. Внешние связанные файлы не загружаются."))));
        };
        let mut views = div().flex().flex_wrap().gap_1();
        for (id, name, yaw, pitch) in [
            ("front", t("Front", "Спереди"), 0., 0.),
            ("left", t("Left", "Слева"), -std::f32::consts::FRAC_PI_2, 0.),
            ("right", t("Right", "Справа"), std::f32::consts::FRAC_PI_2, 0.),
            ("back", t("Back", "Сзади"), std::f32::consts::PI, 0.),
            ("oblique", t("Oblique", "Под углом"), 0.48, 0.15),
        ] {
            views = views.child(button(id, name, false, cx, move |s, cx| {
                if let Some(surface) = &s.workbench_ui.preview {
                    surface.update(cx, |p, cx| p.set_view(guide(yaw, pitch), false, cx));
                }
            }));
        }
        if ui.marks_root.is_some() && ui.book.is_some() {
            views = views.child(button(
                "mark-surface",
                if ui.marking {
                    t("Cancel mark", "Отменить отметку")
                } else {
                    t("Mark defect", "Отметить дефект")
                },
                ui.marking,
                cx,
                |s, cx| s.toggle_workbench_mark(cx),
            ));
        }
        let mut pose_tools = div().flex().flex_wrap().gap_1();
        if let Some(sample) = &proof.sampled {
            let idx = sample.action_index;
            let frame = sample.frame;
            if let Some((lo, hi)) = proof.actions[idx].frame_range() {
                if frame > lo {
                    pose_tools = pose_tools.child(button(
                        "frame-prev",
                        t("−1 frame", "−1 кадр"),
                        false,
                        cx,
                        move |s, cx| {
                            s.sample_workbench_frame(idx, &(frame - 1).to_string(), cx);
                        },
                    ));
                }
                if frame < hi {
                    pose_tools = pose_tools.child(button(
                        "frame-next",
                        t("+1 frame", "+1 кадр"),
                        false,
                        cx,
                        move |s, cx| {
                            s.sample_workbench_frame(idx, &(frame + 1).to_string(), cx);
                        },
                    ));
                }
            }
            pose_tools =
                pose_tools.child(button("return-rest", t("Rest pose", "Исходная поза"), false, cx, |s, cx| {
                    if let Some(path) = s.workbench_ui.source.clone() {
                        s.inspect_workbench_source(path, cx);
                    }
                }));
        }
        let pose_label = proof
            .sampled
            .as_ref()
            .map(|sample| {
                format!(
                    "{} {} · {}",
                    t("Frame", "Кадр"), sample.frame, proof.actions[sample.action_index].name
                )
            })
            .unwrap_or_else(|| t("rest pose", "исходная поза").into());
        let model_panel = panel().p_2().gap_2().flex_1().min_w_0().min_h_0()
            .child(div().min_w_0().overflow_hidden().child(title(ui.name.clone())))
            .child(small(if self.language == crate::locale::Language::Ru {
                format!("Меши: {} · Треугольники: {} · {pose_label}",
                    proof.visible_meshes, proof.triangles)
            } else {
                format!("{} visible meshes · {} triangles · {pose_label}",
                    proof.visible_meshes, proof.triangles)
            }))
            .children(proof.neutral_preview.then(|| small("Neutral preview: this renderer cannot sample the model’s additional UV set. The Materials inspector still reads the original packed bindings.")))
            .child(views)
            .children(proof.sampled.is_some().then_some(pose_tools))
            .children((proof.sampled.is_some() && proof.preflight.driver_lists_disabled > 0).then(|| small("Drivers are disabled. Driver-based pose correctives are not included.")))
            .child(div().relative().overflow_hidden().flex_1().min_h_0().child(surface.clone())
                .children(self.review_reference_layer())
                .on_mouse_down(MouseButton::Left, cx.listener(|s,e,_w,cx| s.pick_workbench_mark(e,cx))))
            .child(small(if proof.source_format=="obj" {
                t("OBJ coordinates are unchanged: viewer +Y up, +Z front. Units are unspecified. External materials are not loaded.", "Координаты OBJ не меняются: +Y вверх, +Z вперёд. Единицы не заданы. Внешние материалы не загружаются.")
            } else {
                t("Preview uses glTF materials and visible evaluated geometry. Blender-specific shaders can look different.", "В просмотре используются материалы glTF и видимая геометрия. Шейдеры Blender могут выглядеть иначе.")
            }));

        let viewer = ui
            .map_view
            .as_ref()
            .filter(|view| {
                ui.details == Details::Materials
                    && !self.import_busy
                    && self.map_source_matches(&view.selection)
                    && ui.target().as_ref() == Some(&view.selection.target)
            })
            .map(|view| self.workbench_map_panel(view, cx))
            .unwrap_or(model_panel);
        let target = ui.target();
        let marks: Vec<_> = ui
            .book
            .as_ref()
            .zip(target.as_ref())
            .map(|(book, target)| book.matching(target).collect())
            .unwrap_or_default();
        let mut tabs = div().flex().flex_wrap().gap_1();
        for (mode, caption) in [
            (Details::Objects, format!("{} {}", t("Objects", "Объекты"), proof.object_count)),
            (
                Details::Materials,
                format!("{} {}", t("Materials", "Материалы"), proof.material_count),
            ),
            (Details::Bones, format!("{} {}", t("Bones", "Кости"), proof.bone_count)),
            (Details::Actions, format!("{} {}", t("Actions", "Анимации"), proof.action_count)),
            (Details::Marks, format!("{} {}", t("Marks", "Отметки"), marks.len())),
        ] {
            let id = match mode {
                Details::Objects => "objects",
                Details::Materials => "materials",
                Details::Bones => "bones",
                Details::Actions => "actions",
                Details::Marks => "marks",
            };
            tabs = tabs.child(button(id, caption, ui.details == mode, cx, move |s, cx| {
                if mode != Details::Materials {
                    s.close_workbench_map();
                }
                s.workbench_ui.details = mode;
                cx.notify();
            }));
        }
        let mut rows = div()
            .id("workbench-inspection-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        let row = |name: String, detail: String| {
            div()
                .p_2()
                .flex_shrink_0()
                .bg(rgb(0x171717))
                .min_w_0()
                .overflow_hidden()
                .child(div().min_w_0().overflow_hidden().child(name))
                .child(div().min_w_0().overflow_hidden().child(small(detail)))
        };
        let total = match ui.details {
            Details::Objects => {
                for o in &proof.objects {
                    let facts = if o.triangles > 0 {
                        format!("{} · {} {}", o.kind, o.triangles, t("preview triangles", "треуг."))
                    } else {
                        o.kind.clone()
                    };
                    rows = rows.child(row(o.name.clone(), facts));
                }
                proof.object_count
            }
            Details::Materials => {
                if proof.source_format == "blend" {
                    rows = rows.child(small("Direct packed connections on visible preview faces. This does not diagnose a visual defect."));
                }
                if ui.asset_origin.is_some() {
                    rows = rows.child(small(
                        "Embedded material channels declared by the exact GLB.",
                    ));
                }
                for (i, m) in proof.materials.iter().enumerate() {
                    let facts = if m.images.is_empty() {
                        if proof.source_format == "obj" {
                            "Declared name only; no MTL file loaded".into()
                        } else {
                            "No direct image nodes".into()
                        }
                    } else if proof.source_format == "blend" {
                        format!("{} image node reference(s)", m.images.len())
                    } else {
                        m.images.join(", ")
                    };
                    let mut entry = row(m.name.clone(), facts);
                    if let Some(note) = &m.binding_note {
                        entry = entry.child(small(note.clone()));
                    }
                    for (j, b) in m.bindings.iter().enumerate() {
                        let channel = match b.channel {
                            workbench::MapRole::BaseColor => "Base Color",
                            workbench::MapRole::Normal => "Tangent Normal",
                        };
                        let verdict = match b.status {
                            workbench::MapStatus::None => "None",
                            workbench::MapStatus::Unsupported => "Unsupported",
                            workbench::MapStatus::Ambiguous => "Ambiguous UV",
                            workbench::MapStatus::Mismatch => "Mismatch",
                            workbench::MapStatus::Verified => "Verified per mesh",
                        };
                        let mut info = div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_1()
                            .child(small(format!("{channel} · {verdict}")))
                            .child(small(b.note.clone()));
                        if let (Some(node), Some(image)) = (&b.node, &b.image) {
                            info = info.child(small(format!("{node} → {image}")));
                        }
                        if let (Some(w), Some(h), Some(color), Some(sha)) =
                            (b.width, b.height, &b.color_space, &b.payload_sha256)
                        {
                            let full = sha.clone();
                            info = info
                                .child(small(format!("{w}×{h} · {color} · SHA-256 {}", &sha[..12])))
                                .child(button(
                                    ("packed-map-sha", i * 2 + j),
                                    t("Copy map SHA-256", "Копировать SHA-256 карты"),
                                    false,
                                    cx,
                                    move |_, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            full.clone(),
                                        ))
                                    },
                                ));
                        }
                        if !self.import_busy
                            && !self.chat.busy()
                            && workbench::MapRequest::from_inspection(proof, i, j).is_some()
                        {
                            info = info.child(button(
                                ("open-packed-map", i * 2 + j),
                                t("View packed map", "Открыть встроенную карту"),
                                false,
                                cx,
                                move |s, cx| s.select_workbench_map(i, j, cx),
                            ));
                        }
                        for uv in &b.uv {
                            let sample = uv.sampling.as_deref().unwrap_or("unresolved");
                            let facts = if b.channel == workbench::MapRole::Normal {
                                format!(
                                    "{}: sampling {sample} / tangent {}",
                                    uv.mesh,
                                    uv.tangent.as_deref().unwrap_or("unresolved")
                                )
                            } else {
                                format!("{}: sampling {sample}", uv.mesh)
                            };
                            info = info.child(small(facts));
                        }
                        if b.mesh_count > b.uv.len() {
                            info = info.child(small(format!(
                                "Showing {} of {} used meshes",
                                b.uv.len(),
                                b.mesh_count
                            )));
                        }
                        entry = entry.child(info);
                    }
                    for (map_index, map) in ui
                        .asset_maps
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| row.material_index == i)
                    {
                        entry = entry.child(button(
                            ("inspect-asset-map", map_index),
                            format!("View {}", map.request.channel_label()),
                            false,
                            cx,
                            move |s, cx| s.show_managed_map(map_index, cx),
                        ));
                    }
                    rows = rows.child(entry);
                }
                proof.material_count
            }
            Details::Bones => {
                for b in &proof.bones {
                    rows = rows.child(row(
                        b.name.clone(),
                        format!("{} · {}", b.rig, b.parent.as_deref().unwrap_or("root")),
                    ));
                }
                proof.bone_count
            }
            Details::Actions if !proof.fbx_choices.is_empty() => {
                rows = rows.child(small(
                    "Choose a verified FBX clip. The original is not edited.",
                ));
                for choice in &proof.fbx_choices {
                    let (stack, layer) = choice.ids();
                    let (lo, hi) = choice.frame_range();
                    let mut entry = row(
                        choice.caption.clone(),
                        format!("Frames {lo}–{hi} · Stack #{stack:x}"),
                    );
                    if !self.import_busy && !self.chat.busy() {
                        entry = entry.child(div().flex().flex_wrap().gap_1().child(button(
                            gpui::SharedString::from(format!("play-fbx-stack-{stack}-{layer}")),
                            t("Play clip", "Воспроизвести клип"),
                            false,
                            cx,
                            move |s, cx| {
                                s.play_workbench_selection(
                                    ClipSelection::FbxStack((stack, layer)),
                                    cx,
                                )
                            },
                        )));
                    }
                    rows = rows.child(entry);
                }
                proof.action_count
            }
            Details::Actions => {
                rows = rows.child(small(match proof.source_format.as_str() {
                    "blend" => "Sample an exact frame or play an eligible single-rig clip.",
                    "fbx" if proof.actions.iter().any(|a| a.playable) => {
                        "Play the verified FBX clip without editing the original."
                    }
                    "fbx" => {
                        "Inventory only. These FBX clips do not match the verified single-rig playback profile."
                    }
                    "obj" => "OBJ polygon files do not contain rig animation.",
                    _ => "Source action inventory only.",
                }));
                for (i, a) in proof.actions.iter().enumerate() {
                    let facts = if let Some((rig, (lo, hi))) = proof.playback_range(i) {
                        format!("Frames {lo}–{hi} · {rig}")
                    } else {
                        format!("Frames {:.1}–{:.1} · inventory only", a.first, a.last)
                    };
                    let selected = proof
                        .sampled
                        .as_ref()
                        .is_some_and(|sample| sample.action_index == i);
                    let mut controls = div().flex().flex_wrap().gap_1();
                    if proof.source_format == "blend"
                        && a.sample_rig.is_some()
                        && !self.import_busy
                        && !self.chat.busy()
                    {
                        controls = controls.child(button(
                            ("sample-frame", i),
                            t("Sample frame", "Показать кадр"),
                            selected,
                            cx,
                            move |s, cx| s.show_path(PathAction::WorkbenchFrame(i), cx),
                        ));
                    }
                    if a.playable && !self.import_busy && !self.chat.busy() {
                        controls = controls.child(button(
                            (
                                if proof.source_format == "fbx" {
                                    "play-fbx-clip"
                                } else {
                                    "play-blend-clip"
                                },
                                i,
                            ),
                            t("Play clip", "Воспроизвести клип"),
                            false,
                            cx,
                            move |s, cx| s.play_inspected_clip(i, cx),
                        ));
                    }
                    rows = rows.child(row(a.name.clone(), facts).child(controls));
                }
                proof.action_count
            }
            Details::Marks => {
                let info = if ui.asset_origin.is_some() {
                    "This managed asset view is read-only. Asset-linked marks are not enabled here."
                } else if ui.marks_root.is_none() {
                    t("Open a project to save marks.", "Открой проект, чтобы сохранять отметки.")
                } else if ui.marking {
                    "Click the surface to place a mark. Hidden surfaces cannot be selected."
                } else {
                    t("Marks are local to this exact source and pose.", "Отметки относятся только к этой модели и позе.")
                };
                rows = rows.child(small(info));
                if let Some(issue) = &ui.marks_issue {
                    rows = rows.child(small(issue.clone()));
                }
                if let Some(task) = &ui.packet_task {
                    rows = rows.child(panel().p_2().gap_1()
                        .child(title(format!("Task #{}", task.task_id)))
                        .child(small(task.task_name.clone()))
                        .child(small("Only marks linked to this task and pose. No model is included or sent."))
                        .children((!self.import_busy && !self.chat.busy()).then(|| {
                            div().flex().flex_wrap().gap_1()
                                .child(button("export-task-packet", "Export task packet", true, cx,
                                    |s, cx| s.choose_workbench_packet_destination(true, cx)))
                                .child(button("export-task-path", "Task folder path", false, cx,
                                    |s, cx| s.show_path(PathAction::WorkbenchTaskExport, cx)))
                                .child(button("cancel-task-packet", "Cancel", false, cx, |s, cx| {
                                    s.clear_workbench_packet_task();
                                    cx.notify();
                                }))
                        })));
                }
                if !marks.is_empty() && !self.import_busy && !self.chat.busy() {
                    rows = rows.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(button(
                                "export-mark-packet",
                                "Export review",
                                true,
                                cx,
                                |s, cx| {
                                    s.choose_workbench_packet_destination(false, cx);
                                },
                            ))
                            .child(button(
                                "export-mark-path",
                                "Folder path",
                                false,
                                cx,
                                |s, cx| {
                                    s.show_path(PathAction::WorkbenchReviewExport, cx);
                                },
                            )),
                    );
                }
                if !ui.selected_marks.is_empty() && !self.import_busy && !self.chat.busy() {
                    rows = rows.child(button(
                        "handoff-workbench-marks",
                        format!("Attach {} to task…", ui.selected_marks.len()),
                        true,
                        cx,
                        |s, cx| s.handoff_workbench_marks(cx),
                    ));
                }
                for m in &marks {
                    let id = m.id;
                    let coord = m.anchor.world;
                    rows = rows.child(
                        row(
                            m.text.clone(),
                            format!(
                                "Surface · {:.3}, {:.3}, {:.3}",
                                coord[0], coord[1], coord[2]
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .child(button(
                                    ("focus-mark", id),
                                    "Highlight",
                                    ui.focused_pin == Some(id),
                                    cx,
                                    move |s, cx| {
                                        s.workbench_ui.focused_pin = Some(id);
                                        s.sync_workbench_pins(cx);
                                        cx.notify();
                                    },
                                ))
                                .child(button(
                                    ("select-mark-for-task", id),
                                    if ui.selected_marks.contains(&id) {
                                        "Selected"
                                    } else {
                                        "Select for task"
                                    },
                                    ui.selected_marks.contains(&id),
                                    cx,
                                    move |s, cx| {
                                        let selected = &mut s.workbench_ui.selected_marks;
                                        if !selected.remove(&id) {
                                            selected.insert(id);
                                        }
                                        cx.notify();
                                    },
                                ))
                                .child(button(
                                    ("remove-mark", id),
                                    "Remove",
                                    false,
                                    cx,
                                    move |s, cx| s.remove_workbench_mark(id, cx),
                                )),
                        ),
                    );
                }
                marks.len()
            }
        };
        if total == 0 {
            rows = rows.child(small(t("None in the inspected source.", "В этой модели ничего нет.")));
        }
        if total > 512 {
            rows = rows.child(small(format!(
                "Showing the first 512 of {total} source records."
            )));
        }
        let inspector = panel()
            .p_2()
            .gap_2()
            .w(px(288.))
            .min_h_0()
            .flex_shrink_0()
            .child(title(t("Source inspector", "Инспектор модели")))
            .children(self.review_reference_controls(cx))
            .child(small(if ui.asset_origin.is_some() {
                format!("Managed GLB · SHA-256 {}", &proof.source_sha256[..12])
            } else if proof.source_format == "obj" {
                format!("Wavefront OBJ · SHA-256 {}", &proof.source_sha256[..12])
            } else {
                format!(
                    "Blender {} · SHA-256 {}",
                    proof.blender_version,
                    &proof.source_sha256[..12]
                )
            }))
            .child(small(if ui.asset_origin.is_some() {
                format!("{} embedded images", proof.preflight.packed_file_images)
            } else if let Some(obj) = &proof.obj {
                if self.language == crate::locale::Language::Ru {
                    format!("Вершины: {} · UV: {} · Нормали: {} · Ссылки MTL пропущены: {}",
                        obj.source_vertices, obj.source_uvs, obj.source_normals, obj.library_records_ignored)
                } else {
                    format!(
                        "{} positions · {} UVs · {} normals · {} ignored MTL links",
                        obj.source_vertices, obj.source_uvs, obj.source_normals, obj.library_records_ignored
                    )
                }
            } else if proof.source_format == "fbx" {
                format!(
                    "FBX {} · {} embedded images",
                    proof.preflight.source_version, proof.preflight.packed_file_images
                )
            } else {
                format!(
                    "{} packed image files · {} driver lists disabled",
                    proof.preflight.packed_file_images, proof.preflight.driver_lists_disabled
                )
            }))
            .child(tabs)
            .child(rows);
        outer.child(
            div()
                .flex()
                .gap_2()
                .flex_1()
                .min_h_0()
                .child(viewer)
                .child(inspector),
        )
    }
}
fn guide(yaw: f32, pitch: f32) -> raster::View {
    raster::View {
        yaw,
        pitch,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
