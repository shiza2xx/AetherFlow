#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
mod ansi;
mod locale;
mod asset_job_queries;
mod asset_jobs;
mod asset_layout;
mod asset_layout_ui;
mod asset_set_ui;
mod asset_sets;
mod asset_studio_jobs;
mod asset_studio_ui;
mod asset_ui;
mod asset_version_compare;
mod assets_catalog;
mod character_ui;
mod characters;
mod chat;
mod chat_history;
mod codex_bridge;
mod codex_test_binding;
mod gallery;
mod gallery_ui;
mod glb;
mod glb_animation;
mod layout_glb;
mod mesh;
mod model_surface;
mod model_parts;
mod motion;
mod notebook;
mod notebook_ui;
mod obj_preview;
mod plan;
mod plan_ui;
mod production;
mod production_ui;
mod project_mcp;
mod project_ui;
mod projects;
mod prop_batch_ui;
mod prop_batches;
mod prop_return_map;
mod raster;
mod review_archive_ui;
mod review_reference_overlay;
mod review_mcp;
mod unity_report;
mod unity_ui;
#[cfg(any(windows, test))]
mod native_update_manifest;
#[cfg(windows)]
mod native_update_windows;
#[cfg(windows)]
mod native_update_ui;
mod ui_context_live;
mod viewer_capture;
mod viewer_capture_request;
mod viewer_capture_ui;
mod viewer_inspect;
mod workbench;
mod workbench_asset;
mod workbench_asset_notes;
mod workbench_brush;
mod workbench_map_notes;
mod workbench_marks;
mod workbench_markup_export;
mod workbench_packet;
mod workbench_ui;
mod workspace;

use gpui::{
    App, Application, Bounds, Context, Div, Entity, ExternalPaths, FocusHandle, FontWeight,
    MouseButton, PathBuilder, PathPromptOptions, Pixels, Point, ScrollDelta, SharedString, Window,
    WindowBounds, WindowOptions, canvas, div, point, prelude::*, px, relative, rgb, rgba, size,
};
use mesh::{Camera, Mesh};
use std::{borrow::Cow, cell::Cell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};
use workspace::{Review, Slot};

const BG: u32 = 0x090909;
const PANEL: u32 = 0x111111;
const LINE: u32 = 0x434343;
const WHITE: u32 = 0xececec;
const MUTED: u32 = 0xa5a5a5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Dashboard,
    Projects,
    Characters,
    Production,
    Assets,
    References,
    Notebook,
    Tasks,
    Unity,
    Settings,
    Workbench,
    Review,
}
impl Page {
    fn label(self, language: locale::Language) -> &'static str {
        language.text(self.title(), match self {
            Self::Dashboard => "Главная", Self::Projects => "Проекты",
            Self::Characters => "Персонажи", Self::Production => "Этапы работы",
            Self::Assets => "Ассеты", Self::References => "Галерея",
            Self::Notebook => "Заметки", Self::Tasks => "План",
            Self::Unity => "Отчёты Unity", Self::Settings => "Настройки",
            Self::Review => "Просмотр модели", Self::Workbench => "3D-мастерская",
        })
    }
    fn pinned(self) -> bool {
        matches!(self, Self::Dashboard | Self::Settings)
    }
    fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Studio Dashboard",
            Self::Projects => "Projects",
            Self::Characters => "Characters",
            Self::Production => "Production route",
            Self::Assets => "Assets",
            Self::References => "Gallery",
            Self::Notebook => "Notebook",
            Self::Tasks => "Planner",
            Self::Unity => "Unity Activity",
            Self::Settings => "Settings",
            Self::Review => "Model Review",
            Self::Workbench => "3D Workbench",
        }
    }
}
#[derive(Clone, Copy)]
struct BrowserTabDrag(Page, &'static str);

impl Render for BrowserTabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p_2().bg(rgb(0x292929)).border_1().border_color(rgb(WHITE))
            .text_color(rgb(WHITE)).text_size(px(12.)).child(self.1)
    }
}

fn reorder_workspace_tab(open: &mut Vec<Page>, from: Page, to: Page) -> bool {
    if from == to || from.pinned() || to.pinned() { return false; }
    let Some(source) = open.iter().position(|page| *page == from) else { return false; };
    let Some(target) = open.iter().position(|page| *page == to) else { return false; };
    open.remove(source);
    open.insert(target, from);
    true
}

#[cfg(test)]
mod browser_tab_tests {
    use super::{Page, reorder_workspace_tab};

    #[test]
    fn drag_tabs_in_either_direction_without_reopening_a_page() {
        use Page::*;
        let mut tabs = vec![Characters, Assets, Tasks];
        assert!(reorder_workspace_tab(&mut tabs, Characters, Tasks));
        assert!(tabs == [Assets, Tasks, Characters]);
        assert!(reorder_workspace_tab(&mut tabs, Characters, Assets));
        assert!(tabs == [Characters, Assets, Tasks]);
    }

    #[test]
    fn pinned_missing_and_self_drops_leave_tab_order_alone() {
        use Page::*;
        let mut tabs = vec![Characters, Assets];
        for (a, b) in [(Dashboard, Characters), (Assets, Settings), (Tasks, Assets), (Assets, Assets)] {
            assert!(!reorder_workspace_tab(&mut tabs, a, b));
        }
        assert!(tabs == [Characters, Assets]);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Review,
    Codex,
    Tools,
}
enum Imported {
    Obj(Mesh),
    Glb(Box<glb::Scene>, Review, Slot),
}
enum Decision {
    Accept,
    Keep,
    Restore,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathAction {
    Open,
    Export,
    NewCharacter,
    AssetBatchPaths,
    AssetBatchName(usize),
    AssetJobTitle,
    AssetJobGoal,
    AssetJobExport,
    AssetFbxExport,
    AssetJobReturn,
    AssetStudioSource,
    AssetStudioNewSource,
    AssetStudioNewText(bool),
    PropBatchName,
    PropBatchExport,
    PropBatchScan,
    NewAssetSet,
    AssetSetExport,
    AssetLayoutTransform(u32),
    AssetLayoutExport,
    AssetSceneGlbExport,
    WorkbenchSource,
    WorkbenchFrame(usize),
    WorkbenchMark,
    WorkbenchMapNote,
    WorkbenchMarkupExport(bool),
    WorkbenchTextureIssue,
    WorkbenchTextureRequest,
    WorkbenchAssetBlendCopy,
    WorkbenchTextureCopyAudit,
    WorkbenchGeometryObject,
    WorkbenchGeometryCopyAudit,
    WorkbenchReviewExport,
    WorkbenchTaskExport,
    Reference,
    ProductionInput(production::Slot),
    ProductionHandoff,
    ProductionGroups(bool),
    ProductionFit,
    ProductionAssemblyEvidence,
    ProductionRigReturn,
    ProductionRigEvidence,
    ProductionTexture(usize),
    ProductionTextureEvidence,
    CharacterWorkbenchCopy,
    CharacterWorkbenchSubmit,
    ProductionWeightsEvidence,
    ProductionFinalExport,
    RecoverFinalBundle,
    ProductionFinalFbx,
    ProductionFinalObj,
    NewProject,
    OpenProject,
    ProjectHome,
    BackupProject,
    RestoreProject,
}
struct PathEntry {
    action: PathAction,
    value: String,
}

struct Studio {
    page: Page,
    open_tabs: Vec<Page>,
    language: locale::Language,
    camera: Camera,
    tab: Tab,
    model: Arc<Mesh>,
    is_demo: bool,
    wire: bool,
    angle: f32,
    waves: Entity<ansi::Waves>,
    animate: bool,
    motion: motion::Motion,
    status: Option<String>,
    glb: Option<Arc<glb::Scene>>,
    surface: Option<Entity<model_surface::ModelSurface>>,
    pitch: f32,
    zoom: f32,
    pan: glam::Vec2,
    look: raster::Look,
    drag: Option<Point<Pixels>>,
    import_busy: bool,
    retired: Option<Entity<model_surface::ModelSurface>>,
    entry: Option<PathEntry>,
    entry_focus: FocusHandle,
    workspace: Option<PathBuf>,
    review_state: Review,
    archive_ui: review_archive_ui::Ui,
    review_reference_overlay: review_reference_overlay::Ui,
    viewport_capture: viewer_capture_ui::Ui,
    capture_page_settled: Rc<Cell<bool>>,
    asset_comparison: asset_version_compare::Ui,
    scene_part: Option<model_parts::Selection>,
    scene_part_page: Option<(model_parts::Owner,usize)>,
    slot: Option<Slot>,
    compare_frame: Option<(glam::Vec3, glam::Vec3)>,
    cache: Vec<(String, Arc<glb::Scene>)>,
    chat: chat::Chat,
    #[cfg(windows)]
    native_updates: native_update_ui::State,
    #[cfg(windows)]
    updates_only: bool,
    mcp_status: Option<String>,
    project_library: Option<projects::Library>,
    project_listing: Option<projects::Listing>,
    project: Option<projects::Project>,
    project_note: Option<String>,
    live_ui_context: ui_context_live::State,
    planner: plan_ui::PlannerUi,
    unity_ui: unity_ui::UnityUi,
    notebook: notebook_ui::NotebookUi,
    gallery: gallery_ui::GalleryUi,

    catalog_root: Option<PathBuf>,
    catalog: characters::Catalog,
    catalog_reviews: characters::ReviewIndex,
    char_search: String,
    character_archive: character_ui::CharacterArchive,
    final_copies: character_ui::FinalCopies,
    char_search_focus: FocusHandle,
    ref_selected: usize,
    workflow_open: bool,
    production_ui: production_ui::ProductionUi,
    assets: assets_catalog::Catalog,
    asset_reviews: assets_catalog::ReviewIndex,
    asset_search: String,
    asset_search_focus: FocusHandle,
    asset_filter: Option<assets_catalog::Kind>,
    asset_workflow_open: bool,
    asset_details_open: bool,
    asset_reference_index: usize,
    asset_studio_ui: asset_studio_ui::Ui,
    shared_mapping_verify: Option<std::sync::Arc<()>>,
    image_prompt_batch_verify: Option<std::sync::Arc<()>>,
    #[cfg(test)]
    production_session_fixture: Option<(
        production::production_session::Store,
        codex_bridge::production_metadata::Adapter,
    )>,
    asset_job_open: bool,
    asset_job_index: usize,
    asset_job_draft: Option<asset_ui::PropDraft>,
    asset_job_operation: Option<asset_ui::PropOperation>,
    prop_batch_ui: prop_batch_ui::Ui,
    asset_batch_queue: Vec<assets_catalog::PendingAsset>,
    asset_batch_filter: Option<String>,
    sets_ui: asset_set_ui::SetsUi,
    layout_ui: asset_layout_ui::LayoutUi,
    workbench_ui: workbench_ui::WorkbenchUi,
}
impl Studio {
    fn new(
        path: Option<PathBuf>,
        direct: Option<(Page, Tab)>,
        workspace: Option<PathBuf>,
        backend: codex_bridge::Backend,
        animate: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let catalog_root = workspace.clone();
        let (catalog, catalog_error) = match catalog_root.as_deref().map(characters::Catalog::open)
        {
            Some(Ok(c)) => (c, None),
            Some(Err(e)) => (Default::default(), Some(e)),
            None => (Default::default(), None),
        };
        let (assets, asset_error) = match catalog_root.as_deref().map(assets_catalog::Catalog::open)
        {
            Some(Ok(catalog)) => (catalog, None),
            Some(Err(e)) => (Default::default(), Some(e)),
            None => (Default::default(), None),
        };
        let asset_reviews = catalog_root
            .as_deref()
            .map(|root| assets.summaries(root))
            .unwrap_or_default();
        let catalog_error = catalog_error.or(asset_error);
        let resume_character = path.is_none() && catalog.active.is_some();
        let workspace = if resume_character {
            catalog_root
                .as_ref()
                .and_then(|r| catalog.selected().map(|ch| ch.path(r)))
                .or(workspace)
        } else {
            workspace
        };
        let catalog_reviews = catalog_root
            .as_deref()
            .map(|r| characters::summaries(&catalog, r))
            .unwrap_or_default();
        let (review_state, status) = match workspace.as_deref().map(Review::open) {
            Some(Ok(state)) => (state, catalog_error),
            Some(Err(e)) => (Review::default(), Some(e)),
            None => (Review::default(), catalog_error),
        };
        let is_demo = path.is_none() && review_state.current.is_none();
        let (page, tab) = direct.unwrap_or((
            if resume_character {
                Page::Characters
            } else if is_demo {
                Page::Dashboard
            } else {
                Page::Review
            },
            Tab::Review,
        ));
        let mut this = Self {
            page,
            open_tabs: Vec::new(),
            language: Default::default(),
            camera: Camera::Orbit,
            tab,
            model: Arc::new(mesh::demo_arch()),
            is_demo: true,
            wire: false,
            angle: 0.35,
            waves: cx.new(|cx| {
                let mut waves = ansi::Waves::new(cx);
                waves.set_moving(animate, cx);
                waves
            }),
            animate,
            motion: motion::Motion::default(),
            status,
            glb: None,
            surface: None,
            pitch: 0.06,
            zoom: 1.,
            pan: glam::Vec2::ZERO,
            look: raster::Look::Material,
            drag: None,
            import_busy: false,
            archive_ui: Default::default(),
            review_reference_overlay: Default::default(),
            viewport_capture: Default::default(),
            capture_page_settled: Default::default(),
            asset_comparison: Default::default(),
            scene_part: None,
            scene_part_page: None,
            retired: None,
            entry: None,
            entry_focus: cx.focus_handle(),
            workspace,
            review_state,
            slot: None,
            compare_frame: None,
            cache: Vec::new(),
            chat: chat::Chat::new(backend, cx),
            #[cfg(windows)]
            native_updates: Default::default(),
            #[cfg(windows)]
            updates_only: false,
            mcp_status: None,
            project_library: None,
            project_listing: None,
            project: None,
            project_note: None,
            live_ui_context: Default::default(),
            planner: Default::default(),
            unity_ui: Default::default(),
            notebook: Default::default(),
            gallery: Default::default(),

            catalog_root,
            catalog,
            catalog_reviews,
            char_search: String::new(),
            character_archive: Default::default(),
            final_copies: Default::default(),
            char_search_focus: cx.focus_handle(),
            ref_selected: 0,
            workflow_open: false,
            production_ui: Default::default(),
            assets,
            asset_reviews,
            asset_search: String::new(),
            asset_search_focus: cx.focus_handle(),
            asset_filter: None,
            asset_workflow_open: false,
            asset_details_open: true,
            asset_reference_index: 0,
            asset_studio_ui: Default::default(),
            shared_mapping_verify: None,
            image_prompt_batch_verify: None,
            #[cfg(test)]
            production_session_fixture: None,
            asset_job_open: false,
            asset_job_index: usize::MAX,
            asset_job_draft: None,
            asset_job_operation: None,
            prop_batch_ui: Default::default(),
            asset_batch_queue: Vec::new(),
            asset_batch_filter: None,
            sets_ui: Default::default(),
            layout_ui: Default::default(),
            workbench_ui: Default::default(),
        };
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                worker.timer(Duration::from_millis(850)).await;
                let query = this.update(cx, |studio, _| {
                    if studio.import_busy || studio.chat.busy() {
                        None
                    } else {
                        studio.workspace.clone().map(|root| {
                            (
                                root,
                                studio.review_state.clone(),
                                studio.asset_comparison.proof(),
                                studio.viewport_request_probe(),
                            )
                        })
                    }
                });
                let Ok(Some((root, expected, comparison, capture_request))) = query else {
                    if query.is_err() {
                        break;
                    }
                    continue;
                };
                let scope = root.clone();
                let (read, changed_comparison, capture_request) = worker
                    .spawn(async move {
                        let stale = comparison.filter(|proof| proof.recheck().is_err());
                        (Review::open(&root), stale, capture_request.map(|probe| probe.run()))
                    })
                    .await;
                let changed = read.ok().filter(|rev| rev != &expected);
                if (changed.is_some() || changed_comparison.is_some() || capture_request.is_some())
                    && this
                        .update(cx, |studio, cx| {
                            if let Some(proof) = changed_comparison
                                && studio.asset_comparison.retire_changed(&proof)
                            {
                                studio.adjust(cx);
                            }
                            if let Some(revision) = changed
                                && !studio.import_busy
                                && !studio.chat.busy()
                                && studio.review_state == expected
                                && studio.workspace.as_ref() == Some(&scope)
                            {
                                studio.consume_workspace_update(revision, cx);
                            }
                            if let Some(result) = capture_request {
                                studio.apply_viewport_request_probe(result, cx);
                            }
                        })
                        .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        if let Some(path) = path {
            this.load_path(path, cx);
        } else if page == Page::Review && this.review_state.current.is_some() && tab == Tab::Review
        {
            this.select(Slot::Current, cx);
        }
        this
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.viewport_capture.retire();
        let origin = (self.page, self.workspace.clone());
        let glb_only = self.in_asset_scope() || self.in_character_scope();
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if glb_only {
                    "Open model (.glb)"
                } else {
                    "Open model (.glb or .obj)"
                }
                .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let result = response.await;
            let _ = entity.update(cx, |s, cx| {
                if (s.page, &s.workspace) != (origin.0, &origin.1) {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            s.load_path(path, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => s.show_path(PathAction::Open, cx),
                }
            });
        })
        .detach();
    }

    fn show_path(&mut self, action: PathAction, cx: &mut Context<Self>) {
        self.viewport_capture.retire();
        self.production_ui.cancel_character_editor_open();
        self.capture_depth_path(action);
        if action != PathAction::ProductionFit {
            self.cancel_head_fit_draft(cx);
        }
        self.entry = Some(PathEntry {
            action,
            value: String::new(),
        });
        self.status = None;
        cx.notify();
    }

    fn load_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        self.entry = None;
        if (self.in_character_scope() || self.in_asset_scope()) && extension != "glb" {
            self.status = Some("This card accepts self-contained GLB files.".into());
            cx.notify();
            return;
        }
        if !matches!(extension.as_str(), "glb" | "obj") {
            self.status = Some("Choose a local .glb or .obj model.".into());
            cx.notify();
            return;
        }
        if extension == "glb" && self.review_state.candidate.is_some() {
            self.status =
                Some("Accept the pending candidate or keep Current before opening another.".into());
            self.page = Page::Review;
            cx.notify();
            return;
        }
        self.import_busy = true;
        self.status = Some("Reading model and textures…".into());
        cx.notify();
        let root = self.workspace.clone();
        let state = self.review_state.clone();
        let reuse = self.glb.clone();
        let worker = cx.background_executor().spawn(async move {
            if extension == "glb" {
                let root = root.ok_or(
                    "No default review workspace. Start with --workspace and a writable folder.",
                )?;
                let mut scene = glb::load_reusing(&path, reuse.as_deref())?;
                let (state, slot) = state.stage(&root, &scene.name, &scene.bytes)?;
                if let Some(rev) = state.get(slot) {
                    scene.name = rev.name.clone();
                }
                Ok(Imported::Glb(Box::new(scene), state, slot))
            } else {
                mesh::load_obj(&path).map(Imported::Obj)
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = worker.await;
            let _ = entity.update(cx, move |s, cx| {
                s.import_busy = false;
                match result {
                    Ok(Imported::Glb(scene, state, slot)) => {
                        s.review_state = state;
                        if s.in_character_scope() {
                            s.set_character_stage(characters::Stage::Review, cx);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.show_revision(slot, scene, cx);
                    }
                    Ok(Imported::Obj(obj)) => {
                        s.retired = s.surface.take();
                        s.glb = None;
                        s.slot = None;
                        s.remember_mcp_selection();
                        s.model = Arc::new(obj);
                        s.is_demo = false;
                        s.page = Page::Review;
                        s.camera = Camera::Front;
                        s.status = None;
                    }
                    Err(e) => s.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_revision(&mut self, slot: Slot, model: Arc<glb::Scene>, cx: &mut Context<Self>) {
        self.viewport_capture.retire();
        self.asset_comparison.clear();
        if self.compare_frame.is_none() {
            self.camera = Camera::Front;
            self.compare_frame = Some((model.min, model.max));
        }
        if let Some(rev) = self.review_state.get(slot) {
            self.cache.retain(|(id, _)| id != rev.id());
            self.cache.push((rev.id().to_owned(), model.clone()));
            while self.cache.len() > 2
                || (self.cache.len() > 1 && Self::cache_size(&self.cache) > 2 * 1024 * 1024 * 1024)
            {
                self.cache.remove(0);
            }
        }
        self.slot = Some(slot);
        self.sync_catalog_summaries();
        if slot == Slot::Current {
            self.save_card_preview(model.clone(), cx);
        }
        self.remember_mcp_selection();
        self.is_demo = false;
        self.page = Page::Review;
        self.tab = Tab::Review;
        self.status = None;
        self.drag = None;
        if let Some(old) = self.surface.take() {
            self.retired = Some(old);
        }
        self.glb = Some(model.clone());
        let view = self.view();
        let character = self.in_character_scope();
        let settled = self.capture_page_settled.clone();
        self.surface = Some(cx.new(|_| {
            if character {
                model_surface::ModelSurface::new_character_capture(model, view, settled)
            } else {
                model_surface::ModelSurface::new(model, view)
            }
        }));
        cx.notify();
    }

    fn cache_size(cache: &[(String, Arc<glb::Scene>)]) -> usize {
        let mut unique = std::collections::HashSet::new();
        cache
            .iter()
            .map(|(_, m)| {
                m.bytes.len()
                    + m.images
                        .iter()
                        .filter(|im| unique.insert(Arc::as_ptr(im)))
                        .map(|im| im.as_raw().len())
                        .sum::<usize>()
            })
            .sum()
    }

    fn select(&mut self, slot: Slot, cx: &mut Context<Self>) {
        if self.asset_comparison.clear() {
            self.adjust(cx);
        }
        if self.import_busy || self.slot == Some(slot) {
            return;
        }
        let Some(rev) = self.review_state.get(slot).cloned() else {
            return;
        };
        self.viewport_capture.retire();
        if let Some((_, cached)) = self.cache.iter().find(|(id, _)| id == rev.id()) {
            self.show_revision(slot, cached.clone(), cx);
            return;
        }
        let Some(root) = self.workspace.clone() else {
            return;
        };
        self.import_busy = true;
        self.status = Some("Opening saved revision…".into());
        cx.notify();
        let reuse = self.glb.clone();
        let task = cx.background_executor().spawn(async move {
            let mut scene = glb::load_reusing(&rev.path(&root), reuse.as_deref())?;
            if !rev.verify_data(&scene.bytes) {
                return Err("Saved revision does not match the stored GLB.".into());
            }
            scene.name = rev.name;
            Ok(Arc::new(scene))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                match result {
                    Ok(scene) => s.show_revision(slot, scene, cx),
                    Err(e) => {
                        s.status = Some(e);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn decide(&mut self, decision: Decision, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.asset_comparison.active()
            || match decision {
                Decision::Accept | Decision::Keep => self.slot != Some(Slot::Candidate),
                Decision::Restore => {
                    self.slot != Some(Slot::Previous) || self.review_state.candidate.is_some()
                }
            }
        {
            return;
        }
        let Some(root) = self.workspace.clone() else {
            return;
        };
        let state = self.review_state.clone();
        self.import_busy = true;
        self.status = Some("Saving review decision…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = match decision {
                Decision::Accept => state.accept(&root),
                Decision::Keep => state.keep(&root),
                Decision::Restore => state.restore(&root),
            };
            (decision, result)
        });
        cx.spawn(async move |entity, cx| {
            let (decision, res) = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                match res {
                    Ok(state) => {
                        s.review_state = state;
                        s.sync_catalog_summaries();
                        s.status = None;
                        match decision {
                            Decision::Accept | Decision::Restore => {
                                s.slot = Some(Slot::Current);
                                s.remember_mcp_selection();
                                s.approve_current_scope(cx);
                                if let Some(model) = s.glb.clone() {
                                    s.save_card_preview(model, cx);
                                }
                            }
                            Decision::Keep => {
                                // The rejected GLB is still in storage, but no longer an active preview.
                                s.slot = None;
                                if let Some(old) = s.surface.take() {
                                    s.retired = Some(old);
                                }
                                s.glb = None;
                                s.select(Slot::Current, cx);
                            }
                        }
                    }
                    Err(e) => s.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        if self.slot == Some(Slot::Current) {
            self.export_current(cx);
        }
    }

    fn export_current(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if !self.can_export_current() {
            self.status = Some(if self.in_asset_scope() {
                "Approve Current in Model Review and resolve any pending candidate before exporting."
            } else {
                "Export unlocks after References, Model and Review are complete."
            }.into());
            cx.notify();
            return;
        }
        let (Some(folder), Some(current)) =
            (self.workspace.clone(), self.review_state.current.clone())
        else {
            self.status = Some("Import a Current GLB before exporting.".into());
            cx.notify();
            return;
        };
        let stem = std::path::Path::new(&current.name)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let response = cx.prompt_for_new_path(&folder, Some(&format!("{stem}-copy.glb")));
        let id = current.id().to_owned();
        cx.spawn(async move |this, cx| {
            let res = response.await;
            let _ = this.update(cx, |s, cx| {
                if s.workspace.as_ref() != Some(&folder)
                    || s.review_state.current.as_ref().map(|r| r.id()) != Some(id.as_str())
                {
                    return;
                }
                match res {
                    Ok(Ok(Some(path))) => s.write_current_copy(path, cx),
                    Ok(Ok(None)) => {}
                    _ => s.show_path(PathAction::Export, cx),
                }
            });
        })
        .detach();
    }

    fn write_current_copy(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if !self.can_export_current() {
            self.status = Some(if self.in_asset_scope() {
                "Approve Current in Model Review and resolve any pending candidate before exporting."
            } else {
                "Export unlocks after References, Model and Review are complete."
            }.into());
            cx.notify();
            return;
        }
        let (Some(root), Some(current)) =
            (self.workspace.clone(), self.review_state.current.clone())
        else {
            return;
        };
        let record = if self.in_character_scope() {
            self.catalog_root
                .clone()
                .zip(self.catalog.active.clone())
                .map(|(root, id)| (root, id, self.catalog.clone()))
        } else {
            None
        };
        let asset_record = if self.in_asset_scope() {
            self.catalog_root.clone().zip(self.assets.active.clone())
        } else {
            None
        };
        let model = self
            .glb
            .clone()
            .filter(|_| self.slot == Some(Slot::Current));
        self.entry = None;
        self.import_busy = true;
        self.status = Some("Writing GLB copy…".into());
        cx.notify();
        let review = self.review_state.clone();
        let task = cx.background_executor().spawn(async move {
            let char_lease = if let Some((base, id, catalog)) = &record {
                let locked = review.lock(&root)?;
                let saved = characters::Catalog::open(base)?;
                if saved.get(id) != catalog.get(id)
                    || !saved.get(id).is_some_and(|card| card.export_ready(&review))
                {
                    return Err("The Character or its approval changed. Reopen Current and try again.".into());
                }
                Some(locked)
            } else {
                None
            };
            let latest = Review::open(&root)?;
            if latest.current.as_ref().map(|r| r.id()) != Some(current.id())
                || ((record.is_some() || asset_record.is_some()) && latest.candidate.is_some())
            {
                return Err(
                    "The review changed before export. Reopen Current and try again.".into(),
                );
            }
            if let Some((base, id)) = &asset_record
                && !assets_catalog::Catalog::open(base)?
                    .get(id)
                    .is_some_and(|asset| asset.path(base) == root && asset.export_ready(&latest))
            {
                return Err("The asset is not approved for export.".into());
            }
            let bytes = if let Some(model) = model {
                model.bytes.clone()
            } else {
                use std::io::Read;
                const LIMIT: u64 = 384 * 1024 * 1024;
                let file = std::fs::File::open(current.path(&root))
                    .map_err(|e| format!("Cannot open Current GLB: {e}"))?;
                if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                    return Err("Current is not a regular GLB.".into());
                }
                let mut bytes = Vec::new();
                file.take(LIMIT + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| format!("Cannot read Current GLB: {e}"))?;
                if bytes.len() as u64 > LIMIT {
                    return Err("Saved GLB exceeds 384 MiB.".into());
                }
                Arc::new(bytes)
            };
            if !current.verify_data(&bytes) {
                return Err("Saved GLB does not match Current.".into());
            }
            glb::export_copy(&bytes, &path)?;
            drop(char_lease);
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let saved =
                record.map(|(base, id, cat)| cat.mark_export(&base, &id, current.id(), &name));
            Ok::<_, String>((name, saved))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = Some(match result {
                    Ok((name, Some(Err(e)))) => {
                        format!("Exported: {name}. Could not save progress: {e}")
                    }
                    Ok((name, saved)) => {
                        if let Some(Ok(catalog)) = saved {
                            s.catalog = catalog;
                        }
                        format!("Exported: {name}")
                    }
                    Err(e) => e,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn view(&self) -> raster::View {
        let (yaw, pitch) = self.camera.angles(self.angle, self.pitch);
        raster::View {
            yaw,
            pitch,
            zoom: self.zoom,
            pan: self.pan,
            look: self.look,
            frame: self.compare_frame,
        }
    }

    fn adjust(&self, cx: &mut Context<Self>) {
        self.live_ui_context.changed_view();
        if let Some(surface) = self.asset_comparison.surface() {
            let view = raster::View {
                look: raster::Look::Material,
                ..self.view()
            };
            surface.update(cx, |s, cx| s.set_view(view, self.drag.is_some(), cx));
        } else if let Some(surface) = &self.surface {
            surface.update(cx, |s, cx| s.set_view(self.view(), self.drag.is_some(), cx));
        }
        cx.notify();
    }

    fn path_entry(&self, cx: &mut Context<Self>) -> Option<Div> {
        let entry = self.entry.as_ref()?;
        let t = |en, ru| self.language.text(en, ru);
        let label = match entry.action {
            PathAction::Open => "Open local model",
            PathAction::Export => "Export GLB copy",
            PathAction::NewCharacter => "New character",
            PathAction::AssetBatchPaths => "Queue model paths",
            PathAction::AssetBatchName(_) => "Rename queued asset",
            PathAction::AssetJobTitle => "Manual prop job · Name",
            PathAction::AssetJobGoal => "Manual prop job · Goal",
            PathAction::AssetJobExport => "Choose manual prop handoff folder",
            PathAction::AssetFbxExport => "Choose asset FBX package destination folder",
            PathAction::AssetJobReturn => "Return a local GLB to this prop job",
            PathAction::AssetStudioSource | PathAction::AssetStudioNewSource => t(
                "Choose an Asset Studio reference image",
                "Выбрать референс для Студии ассетов",
            ),
            PathAction::AssetStudioNewText(false) => {
                t("New Asset Studio job · Name", "Новая задача · Название")
            }
            PathAction::AssetStudioNewText(true) => {
                t("New Asset Studio job · Target", "Новая задача · Цель")
            }
            PathAction::PropBatchName => "New manual prop batch",
            PathAction::PropBatchExport => "Choose prop batch destination folder",
            PathAction::PropBatchScan => "Choose the returned prop batch folder",
            PathAction::NewAssetSet => "New asset set",
            PathAction::AssetSetExport => "Choose asset set export folder",
            PathAction::AssetLayoutTransform(_) => "Edit placement transform",
            PathAction::AssetLayoutExport => "Choose layout package destination folder",
            PathAction::AssetSceneGlbExport => "Choose combined GLB destination folder",
            PathAction::WorkbenchSource => "Open BLEND, FBX, OBJ or animated GLB",
            PathAction::WorkbenchFrame(_) => "Sample animation frame",
            PathAction::WorkbenchMark => "Describe this surface defect",
            PathAction::WorkbenchMapNote => "Describe this texture defect",
            PathAction::WorkbenchMarkupExport(false) => {
                "Choose selected texture markup export folder"
            }
            PathAction::WorkbenchMarkupExport(true) => "Choose full texture markup export folder",
            PathAction::WorkbenchTextureIssue => "Describe the texture defect",
            PathAction::WorkbenchTextureRequest => "Choose texture request output folder",
            PathAction::WorkbenchAssetBlendCopy => "Choose Blender working copy folder",
            PathAction::WorkbenchTextureCopyAudit | PathAction::WorkbenchGeometryCopyAudit => {
                "Choose saved working copy folder to audit"
            }
            PathAction::WorkbenchGeometryObject => "Geometry audit: exact Blender mesh object name",
            PathAction::WorkbenchReviewExport => "Choose review package destination folder",
            PathAction::WorkbenchTaskExport => "Choose task packet destination folder",
            PathAction::Reference => "Add reference image",
            PathAction::ProductionInput(_) => "Import production input",
            PathAction::ProductionHandoff => "Choose Tripo handoff folder",
            PathAction::ProductionGroups(true) => "Choose component inventory export folder",
            PathAction::ProductionGroups(false) => "Import component assignments.json",
            PathAction::ProductionFit => "Head placement · Blender axes",
            PathAction::ProductionAssemblyEvidence => "Choose assembly evidence destination folder",
            PathAction::ProductionRigReturn => "Import rigged FBX",
            PathAction::ProductionRigEvidence => "Choose rig evidence destination folder",
            PathAction::ProductionTexture(_) => "Replace the selected texture with a PNG",
            PathAction::ProductionTextureEvidence => "Choose texture evidence destination folder",
            PathAction::CharacterWorkbenchCopy => "Choose where to save the editable BLEND copy",
            PathAction::CharacterWorkbenchSubmit => "Choose the saved Character-Workbench folder",
            PathAction::ProductionWeightsEvidence => "Choose weight evidence destination folder",
            PathAction::ProductionFinalExport => "Choose final package destination folder",
            PathAction::RecoverFinalBundle => "Choose a delivery folder",
            PathAction::ProductionFinalFbx => "Choose separate FBX package destination folder",
            PathAction::ProductionFinalObj => "Choose static OBJ package destination folder",
            PathAction::NewProject => self.language.text("New project", "Новый проект"),
            PathAction::OpenProject => self.language.text("Open native project folder", "Открыть папку проекта AetherFlow"),
            PathAction::ProjectHome => self.language.text("Change projects folder", "Сменить папку проектов"),
            PathAction::BackupProject => self.language.text("Choose backup destination folder", "Выбрать папку резервной копии"),
            PathAction::RestoreProject => self.language.text("Restore a copy from a backup folder", "Восстановить проект из резервной копии"),
        };
        let is_name = matches!(
            entry.action,
            PathAction::NewCharacter
                | PathAction::NewProject
                | PathAction::AssetBatchName(_)
                | PathAction::AssetJobTitle
                | PathAction::AssetStudioNewText(false)
                | PathAction::PropBatchName
                | PathAction::NewAssetSet
        );
        let fit = entry.action == PathAction::ProductionFit;
        let is_frame = matches!(entry.action, PathAction::WorkbenchFrame(_));
        let is_mark = matches!(
            entry.action,
            PathAction::WorkbenchMark | PathAction::WorkbenchMapNote
        );
        let is_texture_issue = entry.action == PathAction::WorkbenchTextureIssue;
        let is_geometry_object = entry.action == PathAction::WorkbenchGeometryObject;
        let is_project_folder = matches!(
            entry.action,
            PathAction::OpenProject
                | PathAction::ProjectHome
                | PathAction::BackupProject
                | PathAction::RestoreProject
        );
        let is_texture_folder = matches!(
            entry.action,
            PathAction::WorkbenchMarkupExport(_)
                | PathAction::WorkbenchTextureRequest
                | PathAction::WorkbenchTextureCopyAudit
        );
        let is_asset_copy_folder = entry.action == PathAction::WorkbenchAssetBlendCopy;
        let is_folder = is_project_folder
            || is_texture_folder
            || is_asset_copy_folder
            || entry.action == PathAction::WorkbenchGeometryCopyAudit;
        Some(
            panel()
                .p_3()
                .gap_2()
                .child(title(label))
                .child(small(if is_name {
                    t("Enter a name. Enter confirms; Esc cancels.", "Введи название. Enter подтверждает, Esc отменяет.")
                } else if entry.action == PathAction::AssetStudioNewText(true) {
                    t(
                        "Enter the target brief or paste several lines. Enter confirms; Esc cancels.",
                        "Опиши цель или вставь несколько строк. Enter подтверждает, Esc отменяет.",
                    )
                } else if entry.action == PathAction::AssetJobGoal {
                    "Describe the expected prop or change. Enter saves the pinned job; Esc cancels."
                } else if entry.action == PathAction::AssetJobReturn {
                    "Choose the response to this exact job. The filename is not used to match it. Return creates a Candidate only."
                } else if is_texture_issue {
                    "Describe what is wrong in the masked regions (up to 2,000 characters). Enter continues to the folder; nothing is sent."
                } else if is_geometry_object {
                    "Enter the exact Blender object name, not the mesh data name. Only saved vertex position changes are checked."
                } else if is_mark {
                    "Enter a short, single-line note. Enter saves; Esc cancels."
                } else if is_frame {
                    "Enter a whole frame number from the selected clip. Enter confirms; Esc cancels."
                } else if entry.action == PathAction::AssetBatchPaths {
                    "Paste one absolute GLB, binary FBX, OBJ or ZIP path per line. Enter adds them to the queue."
                } else if matches!(entry.action, PathAction::AssetLayoutTransform(_)) {
                    "Enter X Y Z (metres), Rx Ry Rz (degrees), scale; rotation Y × X × Z. Example: -2 0 1 0 90 0 1."
                } else if fit {
                    "Enter X Y Z (scene units), rotation X Y Z (degrees), and scale. Example: 0 0 -0.02 0 0 5 1. Each candidate starts from the original assembly."
                } else if is_folder
                    || matches!(
                        entry.action,
                        PathAction::PropBatchScan | PathAction::PropBatchExport | PathAction::AssetFbxExport | PathAction::AssetJobExport | PathAction::ProductionHandoff | PathAction::ProductionGroups(true) | PathAction::ProductionAssemblyEvidence | PathAction::ProductionRigEvidence | PathAction::ProductionTextureEvidence | PathAction::CharacterWorkbenchCopy | PathAction::CharacterWorkbenchSubmit | PathAction::ProductionWeightsEvidence | PathAction::ProductionFinalExport | PathAction::RecoverFinalBundle | PathAction::ProductionFinalFbx | PathAction::ProductionFinalObj | PathAction::AssetSetExport | PathAction::AssetLayoutExport | PathAction::AssetSceneGlbExport | PathAction::WorkbenchReviewExport | PathAction::WorkbenchTaskExport
                    )
                {
                    t("Paste an absolute folder path. Enter confirms; Esc cancels.", "Вставь полный путь к папке. Enter подтверждает, Esc отменяет.")
                } else {
                    t("Paste a full file path. Enter confirms; Esc cancels.", "Вставь полный путь к файлу. Enter подтверждает, Esc отменяет.")
                }))
                .children(self.asset_job_brief_hint(entry.action))
                .child(
                    div()
                        .id("path-entry")
                        .track_focus(&self.entry_focus)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, _| w.focus(&s.entry_focus)),
                        )
                        .px_2()
                        .py_1()
                        .border_1()
                        .border_color(rgb(0xbababa))
                        .overflow_hidden()
                        .child(if entry.value.is_empty() {
                            if is_name {
                                t("Name…", "Название…").to_string()
                            } else if entry.action == PathAction::AssetStudioNewText(true) {
                                t("Target brief…", "Описание цели…").to_string()
                            } else if entry.action == PathAction::AssetJobGoal {
                                "What should the returned prop accomplish?".to_string()
                            } else if is_texture_issue {
                                "What should change on the marked texture?".to_string()
                            } else if is_mark {
                                "Defect note…".to_string()
                            } else if is_frame {
                                "Frame number…".to_string()
                            } else {
                                t("Path…", "Путь…").to_string()
                            }
                        } else {
                            entry
                                .value
                                .chars()
                                .rev()
                                .take(100)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect()
                        })
                        .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, _, cx| {
                            if e.keystroke.key == "enter" {
                                s.submit_path(cx);
                                return;
                            }
                            if e.keystroke.key == "escape" {
                                s.cancel_path_entry(cx);
                                return;
                            }
                            let Some(entry) = s.entry.as_mut() else {
                                return;
                            };
                            let key = &e.keystroke;
                            let ctrl = key.modifiers.control || key.modifiers.platform;
                            if ctrl && key.key == "v" {
                                if let Some(val) = cx.read_from_clipboard().and_then(|x| x.text()) {
                                    entry.value = val.trim().to_owned();
                                }
                            } else if key.key == "backspace" {
                                entry.value.pop();
                            } else if !ctrl && !key.modifiers.alt {
                                if let Some(ch) = key.key_char.as_ref() {
                                    entry.value.push_str(ch);
                                } else if key.key == "space" {
                                    entry.value.push(' ');
                                }
                            }
                            s.head_fit_values_changed(cx);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "paste-path",
                            if is_mark || is_texture_issue { t("Paste note", "Вставить заметку") } else if is_frame { t("Paste frame", "Вставить номер кадра") } else if fit { t("Paste values", "Вставить значения") } else if is_name || is_geometry_object { t("Paste name", "Вставить название") } else { t("Paste path", "Вставить путь") },
                            false,
                            cx,
                            |s, cx| {
                                let text = cx.read_from_clipboard().and_then(|item| item.text());
                                match (s.entry.as_mut(), text) {
                                    (Some(entry), Some(path)) => {
                                        entry.value = path.trim().to_owned();
                                        s.status = None;
                                    }
                                    (_, None) => {
                                        s.status = Some(s.language.text("Clipboard has no text.", "В буфере обмена нет текста.").into())
                                    }
                                    _ => {}
                                }
                                s.head_fit_values_changed(cx);
                                cx.notify();
                            },
                        ))
                        .children((entry.action == PathAction::PropBatchScan).then(|| {
                            button("browse-prop-batch", "Browse folder…", false, cx, |s, cx| {
                                s.browse_prop_return_folder(cx);
                            })
                        }))
                        .children((entry.action == PathAction::AssetJobReturn).then(|| {
                            button("browse-prop-return", "Browse GLB…", false, cx, |s, cx| {
                                s.browse_prop_return(cx);
                            })
                        }))
                        .children(is_project_folder.then(|| {
                            button("browse-project-path", t("Browse…", "Обзор…"), false, cx, |s, cx| {
                                s.browse_project_path(cx)
                            })
                        }))
                        .children((entry.action == PathAction::RecoverFinalBundle).then(|| {
                            button("browse-final-copy-destination", t("Browse…", "Обзор…"), false, cx, |s, cx| {
                                s.browse_final_copy_destination(cx)
                            })
                        }))
                        .children(is_texture_folder.then(|| {
                            button("browse-texture-destination", t("Browse…", "Обзор…"), false, cx, |s, cx| {
                                s.browse_texture_destination(cx)
                            })
                        }))
                        .children(is_asset_copy_folder.then(|| {
                            button("browse-blender-copy-destination", t("Browse…", "Обзор…"), false, cx, |s, cx| {
                                s.browse_asset_copy_folder(cx)
                            })
                        }))
                        .children((fit && self.live_head_fit()).then(|| button("reset-fit","Reset draft",false,cx,|s,cx| {
                            if let Some(entry) = &mut s.entry { entry.value = "0 0 0 0 0 0 1".into(); }
                            s.head_fit_values_changed(cx);
                            cx.notify();
                        })))
                        .child(button("submit-path", if fit { "Save fit candidate" } else { t("Confirm", "Подтвердить") }, true, cx, |s, cx| {
                            s.submit_path(cx)
                        }))
                        .child(button("cancel-path", t("Cancel", "Отменить"), false, cx, |s, cx| {
                            s.cancel_path_entry(cx);
                        })),
                ),
        )
    }

    fn cancel_path_entry(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry.take() {
            if entry.action == PathAction::RecoverFinalBundle {
                self.clear_final_copy_intent();
            }
            if entry.action == PathAction::ProductionFit {
                self.cancel_head_fit_draft(cx);
            } else if entry.action == PathAction::WorkbenchMark {
                self.cancel_pending_workbench_mark(cx);
            } else if entry.action == PathAction::WorkbenchMapNote {
                self.cancel_pending_map_note(cx);
            } else if matches!(
                entry.action,
                PathAction::WorkbenchAssetBlendCopy
                    | PathAction::WorkbenchGeometryObject
                    | PathAction::WorkbenchGeometryCopyAudit
            ) {
                self.cancel_asset_copy_folder();
            } else if matches!(
                entry.action,
                PathAction::AssetJobTitle | PathAction::AssetJobGoal
            ) {
                self.asset_job_draft = None;
            } else if matches!(
                entry.action,
                PathAction::AssetJobExport | PathAction::AssetJobReturn
            ) {
                self.asset_job_operation = None;
            } else if entry.action == PathAction::PropBatchExport {
                self.cancel_prop_batch_export();
            } else if entry.action == PathAction::PropBatchScan {
                self.cancel_prop_batch_scan();
            }
        }
        cx.notify();
    }

    fn submit_path(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        if matches!(entry.action, PathAction::NewCharacter) {
            self.create_character(&entry.value, cx);
            return;
        }
        if matches!(entry.action, PathAction::NewProject) {
            self.project_work(project_ui::Work::Create(entry.value), cx);
            return;
        }
        if let PathAction::AssetLayoutTransform(id) = entry.action {
            self.write_layout_transform(id, &entry.value, cx);
            return;
        }
        if entry.action == PathAction::WorkbenchMark {
            self.save_workbench_mark(&entry.value, cx);
            return;
        }
        if entry.action == PathAction::WorkbenchMapNote {
            self.save_workbench_map_note(&entry.value, cx);
            return;
        }
        if entry.action == PathAction::WorkbenchGeometryObject {
            self.select_workbench_geometry_object(entry.value, cx);
            return;
        }
        if entry.action == PathAction::WorkbenchTextureIssue {
            self.submit_texture_issue(&entry.value, cx);
            return;
        }
        if let PathAction::WorkbenchFrame(index) = entry.action {
            self.sample_workbench_frame(index, &entry.value, cx);
            return;
        }
        if entry.action == PathAction::NewAssetSet {
            self.create_asset_set(entry.value, cx);
            return;
        }
        if matches!(
            entry.action,
            PathAction::AssetJobTitle | PathAction::AssetJobGoal
        ) {
            self.submit_asset_job_brief(entry, cx);
            return;
        }
        if entry.action == PathAction::PropBatchName {
            self.create_prop_batch(&entry.value, cx);
            return;
        }
        if entry.action == PathAction::AssetBatchPaths {
            let paths = entry
                .value
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| PathBuf::from(s.trim_matches('"')))
                .collect();
            self.queue_asset_paths(paths, cx);
            return;
        }
        if let PathAction::AssetBatchName(index) = entry.action {
            self.rename_queued_asset(index, &entry.value, cx);
            return;
        }
        if entry.action == PathAction::ProductionFit {
            match production::FitTransform::parse(&entry.value) {
                Ok(transform) => {
                    if !self.submit_head_fit_draft(transform, cx) {
                        self.entry = Some(entry);
                    }
                }
                Err(message) => {
                    self.entry = Some(entry);
                    self.status = Some(message);
                    cx.notify();
                }
            }
            return;
        }
        if let PathAction::AssetStudioNewText(target) = entry.action {
            self.set_studio_new_text(target, entry.value, cx);
            return;
        }
        let path = PathBuf::from(entry.value.trim().trim_matches('"'));
        if !path.is_absolute() {
            self.entry = Some(entry);
            if self.page == Page::Projects {
                self.project_note = Some("Enter an absolute folder path.".into());
            } else {
                self.status = Some("Enter an absolute file path.".into());
            }
            cx.notify();
            return;
        }
        match entry.action {
            PathAction::Open => self.load_path(path, cx),
            PathAction::Export => self.write_current_copy(path, cx),
            PathAction::Reference => self.import_character_reference(path, cx),
            PathAction::ProductionInput(slot) => self.production_input(slot, path, cx),
            PathAction::ProductionHandoff => self.production_handoff(path, cx),
            PathAction::ProductionGroups(export) => self.production_group_file(path, export, cx),
            PathAction::ProductionAssemblyEvidence => self.production_assembly_export(path, cx),
            PathAction::ProductionRigReturn => self.production_rig_path(path, false, cx),
            PathAction::ProductionRigEvidence => self.production_rig_path(path, true, cx),
            PathAction::ProductionTexture(index) => {
                self.production_texture_path(Some(index), path, cx)
            }
            PathAction::ProductionTextureEvidence => self.production_texture_path(None, path, cx),
            PathAction::CharacterWorkbenchCopy => self.character_correction_folder(false, path, cx),
            PathAction::CharacterWorkbenchSubmit => {
                self.character_correction_folder(true, path, cx)
            }
            PathAction::ProductionWeightsEvidence => self.production_weights_export(path, cx),
            PathAction::ProductionFinalExport => self.production_final_export(path, cx),
            PathAction::RecoverFinalBundle => self.save_final_bundle_copy(path, cx),
            PathAction::ProductionFinalFbx => self.production_final_fbx(path, cx),
            PathAction::ProductionFinalObj => self.production_final_obj(path, cx),
            PathAction::AssetJobExport => self.export_asset_job(path, cx),
            PathAction::AssetFbxExport => self.export_asset_fbx(path, cx),
            PathAction::AssetJobReturn => self.return_asset_job(path, cx),
            PathAction::AssetStudioSource => self.submit_studio_source_path(path, cx),
            PathAction::AssetStudioNewSource => self.set_studio_new_source(path, cx),
            PathAction::AssetStudioNewText(_) => unreachable!("text handled before paths"),
            PathAction::PropBatchExport => self.export_prop_batch(path, cx),
            PathAction::PropBatchScan => self.scan_prop_batch(path, cx),
            PathAction::AssetSetExport => self.export_asset_set(path, cx),
            PathAction::AssetLayoutExport => self.export_asset_layout(path, cx),
            PathAction::AssetSceneGlbExport => self.export_scene_glb(path, cx),
            PathAction::WorkbenchSource => self.inspect_workbench_source(path, cx),
            PathAction::WorkbenchReviewExport => self.export_workbench_packet(path, false, cx),
            PathAction::WorkbenchTaskExport => self.export_workbench_packet(path, true, cx),
            PathAction::WorkbenchMarkupExport(all) => self.export_workbench_markup(path, all, cx),
            PathAction::WorkbenchTextureRequest => self.prepare_workbench_texture_request(path, cx),
            PathAction::WorkbenchAssetBlendCopy => self.create_asset_workbench_copy(path, cx),
            PathAction::WorkbenchTextureCopyAudit => self.audit_workbench_texture_copy(path, cx),
            PathAction::WorkbenchGeometryCopyAudit => self.audit_workbench_geometry_copy(path, cx),
            PathAction::WorkbenchGeometryObject => unreachable!("mesh name handled before paths"),
            PathAction::AssetBatchPaths
            | PathAction::PropBatchName
            | PathAction::AssetJobTitle
            | PathAction::AssetJobGoal
            | PathAction::WorkbenchFrame(_)
            | PathAction::WorkbenchMark
            | PathAction::WorkbenchMapNote
            | PathAction::WorkbenchTextureIssue
            | PathAction::AssetBatchName(_)
            | PathAction::NewAssetSet
            | PathAction::AssetLayoutTransform(_) => unreachable!(),
            PathAction::OpenProject => self.project_work(project_ui::Work::Open(path), cx),
            PathAction::ProjectHome => self.project_work(project_ui::Work::SetHome(path), cx),
            PathAction::BackupProject => {
                self.project_work(project_ui::Work::Backup(Some(path)), cx)
            }
            PathAction::RestoreProject => self.project_work(project_ui::Work::Restore(path), cx),
            PathAction::NewCharacter | PathAction::NewProject | PathAction::ProductionFit => {
                unreachable!()
            }
        }
    }

    fn standalone_workspace(&mut self, cx: &mut Context<Self>) -> bool {
        if self.import_busy || self.chat.busy() {
            return false;
        }
        if let Some(root) = self.catalog_root.clone()
            && self.workspace.as_ref() != Some(&root)
        {
            match Review::open(&root) {
                Ok(state) => self.reset_card_review(root, state),
                Err(e) => {
                    self.status = Some(e);
                    cx.notify();
                    return false;
                }
            }
        }
        true
    }

    fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        self.navigate_with_intent(page, false, cx);
    }

    fn switch_browser_tab(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == page { return; }
        if self.entry.is_some() {
            self.status = Some(self.language.text(
                "Finish or cancel the open input before switching tabs.",
                "Заверши или отмени ввод, прежде чем сменить вкладку.",
            ).into());
            cx.notify();
            return;
        }
        self.navigate_with_intent(page, true, cx);
    }

    fn navigate_with_intent(&mut self, page: Page, switch_tab: bool, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if self.page == Page::Production && page != Page::Production {
            self.cancel_head_fit_draft(cx);
            if !self.can_leave_prompt_editor(cx) {
                return;
            }
            self.production_ui.zip = None;
            self.production_ui.mesh_history = None;
            self.production_ui.clear_view_prompts();
            self.production_ui.clear_session_header();
            self.production_ui.clear_character_workbench();
        }
        if self.page == Page::Assets && page != Page::Assets {
            if !self.can_leave_studio_color_prompt(cx) {
                return;
            }
            self.asset_studio_ui.leave_assets();
        }
        if self.page == Page::Review && page != Page::Review {
            self.viewport_capture.retire();
            self.asset_comparison.clear();
            self.archive_ui = Default::default();
        }
        if self.page == Page::Workbench && page != Page::Workbench {
            self.clear_workbench_packet_task();
            if switch_tab {
                self.suspend_workbench_map_for_tab();
            } else {
                self.close_workbench_map();
            }
        }
        if self.page == Page::Tasks && page != Page::Tasks {
            self.clear_workbench_task_draft();
            self.clear_planner_asset_job();
        }
        if self.page == Page::Unity && page != Page::Unity {
            self.unity_ui.pause_for_navigation();
        }
        if self.catalog_root.is_none()
            && matches!(
                page,
                Page::Characters | Page::Assets | Page::Review
            )
        {
            self.entry = None;
            self.page = Page::Projects;
            self.project_note = Some("Create or open a project first.".into());
            self.refresh_projects(cx);
            return;
        }
        match page {
            Page::Projects => self.refresh_projects(cx),
            Page::Characters => {
                self.open_characters(cx);
                return;
            }
            Page::Assets => {
                self.open_assets(cx);
                return;
            }
            _ => {}
        }
        if self.page == Page::Dashboard && page == Page::Review {
            if !self.standalone_workspace(cx) {
                return;
            }
            self.select(Slot::Current, cx);
        }
        self.entry = None;
        self.page = page;
        cx.notify();
    }
    fn close_browser_tab(&mut self, page: Page, cx: &mut Context<Self>) {
        if page.pinned() || !self.open_tabs.contains(&page) || self.import_busy || self.chat.busy() {
            return;
        }
        if self.page == page {
            if self.entry.is_some() {
                self.status = Some(self.language.text(
                    "Finish or cancel the open input before closing the tab.",
                    "Заверши или отмени ввод, прежде чем закрыть вкладку.",
                ).into());
                cx.notify();
                return;
            }
            self.navigate(Page::Dashboard, cx);
            if self.page == page { return; }
        }
        if page == Page::Workbench {
            self.clear_workbench_packet_task();
            self.close_workbench_map();
        }
        self.open_tabs.retain(|open| *open != page);
        cx.notify();
    }

    fn tab_strip(&self, cx: &mut Context<Self>) -> Div {
        let tab = |page: Page, label: &'static str, cx: &mut Context<Self>| {
            let active = self.page == page;
            let node = div()
                .id(SharedString::from(format!("browser-tab:{}", page.title())))
                .h(px(34.))
                .px_4()
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .child(div().absolute().size_full().left_0().top_0().child(browser_tab_plate(active)))
                .text_size(px(12.))
                .text_color(rgb(if active { WHITE } else { MUTED }))
                .cursor_pointer()
                .hover(|node| node.text_color(rgb(WHITE)))
                .child(div().relative().child(label))
                .on_click(cx.listener(move |studio, _, _, cx| {
                    studio.switch_browser_tab(page, cx);
                }));
            if page.pinned() {
                node
            } else {
                node.on_drag(BrowserTabDrag(page, label), |drag, _, _, cx| cx.new(|_| *drag))
                    .on_drop(cx.listener(move |studio, drag: &BrowserTabDrag, _, cx| {
                        if reorder_workspace_tab(&mut studio.open_tabs, drag.0, page) {
                            cx.notify();
                        }
                    }))
            }
        };
        let base = div()
            .h(px(48.))
            .w_full()
            .flex_shrink_0()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(BG))
            .border_b_1()
            .border_color(rgb(LINE));
        #[cfg(windows)]
        if self.updates_only {
            return base.child(small(self.language.text("AetherFlow / Updates", "AetherFlow / Обновления")));
        }

        let mut middle = div()
            .id("browser-tabs")
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .gap_1()
            .overflow_x_scroll();
        for &page in &self.open_tabs {
            let close = div()
                .id(SharedString::from(format!("browser-tab-close:{}", page.title())))
                .w(px(21.)).h(px(31.)).flex().items_center().justify_center()
                .text_size(px(13.)).text_color(rgb(MUTED)).cursor_pointer()
                .hover(|node| node.bg(rgb(0x303030)).text_color(rgb(WHITE)))
                .child("×")
                .on_click(cx.listener(move |studio, _, _, cx| studio.close_browser_tab(page, cx)));
            middle = middle.child(div().flex().flex_shrink_0().items_center()
                .child(tab(page, page.label(self.language), cx))
                .child(close));
        }
        base.child(tab(Page::Dashboard, self.language.text("Home", "Главная"), cx))
            .child(middle)
            .child(tab(Page::Settings, Page::Settings.label(self.language), cx))
    }
    fn dashboard(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let card = |n: &'static str,
                    sub: &'static str,
                    content: Div,
                    page: Page,
                    cx: &mut Context<Self>| {
            panel()
                .bg(rgba(0x111111ac))
                .id(SharedString::from(format!("home-card:{}", page.title())))
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(0x858585)))
                .p_3()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(title(n))
                        .child(div().text_color(rgb(MUTED)).child("↗")),
                )
                .child(content)
                .child(small(sub))
                .on_click(cx.listener(move |s, _, _, cx| s.navigate(page, cx)))
        };
        let banner = panel()
            .w_full()
            .h(px(155.))
            .flex_shrink_0()
            .p_3()
            .relative()
            .child(ansi::cathedral())
            .child(
                div()
                    .text_size(px(30.))
                    .font_weight(FontWeight::BOLD)
                    .child(ansi::wordmark()),
            )
            .child(small(self.project.as_ref().map_or_else(
                || t("LOCAL WORKSPACE", "ЛОКАЛЬНАЯ СРЕДА").to_owned(),
                |p| format!("{} / {}", t("PROJECT", "ПРОЕКТ"), p.info.name),
            )))
            .child(
                div().mt_2().flex().gap_2()
                    .children(self.project.is_none().then(|| button(
                        "dashboard-open-project",
                        t("Open or create a project", "Открыть или создать проект"),
                        true,
                        cx,
                        |s, cx| s.navigate(Page::Projects, cx),
                    )))
                    .child(button(
                "dashboard-import",
                t("[+] Import model", "[+] Импорт модели"),
                false,
                cx,
                |s, cx| {
                    if s.standalone_workspace(cx) {
                        s.pick(cx);
                    }
                },
            )));
        let next_step = if self.project.is_some() {
            t("Choose what to work on. Each section opens as a tab.", "Выбери раздел для работы: он откроется в отдельной вкладке.")
        } else {
            t("Start with a project to keep your characters, assets and versions together.", "Начни с проекта, чтобы хранить персонажей, ассеты и версии вместе.")
        };
        let launchers = div()
            .flex()
            .gap_2()
            .flex_wrap()
            .child(button("home-projects", t("Projects", "Проекты"), false, cx, |s, cx| s.navigate(Page::Projects, cx)))
            .child(button("home-workbench", t("3D Workbench", "3D-мастерская"), false, cx, |s, cx| s.navigate(Page::Workbench, cx)))
            .child(button("home-notebook", t("Notebook", "Заметки"), false, cx, |s, cx| s.navigate(Page::Notebook, cx)));
        let recent = self.home_recent_projects(cx);
        let row_1 = div()
            .flex()
            .gap_3()
            .flex_shrink_0()
            .min_h(px(178.))
            .child(card(
                t("Model Review", "Просмотр модели"),
                t("Open the current project to inspect a model", "Открой проект, чтобы осмотреть модель"),
                tile(t("[◇]  3D REVIEW", "[◇]  3D-ПРОСМОТР"), &[t("Current and previous revisions", "Текущая и предыдущая версии"), t("Material, clay and wire views", "Материалы, глина и каркас")]),
                Page::Review,
                cx,
            ))
            .child(card(
                t("Characters", "Персонажи"),
                t("A separate production section", "Работа по этапам"),
                tile(
                    t("[01]  CHARACTER WORKSPACE", "[01]  СОЗДАНИЕ ПЕРСОНАЖА"),
                    &[t("References", "Референсы"), t("Geometry", "Геометрия"), t("Rig / materials", "Риг и материалы")],
                ),
                Page::Characters,
                cx,
            ))
            .child(card(
                t("Assets", "Ассеты"),
                t("Local models and modular sets", "Локальные модели и наборы"),
                tile(t("[□]  ASSET LIBRARY", "[□]  БИБЛИОТЕКА АССЕТОВ"), &[t("Import models", "Импорт моделей"), t("Review and organize modular sets", "Просмотр и организация наборов")]),
                Page::Assets,
                cx,
            ));
        let row_2 = div()
            .flex()
            .gap_3()
            .flex_shrink_0()
            .min_h(px(178.))
            .child(card(
                t("Planner", "План"),
                t("Plans, tasks and checklists", "Задачи и чек-листы"),
                tile(
                    t("[✓]  PROJECT PLANNING", "[✓]  ПЛАН ПРОЕКТА"),
                    &[t("Tasks and deadlines", "Задачи и сроки"), t("Progress and checklists", "Прогресс и чек-листы")],
                ),
                Page::Tasks,
                cx,
            ))
            .child(card(
                t("Gallery", "Галерея"),
                t("Concepts and source views", "Концепты и исходные виды"),
                tile(
                    t("[▤]  REFERENCE LIBRARY", "[▤]  БИБЛИОТЕКА РЕФЕРЕНСОВ"),
                    &[t("Bring in your own artwork", "Загрузка своих изображений"), t("Organize source views", "Организация исходных видов")],
                ),
                Page::References,
                cx,
            ))
            .child(card(
                t("Unity Activity", "Отчёты Unity"),
                t("Before / after, checks and evidence", "Изменения и результаты проверок"),
                tile(
                    t("[↗]  UNITY REPORTS", "[↗]  ОТЧЁТЫ UNITY"),
                    &[t("Screenshots and motion", "Скриншоты и видео"), t("Local verification history", "История проверок")],
                ),
                Page::Unity,
                cx,
            ));
        div().size_full().min_h_0().child(
            div()
                .id("browser-home")
                .flex()
                .flex_col()
                .gap_3()
                .size_full()
                .overflow_y_scroll()
                .child(banner)
                .child(small(next_step))
                .child(launchers)
                .child(recent)
                .child(row_1)
                .child(row_2),
        )
    }
    fn home_recent_projects(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mut section = panel().p_2().gap_1().flex_shrink_0()
            .child(title(t("Recent projects", "Недавние проекты")));
        if let Some(note) = &self.project_note {
            section = section.child(small(note.clone()));
        }
        let Some(list) = &self.project_listing else {
            return section.child(small(t("Project history is unavailable.", "История проектов недоступна.")));
        };
        if list.opened.is_empty() {
            return section.child(small(t(
                "Projects you open will appear here.",
                "Здесь появятся проекты, которые ты открывал.",
            )));
        }
        let mut row = div().flex().gap_2();
        for (i, (entry, name)) in list.opened.iter().enumerate() {
            let selected = self.project.as_ref().is_some_and(|p| p.root == entry.root && p.info.id == entry.id);
            let entry = entry.clone();
            let location = entry.root.file_name()
                .map(|leaf| leaf.to_string_lossy().into_owned())
                .unwrap_or_else(|| entry.root.display().to_string());
            let parent = entry.root.parent().map(|root| root.display().to_string());
            row = row.child(div().flex_1().min_w_0().flex().flex_col().gap_1()
                .child(div().id(("home-recent-project", i))
                    .px_2().py_1().border_1().border_color(rgb(if selected { MUTED } else { LINE }))
                    .flex().items_center().justify_between().gap_2().cursor_pointer()
                    .hover(|node| node.bg(rgb(0x252525)))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .children(selected.then(|| div().flex_shrink_0()
                        .child(small(t("Active", "Открыт")))))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if selected {
                            s.navigate(Page::Characters, cx);
                        } else {
                            s.project_work(project_ui::Work::OpenRecent(entry.clone()), cx);
                        }
                    })))
                .child(div().flex().gap_2()
                    .child(div().flex_shrink_0().max_w(px(150.)).truncate().child(small(location)))
                    .children(parent.map(|parent| div().min_w_0().truncate().child(small(parent))))));
        }
        section.child(row)
    }

    fn section(&self, cx: &mut Context<Self>) -> Div {
        let d = panel()
            .p_5()
            .size_full()
            .gap_3()
            .child(title(self.page.label(self.language)));
        #[cfg(windows)]
        let d = if self.page == Page::Settings { d.child(self.update_controls(cx)) } else { d };
        match self.page {
            Page::Settings => d
                .child(div().flex().items_center().gap_2()
                    .child(small(self.language.text("Language", "Язык")))
                    .child(button("language-en", "English", self.language == locale::Language::En, cx, |s,cx| s.set_language(locale::Language::En,cx)))
                    .child(button("language-ru", "Русский", self.language == locale::Language::Ru, cx, |s,cx| s.set_language(locale::Language::Ru,cx))))
                .child(small(
                    self.language.text("Pause the ambient ANSI wave, tab transitions and animated loading indicators.", "Приостановить фоновую волну ANSI, переходы и анимацию загрузки."),
                ))
                .child(button(
                    "toggle-motion",
                    if self.animate {
                        self.language.text("Motion: on", "Анимация: вкл.")
                    } else {
                        self.language.text("Motion: off", "Анимация: выкл.")
                    },
                    false,
                    cx,
                    |s, cx| {
                        s.set_motion_enabled(!s.animate, cx);
                    },
                )),
            _ => d.child(small(
                "Reserved for migration from AetherFlow 1.x. No workspace data is modified.",
            )),
        }
    }
    fn set_motion_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(library) = &self.project_library
            && let Err(error) = library.set_motion_enabled(enabled)
        {
            self.status = Some(format!("{}: {error}", self.language.text("Could not save animation preference", "Не удалось сохранить настройку анимации")));
            cx.notify();
            return;
        }
        self.animate = enabled;
        self.waves.update(cx, |waves, cx| waves.set_moving(enabled, cx));
        cx.notify();
    }
    fn set_language(&mut self, language: locale::Language, cx: &mut Context<Self>) {
        if let Some(library) = &self.project_library
            && let Err(error) = library.set_language(language)
        {
            self.status = Some(format!("{}: {error}", self.language.text("Could not save interface language", "Не удалось сохранить язык интерфейса")));
            cx.notify();
            return;
        }
        self.language = language;
        cx.notify();
    }
    fn versions(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mut p = panel().p_3().gap_2().child(title(t("Versions", "Версии")));
        if self.review_state.current.is_none() {
            return p.child(small(t("Open a GLB to start.", "Открой GLB, чтобы начать.")));
        }
        for (slot, label) in [
            (Slot::Current, "Current"),
            (Slot::Candidate, "Candidate"),
            (Slot::Previous, "Previous"),
        ] {
            if let Some(rev) = self.review_state.get(slot) {
                p = p.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(button(
                            label,
                            match slot {
                                Slot::Current => t("Current", "Текущая"),
                                Slot::Candidate => t("Candidate", "На проверке"),
                                Slot::Previous => t("Previous", "Предыдущая"),
                            },
                            self.slot == Some(slot),
                            cx,
                            move |s, cx| s.select(slot, cx),
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(10.))
                                .text_color(rgb(MUTED))
                                .child(rev.name.clone()),
                        ),
                );
            }
        }
        p.children(self.archive_button(cx))
    }

    fn remember_mcp_selection(&self) {
        if let Some(root) = &self.workspace {
            let active = self
                .slot
                .and_then(|slot| self.review_state.get(slot).map(|rev| (slot, rev)));
            let _ = workspace::remember_selection(root, active);
        }
    }

    fn consume_workspace_update(&mut self, new: Review, cx: &mut Context<Self>) {
        let got_candidate = self.review_state.candidate != new.candidate && new.candidate.is_some();
        let viewed = self
            .slot
            .and_then(|s| self.review_state.get(s))
            .map(|r| r.id().to_owned());
        self.review_state = new;
        self.sync_catalog_summaries();
        if let Some(id) = viewed {
            let slot = [Slot::Current, Slot::Candidate, Slot::Previous]
                .into_iter()
                .find(|&slot| self.review_state.get(slot).is_some_and(|r| r.id() == id));
            self.slot = slot;
            if self.slot.is_none() {
                self.retired = self.surface.take();
                self.glb = None;
                self.select(Slot::Current, cx);
            }
            self.remember_mcp_selection();
        }
        if got_candidate {
            self.mcp_status = Some("MCP candidate received. Current unchanged.".into());
        }
        cx.notify();
    }

    fn mcp_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("mcp-tool-list")
            .flex()
            .flex_col()
            .gap_3()
            .p_2()
            .min_h_0()
            .overflow_y_scroll()
            .child(title("Model Review MCP"))
            .child(small("LOCAL STDIO / selected workspace only"))
            .child(small(if self.review_state.candidate.is_some() {
                "Candidate pending. Only you can accept it."
            } else {
                "No candidate pending."
            }))
            .children(review_mcp::titles().map(|(name, description)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).child(name))
                    .child(small(description))
            }))
            .children(self.workspace.as_ref().map(|_| {
                button(
                    "copy-mcp-config",
                    "Copy Codex MCP config",
                    false,
                    cx,
                    |s, cx| {
                        let Some(root) = &s.workspace else {
                            return;
                        };
                        s.mcp_status = Some(match review_mcp::command_config(root, None) {
                            Ok(config) => {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!(
                                    "[mcp_servers.aetherflow_review]\n{config}\n"
                                )));
                                "Copied setup for this workspace.".into()
                            }
                            Err(e) => e,
                        });
                        cx.notify();
                    },
                )
            }))
            .children(self.mcp_status.as_ref().map(|s| small(s.clone())))
    }

    fn decision_controls(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = |en, ru| self.language.text(en, ru);
        let card = div().flex().flex_col().gap_2().mt_2();
        match self.slot {
            Some(Slot::Candidate) => Some(
                card.child(title(t("Review candidate", "Проверить предложенную версию")))
                    .child(small(t("Current stays unchanged until you accept.", "Текущая версия не изменится, пока ты не одобришь новую.")))
                    .child(button(
                        "accept-candidate",
                        t("Accept candidate", "Одобрить предложенную версию"),
                        true,
                        cx,
                        |s, cx| s.decide(Decision::Accept, cx),
                    ))
                    .child(button(
                        "keep-current",
                        t("Keep current", "Оставить текущую"),
                        false,
                        cx,
                        |s, cx| s.decide(Decision::Keep, cx),
                    )),
            ),
            Some(Slot::Previous) if self.review_state.candidate.is_none() => Some(
                card.child(small(t("Previous version is saved.", "Предыдущая версия сохранена.")))
                    .child(button(
                        "restore-previous",
                        t("Restore previous", "Восстановить предыдущую"),
                        false,
                        cx,
                        |s, cx| s.decide(Decision::Restore, cx),
                    )),
            ),
            Some(Slot::Current) if self.review_state.candidate.is_some() => {
                Some(card.child(small(t("A candidate is waiting in Versions.", "Предложенная версия ждёт проверки в разделе «Версии»."))))
            }
            Some(Slot::Current) if self.needs_scope_approval() => Some(
                card.child(small(t("Approve this revision when it is ready.", "Одобри эту версию, когда она будет готова.")))
                    .child(button(
                        "approve-current",
                        t("Approve current", "Одобрить текущую"),
                        false,
                        cx,
                        |s, cx| s.approve_current_scope(cx),
                    )),
            ),
            Some(Slot::Current) if self.in_character_scope() && !self.can_export_current() => {
                Some(card.child(small(t("Add a reference to finish setup before exporting.", "Добавь референс, чтобы закончить подготовку к экспорту."))))
            }
            _ => None,
        }
    }

    fn review(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let comparing = self.asset_comparison.active();
        let compared = self
            .asset_comparison
            .surface()
            .map(|surface| surface.read(cx).snapshot());
        let scene_model = compared.as_ref().or(self.glb.as_ref());
        let scene = panel()
            .p_3()
            .w_full()
            .gap_2()
            .child(title(t("Scene", "Сцена")))
            .child(div().text_size(px(12.)).child(if self.is_demo {
                t("▾  Ruined Gate", "▾  Разрушенные ворота (демо)")
            } else {
                t("▾  Imported model", "▾  Импортированная модель")
            }))
            .children(self.is_demo.then(|| small(t("   Stone / arch / pillars", "   Камень / арка / колонны"))))
            .child(small(format!(
                "{} triangles",
                scene_model.map_or(self.model.tris.len(), |m| m.triangles)
            )))
            .children(scene_model.map(|m|self.review_scene_parts(m,cx)));
        let inner = div()
            .flex()
            .flex_col()
            .w(px(158.))
            .flex_shrink_0()
            .gap_2()
            .child(scene)
            .children(
                self.slot
                    .filter(|_| !comparing)
                    .and_then(|slot| self.review_state.get(slot))
                    .and_then(|revision| revision.prop_return.as_ref())
                    .map(|origin| {
                        panel()
                            .p_2()
                            .gap_1()
                            .child(small(t("Manual prop return", "Возврат пропса вручную")))
                            .child(small(
                                self.assets
                                    .get(&origin.asset_id)
                                    .and_then(|a| {
                                        a.prop_jobs.iter().find(|j| j.id == origin.job_id)
                                    })
                                    .map_or_else(|| origin.job_id.clone(), |j| j.title.clone()),
                            ))
                    }),
            )
            .children(
                self.slot
                    .filter(|_| !comparing)
                    .and_then(|slot| self.review_state.get(slot))
                    .and_then(|revision| revision.texture_edit.as_ref())
                    .map(|edit| {
                        let channel = match edit.channel {
                            crate::workbench::MapRole::BaseColor => t("Base Color", "Основной цвет"),
                            crate::workbench::MapRole::Normal => t("Normal", "Нормали"),
                        };
                        panel()
                            .p_2()
                            .gap_1()
                            .child(small(t("Audited texture edit", "Проверенная правка текстуры")))
                            .child(small(format!("{} / {}", edit.material, channel)))
                            .child(small(format!("{} changed pixels", edit.changed_pixels)))
                            .child(small(format!("From {}", &edit.baseline_sha256[..12])))
                    }),
            )
            .children(
                self.slot
                    .filter(|_| !comparing)
                    .and_then(|slot| self.review_state.get(slot))
                    .and_then(|revision| revision.geometry_edit.as_ref())
                    .map(|edit| {
                        panel()
                            .p_2()
                            .gap_1()
                            .child(small(t("Audited geometry edit", "Проверенная правка геометрии")))
                            .child(small(edit.object.clone()))
                            .child(small(format!("{} moved vertices", edit.changed_vertices)))
                            .child(small(format!("From {}", &edit.baseline_sha256[..12])))
                    }),
            )
            .child(self.versions(cx));
        let mut controls = div().flex().flex_wrap().gap_1();
        for camera in [
            Camera::Front, Camera::Side, Camera::Left, Camera::Back, Camera::Top, Camera::Orbit,
        ] {
            controls = controls.child(button(
                if camera == Camera::Side { "Side" } else { camera.label() },
                t(camera.label(), match camera {
                    Camera::Front => "Спереди", Camera::Side => "Справа",
                    Camera::Left => "Слева", Camera::Back => "Сзади",
                    Camera::Top => "Сверху", Camera::Orbit => "Орбита",
                }),
                self.camera == camera,
                cx,
                move |s, cx| {
                    s.camera = camera;
                    s.pan = glam::Vec2::ZERO;
                    s.adjust(cx);
                },
            ));
        }
        if self.glb.is_some() {
            for (look, label) in [
                (raster::Look::Material, t("Material", "Материалы")),
                (raster::Look::Clay, t("Clay", "Глина")),
                (raster::Look::Wire, t("Wire", "Каркас")),
            ] {
                if comparing {
                    // Comparison always uses Material for Current. Keep the
                    // same header geometry, but do not offer dead controls.
                    let (id, fixed) = match look {
                        raster::Look::Material => ("review-compare-fixed-material", true),
                        raster::Look::Clay => ("review-compare-unavailable-clay", false),
                        raster::Look::Wire => ("review-compare-unavailable-wire", false),
                    };
                    controls = controls.child(
                        div()
                            .id(id)
                            .px_2()
                            .py_1()
                            .flex_shrink_0()
                            .border_1()
                            .border_color(rgb(if fixed { WHITE } else { 0x303030 }))
                            .text_size(px(12.))
                            .bg(rgb(if fixed { WHITE } else { PANEL }))
                            .text_color(rgb(if fixed { BG } else { 0x7a7a7a }))
                            .child(label),
                    );
                } else {
                    controls = controls.child(button(
                        label,
                        label,
                        self.look == look,
                        cx,
                        move |s, cx| {
                            if !s.asset_comparison.active() {
                                s.look = look;
                                s.adjust(cx);
                            }
                        },
                    ));
                }
            }
            controls = controls.child(button("fit-view", t("Fit", "Вписать"), false, cx, |s, cx| {
                s.zoom = 1.;
                s.pan = glam::Vec2::ZERO;
                s.adjust(cx);
            }));
        } else {
            controls = controls
                .child(button("orbit-left", "←", false, cx, |s, cx| {
                    s.camera = Camera::Orbit;
                    s.angle -= 0.26;
                    s.adjust(cx);
                }))
                .child(button("orbit-right", "→", false, cx, |s, cx| {
                    s.camera = Camera::Orbit;
                    s.angle += 0.26;
                    s.adjust(cx);
                }))
                .child(button(
                    "wire",
                    if self.wire { t("Wire", "Каркас") } else { t("Clay", "Глина") },
                    false,
                    cx,
                    |s, cx| {
                        s.wire = !s.wire;
                        s.adjust(cx);
                    },
                ));
        }
        let viewer = panel()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .p_2()
            .gap_2()
            .child(controls)
            .child(
                div()
                    .id("live-viewport")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .bg(rgb(0x171717))
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                            if s.glb.is_some() {
                                s.drag = Some(e.position);
                                s.adjust(cx);
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| {
                            if s.drag.take().is_some() {
                                s.adjust(cx);
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| {
                            if s.drag.take().is_some() {
                                s.adjust(cx);
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|s, e: &gpui::MouseMoveEvent, _, cx| {
                        if !e.dragging() {
                            if s.drag.take().is_some() {
                                s.adjust(cx);
                            }
                            return;
                        }
                        let Some(last) = s.drag.replace(e.position) else {
                            return;
                        };
                        if s.glb.is_none() {
                            return;
                        }
                        let d = e.position - last;
                        if e.modifiers.shift {
                            s.pan = (s.pan
                                + glam::Vec2::new(f32::from(d.x), f32::from(d.y)) * 0.002)
                                .clamp(glam::Vec2::splat(-3.), glam::Vec2::splat(3.));
                        } else {
                            let view = s.view();
                            s.camera = Camera::Orbit;
                            s.angle = (view.yaw - f32::from(d.x) * 0.010)
                                .rem_euclid(std::f32::consts::TAU);
                            s.pitch = (view.pitch + f32::from(d.y) * 0.009).clamp(-1.45, 1.45);
                        }
                        s.adjust(cx);
                    }))
                    .on_scroll_wheel(cx.listener(|s, e: &gpui::ScrollWheelEvent, _, cx| {
                        if s.glb.is_none() {
                            return;
                        }
                        let delta = match e.delta {
                            ScrollDelta::Pixels(p) => f32::from(p.y) * 0.006,
                            ScrollDelta::Lines(p) => p.y * 0.16,
                        };
                        s.zoom = (s.zoom * delta.clamp(-2., 2.).exp()).clamp(0.35, 7.);
                        s.adjust(cx);
                    }))
                    .child(
                        match self.asset_comparison.surface().or(self.surface.as_ref()) {
                            Some(m) => m.clone().into_any_element(),
                            None => viewport(
                                self.model.clone(),
                                self.camera,
                                self.angle,
                                self.wire,
                                true,
                            )
                            .into_any_element(),
                        },
                    )
                    .children(self.review_reference_layer()),
            );
        let mut tabs = div().flex().gap_1();
        for (tab, label) in [
            (Tab::Review, t("Review", "Проверка")),
            (Tab::Codex, "Codex"),
            (Tab::Tools, t("Tools", "Инструменты")),
        ] {
            tabs = tabs.child(button(label, label, self.tab == tab, cx, move |s, cx| {
                if tab != Tab::Review {
                    s.viewport_capture.retire();
                    if s.asset_comparison.clear() {
                        s.adjust(cx);
                    }
                }
                s.tab = tab;
                if tab == Tab::Codex {
                    s.ensure_chat_history();
                }
                cx.notify();
            }));
        }
        let dock_content = match self.tab {
            Tab::Tools => self.mcp_panel(cx).into_any_element(),
            Tab::Codex => self.codex_panel(cx).into_any_element(),
            Tab::Review if self.archive_ui.open => self.archive_panel(cx).into_any_element(),
            Tab::Review if comparing => self.comparison_dock(cx).into_any_element(),
            Tab::Review => div()
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .child(title(t("Read-only review", "Просмотр без редактирования")))
                .children(self.comparison_entry(cx))
                .children(self.viewport_capture_controls(cx))
                .children(self.review_reference_controls(cx))
                .children(
                    (self.in_asset_scope()
                        && matches!(self.slot, Some(Slot::Current | Slot::Candidate))
                        && !self.import_busy
                        && !self.chat.busy())
                    .then(|| {
                        button(
                            "review-asset-workbench",
                            t("Inspect in 3D Workbench", "Открыть в 3D-мастерской"),
                            false,
                            cx,
                            |s, cx| s.open_asset_workbench(cx),
                        )
                    }),
                )
                .child(small(if self.glb.is_some() {
                    t("Drag to orbit. Shift + drag to pan. Scroll to zoom.", "Перетаскивай для вращения, с Shift для сдвига. Колесо меняет масштаб.")
                } else {
                    t("Use Front, Right, Left, Back and Top for orthographic views.", "Виды спереди, справа, слева, сзади и сверху показываются без перспективы.")
                }))
                .children(self.glb.as_ref().map(|m| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .mt_2()
                        .child(title(t("GLB content", "Содержимое GLB")))
                        .child(small(format!(
                            "{} materials / {} images",
                            m.materials.len() - 1,
                            m.images.len()
                        )))
                        .child(small(format!("{} bones / static preview", m.bones)))
                        .children(
                            (self.slot == Some(Slot::Current) && self.can_export_current()).then(
                                || {
                                    button(
                                        "export-copy",
                                        t("Export current GLB", "Экспортировать текущий GLB"),
                                        false,
                                        cx,
                                        |s, cx| s.export(cx),
                                    )
                                },
                            ),
                        )
                }))
                .children(self.decision_controls(cx))
                .into_any_element(),
        };
        // Changing dock tabs must not resize or rerasterize the 3D viewport.
        let dock = panel()
            .w(px(310.))
            .flex_shrink_0()
            .p_2()
            .gap_3()
            .child(tabs)
            .child(motion::enter(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(dock_content),
                "dock-transition",
                self.motion.dock,
                self.animate,
                135,
                3.0,
            ));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(if self.in_asset_scope() {
                                        self.assets.selected().map_or_else(
                                            || "Model Review".to_owned(),
                                            |a| format!("Model Review / {}", a.name),
                                        )
                                    } else if self.in_character_scope() {
                                        self.catalog.selected().map_or_else(
                                            || "Model Review".to_owned(),
                                            |c| format!("Model Review / {}", c.name),
                                        )
                                    } else {
                                        "Model Review".to_owned()
                                    }),
                            )
                            .child(small(
                                self.glb
                                    .as_ref()
                                    .map_or_else(|| self.model.name.clone(), |m| m.name.clone()),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .when(comparing, |d| d.opacity(0.45))
                            .child(button(
                                "review-import",
                                if self.review_state.candidate.is_some() {
                                    "[>] View candidate"
                                } else if self.review_state.current.is_some() {
                                    "[+] Open candidate"
                                } else {
                                    "[+] Import model"
                                },
                                false,
                                cx,
                                |s, cx| {
                                    if s.asset_comparison.active() {
                                        return;
                                    }
                                    if s.review_state.candidate.is_some() {
                                        s.select(Slot::Candidate, cx);
                                    } else {
                                        s.pick(cx);
                                    }
                                },
                            ))
                            .children(self.review_state.candidate.is_none().then(|| {
                                button("path-import", "Open path", false, cx, |s, cx| {
                                    s.show_path(PathAction::Open, cx)
                                })
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_1()
                    .min_h_0()
                    .child(inner)
                    .child(viewer)
                    .child(dock),
            )
            .child(
                panel()
                    .h(px(31.))
                    .px_2()
                    .justify_center()
                    .child(small(if comparing {
                        "LOCAL GLB  /  read-only comparison  /  no saved changes"
                    } else if self.is_demo {
                        "DEMO GEOMETRY  /  no GLB loaded"
                    } else if self.glb.is_some() {
                        match self.slot {
                            Some(Slot::Candidate) => {
                                "LOCAL GLB  /  candidate preview  /  current unchanged"
                            }
                            Some(Slot::Previous) => {
                                "LOCAL GLB  /  previous revision  /  current unchanged"
                            }
                            _ => "LOCAL GLB  /  current revision  /  original file unchanged",
                        }
                    } else {
                        "LOCAL OBJ  /  geometry only, source unmodified"
                    })),
            )
    }
}
impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.release_workbench_map_images(window);
        self.production_ui.release_view_history_images(window);
        self.sync_asset_comparison(window, cx);
        self.retire_stale_scene_selection();
        self.sync_viewport_capture(window, cx);
        self.service_live_navigation(cx);
        self.service_live_camera(window, cx);
        self.service_live_playback(window,cx);
        let capture_page = if self.page == Page::Review && self.in_character_scope() {
            Some(self.capture_page_settled.clone())
        } else {
            self.capture_page_settled.set(false);
            None
        };
        if let Some(old) = self.retired.take() {
            old.read(cx).clear_gpu_cache(window);
        }
        if self.entry.is_some() && !self.entry_focus.is_focused(window) {
            let h = self.entry_focus.clone();
            window.defer(cx, move |w, _| w.focus(&h));
        }
        if !self.page.pinned() && !self.open_tabs.contains(&self.page) {
            self.open_tabs.push(self.page);
        }
        self.motion.observe(self.page, self.tab, self.animate);
        self.sync_notebook(window, cx);
        if self.page == Page::Tasks {
            self.sync_planner_asset_job(window, cx);
        }
        if self.page == Page::Unity {
            self.focus_unity_entry(window);
        }
        if self.page == Page::Production {
            self.focus_view_prompt_editor(window, cx);
        }
        if self.page == Page::Assets {
            self.sync_studio_brief(window, cx);
            self.sync_studio_image_prompt(window, cx);
        }
        let entry = self.path_entry(cx);
        let content = match self.page {
            Page::Dashboard => self.dashboard(cx),
            Page::Projects => self.projects_page(cx),
            Page::Tasks => self.plan_page(cx),
            Page::Unity => self.unity_page(cx),
            Page::Notebook => self.notebook_page(window, cx),
            Page::References => self.gallery_page(window, cx),

            Page::Review => self.review(cx),
            Page::Workbench => self.workbench_page(cx),
            Page::Characters => self.characters_page(cx),
            Page::Production => self.production_page(cx),
            Page::Assets => self.assets_page(window.viewport_size().width < px(1200.), cx),
            _ => self.section(cx),
        };
        let live_ui = self.live_ui_paint(cx);
        div()
            .id("studio-root")
            .on_drop(cx.listener(|s, paths: &ExternalPaths, _, cx| {
                if s.page == Page::References && !paths.paths().is_empty() {
                    s.gallery_import_paths(paths.paths().to_vec(), cx);
                    return;
                }
                if s.page == Page::Assets
                    && !s.sets_ui.open
                    && !s.asset_studio_ui.open
                    && !paths.paths().is_empty()
                {
                    s.queue_asset_paths(paths.paths().to_vec(), cx);
                    return;
                }
                if let [path] = paths.paths() {
                    let is_photo = path.extension().and_then(|x| x.to_str()).is_some_and(|x| {
                        matches!(
                            x.to_ascii_lowercase().as_str(),
                            "png" | "jpg" | "jpeg" | "webp" | "gif"
                        )
                    });
                    match s.page {
                        Page::Characters if s.in_character_scope() && is_photo => {
                            s.import_character_reference(path.clone(), cx)
                        }
                        Page::Characters if s.in_character_scope() => s.load_path(path.clone(), cx),
                        Page::Dashboard => {
                            if s.standalone_workspace(cx) {
                                s.load_path(path.clone(), cx);
                            }
                        }
                        Page::Review => s.load_path(path.clone(), cx),
                        Page::Workbench => s.inspect_workbench_source(path.clone(), cx),
                        _ => {}
                    }
                }
            }))
            .flex()
            .size_full()
            .font_family("Obel Mono")
            .text_color(rgb(WHITE))
            .bg(rgb(BG))
            .flex_col()
            .child(self.tab_strip(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    // Paint the background first. It occupies the lower part
                    // of the workspace without reserving any layout space.
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .w_full()
                            .h(relative(0.55))
                            .max_h(px(345.))
                            .child(self.waves.clone()),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .size_full()
                            .p_3()
                            .gap_2()
                            .children(self.status.as_ref().map(|s| {
                                div()
                                    .p_2()
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .bg(rgb(PANEL))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .children(
                                        self.import_busy
                                            .then(|| motion::busy_bar("model-work", self.animate)),
                                    )
                                    .child(small(s.clone()))
                            }))
                            .children(entry)
                            .child(motion::enter_tracked(
                                div().flex_1().min_h_0().child(content),
                                "page-transition",
                                self.motion.page,
                                self.animate,
                                180,
                                5.0,
                                capture_page,
                            )),
                    ),
            )
            .children(live_ui)
    }
}

fn browser_tab_plate(active: bool) -> impl IntoElement {
    canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width < 17.0 || height < 4.0 { return; }
        let points = [
            (0.8, height - 0.8), (7.4, 0.8), (width - 7.4, 0.8),
            (width - 0.8, height - 0.8),
        ];
        for outline in [false, true] {
            let mut plate = if outline { PathBuilder::stroke(px(1.)) } else { PathBuilder::fill() };
            for (i, (x, y)) in points.iter().copied().enumerate() {
                let p = bounds.origin + point(px(x), px(y));
                if i == 0 { plate.move_to(p); } else { plate.line_to(p); }
            }
            plate.close();
            if let Ok(path) = plate.build() {
                let color = match (outline, active) {
                    (false, false) => PANEL,
                    (false, true) => 0x292929,
                    (true, false) => LINE,
                    (true, true) => 0x9a9a9a,
                };
                window.paint_path(path, rgb(color));
            }
        }
    })
    .size_full()
}

fn panel() -> Div {
    div()
        .flex()
        .flex_col()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
}
fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(17.))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}
fn small(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .child(text.into())
}
fn button<K: Into<gpui::ElementId>, L: Into<SharedString>>(
    id: K,
    label: L,
    selected: bool,
    cx: &mut Context<Studio>,
    callback: impl Fn(&mut Studio, &mut Context<Studio>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_1()
        .border_color(rgb(if selected { WHITE } else { LINE }))
        .text_size(px(12.))
        .bg(rgb(if selected { WHITE } else { PANEL }))
        .text_color(rgb(if selected { BG } else { WHITE }))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(if selected { 0xc6c6c6 } else { 0x272727 })))
        .child(label.into())
        .on_click(cx.listener(move |s, _, _, cx| callback(s, cx)))
}
fn tile(caption: &'static str, items: &[&str]) -> Div {
    div()
        // Keep the full caption and list inside the card in a short window.
        // The Home page scrolls; cards must not collapse to fit its viewport.
        .flex_shrink_0()
        .p_3()
        .gap_2()
        .flex()
        .flex_col()
        .justify_center()
        .bg(rgba(0x18181872))
        .child(title(caption))
        .children(items.iter().map(|s| small((*s).to_string())))
}
fn viewport(
    model: Arc<Mesh>,
    camera: Camera,
    angle: f32,
    wire: bool,
    grid: bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w < 10. || h < 10. {
                return;
            }
            let pt = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            if grid {
                for i in -10..=10 {
                    let x = w * 0.5 + i as f32 * w / 8.;
                    let mut p = PathBuilder::stroke(px(1.));
                    p.move_to(pt(w * 0.5 + (x - w * 0.5) * 0.13, h * 0.77));
                    p.line_to(pt(x.clamp(1., w - 1.), h - 1.));
                    if let Ok(p) = p.build() {
                        window.paint_path(p, rgb(0x2a2a2a));
                    }
                }
                for i in 0..6 {
                    let y = h * (0.77 + 0.22 * (i as f32 / 5.).powi(2));
                    let mut p = PathBuilder::stroke(px(1.));
                    p.move_to(pt(1., y));
                    p.line_to(pt(w - 1., y));
                    if let Ok(p) = p.build() {
                        window.paint_path(p, rgb(0x2a2a2a));
                    }
                }
            }
            let scale = w.min(h) * 0.40;
            for face in mesh::project(&model, camera, angle) {
                let mut p = if wire {
                    PathBuilder::stroke(px(0.75))
                } else {
                    PathBuilder::fill()
                };
                let [a, b, c] = face
                    .xy
                    .map(|[x, y]| pt(w * 0.5 + x * scale, h * 0.5 - y * scale));
                p.move_to(a);
                p.line_to(b);
                p.line_to(c);
                p.close();
                if let Ok(p) = p.build() {
                    window.paint_path(p, rgb(if wire { 0x929292 } else { face.tone }));
                }
            }
        },
    )
    .size_full()
}

fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "--project-mcp") {
        args.next();
        let result = match (args.next(), args.next()) {
            (Some(path), None) => project_mcp::serve(std::path::Path::new(&path)),
            _ => Err("Usage: aetherflow-desktop --project-mcp /absolute/project".into()),
        };
        if let Err(e) = result {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if args
        .peek()
        .is_some_and(|s| s == "--review-mcp" || s == "--review-mcp-job")
    {
        let mode = args.next().unwrap();
        let result = if mode == "--review-mcp" {
            args.next()
                .ok_or_else(|| "Pass an absolute workspace directory.".to_string())
                .and_then(|path| review_mcp::serve_workspace(std::path::Path::new(&path)))
        } else {
            match (
                args.next(),
                args.next().and_then(|s| s.into_string().ok()),
                args.next().and_then(|s| s.into_string().ok()),
            ) {
                (Some(path), Some(id), Some(name)) => {
                    review_mcp::serve_job(std::path::Path::new(&path), id, name)
                }
                _ => Err("Pass the MCP job directory, revision hash and name.".into()),
            }
        };
        if let Err(e) = result {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if args.peek().is_some_and(|s| s == "--offline-codex-server") {
        args.next();
        let Some(fixture) = args.next() else {
            std::process::exit(2)
        };
        if codex_bridge::offline_server(std::path::Path::new(&fixture)).is_err() {
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    let mut updates_only = false;
    let mut backend = codex_bridge::Backend::Local(PathBuf::from("codex"));
    let mut probe = false;
    let mut animate = true;
    let mut page = None;
    let mut path = None;
    let mut workspace = None;
    while let Some(arg) = args.next() {
        if arg == "--probe-codex" {
            probe = true;
        } else if arg == "--reduce-motion" {
            animate = false;
        } else if arg == "--codex-bin" || arg == "--mock-codex" {
            let Some(p) = args.next() else {
                eprintln!("Missing Codex binary or offline fixture");
                return;
            };
            let p = PathBuf::from(p);
            if !p.is_absolute() {
                eprintln!("An absolute Codex binary or fixture path is required");
                return;
            }
            backend = if arg == "--mock-codex" {
                codex_bridge::Backend::Offline(p)
            } else {
                codex_bridge::Backend::Local(p)
            };
        } else if arg == "--workspace" {
            let Some(root) = args.next() else {
                eprintln!("--workspace requires an absolute directory path");
                return;
            };
            let root = PathBuf::from(root);
            if !root.is_absolute() {
                eprintln!("--workspace requires an absolute directory path");
                return;
            }
            workspace = Some(root);
        } else if cfg!(windows) && arg == "--updates-only" {
            #[cfg(windows)]
            { updates_only = true; }
        } else if arg == "--review" {
            page = Some((Page::Review, Tab::Review));
        } else if arg == "--tools" {
            page = Some((Page::Review, Tab::Tools));
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        }
    }
    if probe {
        match codex_bridge::probe(&backend) {
            Ok(m) => println!("{m}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    #[cfg(windows)]
    if updates_only && (workspace.is_some() || path.is_some() || page.is_some()) {
        eprintln!("The updates-only window cannot open a workspace.");
        return;
    }
    let library = projects::Library::default_location();
    #[cfg(windows)]
    let library = if updates_only { None } else { library };
    let qa_workbench_seed=std::env::var_os("AETHERFLOW_QA_CHAR_INSPECT_SEED");
    let qa_workbench_config=std::env::var_os("AETHERFLOW_QA_CHAR_INSPECT_CONFIG");
    let mut startup_warning = None;
    let mut project = None;
    if let Some(root) = workspace.as_deref() {
        if projects::reserved_storage(root) {
            eprintln!("Open managed projects and backups via Projects, not --workspace.");
            return;
        }
    } else if path.is_some() || page.is_some() {
        // Preserve the standalone review CLI. Opening the normal GUI does
        // not load or migrate this or any Electron workspace.
        workspace = workspace::default_root();
    } else if let Some(library) = &library {
        match library.active() {
            Ok(Some(root)) => match projects::Project::open(&root) {
                Ok(open) => {
                    workspace = Some(open.root.clone());
                    project = Some(open);
                }
                Err(e) => startup_warning = Some(format!("Last project was not opened: {e}")),
            },
            Err(e) => startup_warning = Some(format!("Could not read the project library: {e}")),
            Ok(None) => (),
        }
    }
    let qa_reference_fixture = std::env::var_os("AETHERFLOW_QA_REFERENCE_FIXTURE").map(PathBuf::from);
    let mut qa_reference_card = None;
    let mut qa_reference_asset = None;
    if let Some(fixture) = &qa_reference_fixture {
        let lib = library.as_ref().expect("QA reference requires isolated Library");
        let open = lib.create("Reference QA").expect("create disposable QA project");
        if std::env::var_os("AETHERFLOW_QA_REFERENCE_WORKBENCH").is_some() {
            let model = assets_catalog::PendingAsset::from_path(fixture.join("fixture.glb"), assets_catalog::Kind::Prop).expect("QA asset path");
            let (assets,_) = assets_catalog::Catalog::open(&open.root).expect("read QA asset catalog")
                .import_batch(&open.root,&[model]).expect("import QA asset");
            let id=assets.active.clone().unwrap_or_else(|| assets.entries[0].id.clone());
            let (book,cid)=gallery::Gallery::open(&open.root).expect("QA gallery")
                .import(&open.root,None,&[fixture.join("fixture.png")],Some("QA artwork"),None).expect("QA art");
            let concept=book.get(&cid).expect("QA art concept");
            let reference=book.verify_concept_image(&open.root,&cid,concept.revision,&concept.images[0].sha256).expect("verify art");
            assets.attach_gallery_reference(&open.root,&id,reference).expect("link art to asset");
            qa_reference_asset=Some(id);
        } else {
            let mut roster = characters::Catalog::open(&open.root).expect("read QA roster");
            let mesh = std::fs::read(fixture.join("fixture.glb")).expect("fixture GLB");
            roster = roster.create(&open.root,"Reference Witness").expect("create QA card");
            let id = roster.active.clone().expect("select QA card");
            roster = roster.import_reference(&open.root,&id,&fixture.join("fixture.png")).expect("pin QA image");
            let card = roster.get(&id).expect("QA card");
            let card_root = card.path(&open.root);
            let review = workspace::Review::open(&card_root).expect("read review");
            review.stage(&card_root,"qa-triangle.glb",&mesh).expect("stage QA model");
            qa_reference_card=Some(id);
        }
        std::fs::write(fixture.join("root.txt"),open.root.to_string_lossy().as_bytes()).expect("QA path");
        workspace=Some(open.root.clone());
        project=Some(open);
    }
    if let Some(seed)=qa_workbench_seed {
        let lib=library.as_ref().expect("QA Workbench needs isolated Library");
        let open=lib.restore(std::path::Path::new(&seed)).expect("restore exact QA Character");
        workspace=Some(open.root.clone());
        project=Some(open);
    }
    Application::new().run(move |cx: &mut App| {
        notebook_ui::keys(cx);
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ObelMono-VF.ttf"
            )))])
            .expect("register Obel Mono");
        let bounds = Bounds::centered(None, size(px(1400.), px(860.)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("AetherFlow Desktop / Preview".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1040.), px(650.))),
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|cx| {
                    let animate = animate && library.as_ref()
                        .and_then(|library| library.motion_enabled().ok())
                        .unwrap_or(true);
                    let mut studio = Studio::new(path, page, workspace, backend, animate, cx);
                    studio.setup_projects(library, project, startup_warning);
                    if let Some(id) = qa_reference_asset {
                        studio.activate_asset(&id,cx);
                        studio.page=Page::Review;
                        studio.tab=Tab::Review;
                        studio.select(Slot::Current,cx);
                    }
                    if let Some(id) = qa_reference_card {
                        studio.activate_character(&id,cx);
                        studio.open_card_review(cx);
                    }
                    if let Some(output)=qa_workbench_config {
                        studio.open_production(cx);
                        let cfg=studio.temporary_navigation_config(cx).expect("QA native window navigation");
                        std::fs::write(output,cfg).expect("save temporary QA port in private runner directory");
                    }
                    #[cfg(windows)]
                    {
                        studio.updates_only = updates_only;
                        if updates_only {
                            studio.page = Page::Settings;
                            studio.language = projects::Library::default_location()
                                .and_then(|library| library.language().ok()).unwrap_or_default();
                        }
                        if native_update_windows::installed_version().is_some() {
                            studio.check_native_update(cx);
                        }
                    }
                    studio
                })
            },
        )
        .expect("open the native AetherFlow window");
        cx.activate(true);
    });
}
