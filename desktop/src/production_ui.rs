use crate::{
    LINE, PANEL, WHITE, Page, PathAction, Studio, button, glb,
    model_surface::ModelSurface,
    notebook_ui::Editor,
    panel,
    production::{
        self, AssemblyReview, LocalReferenceFiles, MeshHistory, ReturnHistory, ReturnReview, Route,
        Slot, UserMeshZip, ViewPromptEdit, ViewPromptScope, VisibleViewPrompt, VisibleViewPrompts,
    },
    raster, small, title,
};
use gpui::{
    Context, Div, Entity, ExternalPaths, ObjectFit, PathPromptOptions, RenderImage, SharedString,
    Subscription, div, img, prelude::*, px, rgb,
};
use std::{path::{Path,PathBuf}, sync::Arc};
mod character_workbench;
mod character_reference_plan;
mod color_correction;
mod depth_views;
mod session_header;
mod source_refresh;
mod texture_package_copy;

#[derive(Default)]
pub struct ProductionUi {
    root: Option<PathBuf>,
    route: Route,
    session_header: session_header::State,
    chosen: usize,
    review: Option<Slot>,
    group_preview: Option<production::GroupPreview>,
    preview: Option<Entity<ModelSurface>>,
    assembly_view: Option<bool>,
    assembly_review: Option<AssemblyReview>,
    fit_draft: Option<(AssemblyReview, bool)>,
    return_preview: Option<ReturnReview>,
    return_history: Option<Slot>,
    return_history_preview: Option<ReturnHistory>,
    rig_view: bool,
    texture_view: Option<bool>,
    character_workbench: character_workbench::State,
    character_plan: character_reference_plan::State,
    source_refresh: source_refresh::State,
    weights_view: bool,
    rigged_join_view: Option<(String,Entity<ModelSurface>)>,
    final_view: bool,
    pub card_final: Option<PathBuf>,
    pub(crate) card_continue: Option<(PathBuf, CardContinue)>,
    confirm: bool,
    confirm_fit_repair: bool,
    group: usize,
    overview: usize,
    note: Option<String>,
    pub(crate) zip: Option<Arc<UserMeshZip>>,
    pub(crate) mesh_history: Option<MeshHistory>,
    view_history: Option<ViewHistory>,
    depth_preview: Option<depth_views::Panel>,
    color_correction: Option<color_correction::Panel>,
    depth_path: Option<depth_views::Intake>,
    depth_handoff_path: Option<depth_views::HandoffIntent>,
    retired_view_images: Vec<Arc<RenderImage>>,
    view_prompt_job: Arc<()>,
    view_prompts: Option<(ViewPromptScope, VisibleViewPrompts)>,
    view_prompt_notice: Option<String>,
    view_prompt_draft: Option<ViewPromptDraft>,
    reference_job: Arc<()>,
    local_references: Option<(ViewPromptScope, Slot, LocalReferenceFiles)>,
    group_package_job: Arc<()>,
    group_package_busy: bool,
    group_package_status: Option<Result<Vec<Result<LocalReferenceFiles, String>>, String>>,
    group_package_note: Option<String>,
    group_package_copy: texture_package_copy::State,
}

struct ViewHistory {
    scope: ViewPromptScope,
    slot: Slot,
    epoch: Arc<()>,
    shown: Option<(usize, Arc<RenderImage>)>,
    texture_lineage: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum DepthReferenceAction {
    OpenFolder,
    CopyColor,
    CopyStyle,
}

#[derive(Clone, Copy)]
enum LocalReferenceAction {
    Show,
    Hide,
    OpenFolder,
    CopyFile(usize),
}

struct ViewPromptDraft {
    scope: ViewPromptScope,
    target: ViewPromptEdit,
    editor: Entity<Editor>,
    _subscription: Subscription,
    saving: bool,
    focus_pending: bool,
    error: Option<String>,
}

impl ViewPromptDraft {
    fn clean(&self, cx: &Context<Studio>) -> bool {
        let editor = self.editor.read(cx);
        !editor.is_composing()
            && editor.text.trim() == self.target.original.as_deref().unwrap_or("")
    }
}

impl ProductionUi {
    pub(crate) fn live_steps(&self, workspace: Option<&std::path::Path>) -> serde_json::Value {
        if self.root.as_deref() != workspace || workspace.is_none() {
            return serde_json::Value::Null;
        }
        let key = |i: usize| production::STEPS.get(i).map(|s|s.0);
        serde_json::json!({
            "visibleStepKey":key(self.chosen),
            "loadedSavedStepKey":key(self.route.completed),
            "loadedRevision":self.route.revision,
            "completed":self.route.completed,
        })
    }


    pub(crate) fn clear_session_header(&mut self) {
        self.session_header = Default::default();
    }

    pub(crate) fn clear_view_prompts(&mut self) {
        self.clear_character_plan();
        self.source_refresh = Default::default();
        self.close_color_correction();
        self.view_prompt_job = Arc::new(());
        self.view_prompts = None;
        self.view_prompt_notice = None;
        self.view_prompt_draft = None;
        self.reference_job = Arc::new(());
        self.local_references = None;
        self.group_package_job = Arc::new(());
        self.group_package_busy = false;
        self.group_package_status = None;
        self.group_package_note = None;
        self.group_package_copy = Default::default();
        self.close_view_history();
        self.close_depth_review();
        self.depth_path = None;
        self.depth_handoff_path = None;
    }

    fn close_view_history(&mut self) {
        if let Some((_, image)) = self.view_history.take().and_then(|h| h.shown) {
            self.retired_view_images.push(image);
        }
        if self.depth_preview.as_ref().is_some_and(|pane|pane.history.is_some()) {
            self.close_depth_review();
        }
    }

    pub(crate) fn release_view_history_images(&mut self, window: &mut gpui::Window) {
        for image in self.retired_view_images.drain(..) {
            let _ = window.drop_image(image);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CardContinue {
    Standalone,
    Production { revision: u64, step: usize },
    Unavailable,
}

impl CardContinue {
    pub(crate) fn uses_production(&self) -> bool {
        !matches!(self, Self::Standalone)
    }

    pub(crate) fn action_detail(&self) -> Option<String> {
        match *self {
            Self::Standalone => None,
            Self::Production { step, .. } => Some(production::STEPS.get(step).map_or(
                "Production complete".into(), |row|format!("Resume: {}",row.1))),
            Self::Unavailable => Some("Saved route needs attention".into()),
        }
    }
}

enum Job {
    Ingest(Slot, PathBuf),
    IngestDepth(ViewPromptScope, Slot, PathBuf),
    SetHeadHair(ViewPromptScope, production::HeadHairMode),
    IngestMeshFbx(Slot, PathBuf),
    IngestMeshObj(Slot, PathBuf),
    IngestMeshGltf(Slot, PathBuf),
    OpenMeshZip(Slot, PathBuf),
    ChooseMeshZip(Arc<UserMeshZip>, String),
    RestoreMeshVersion(MeshHistory, usize, String),
    RestoreViewVersion(ViewPromptScope, Slot, usize, String, Option<String>),
    RejectMeshVersion(MeshHistory, usize, String),
    RejectTextureVersion(ViewPromptScope, Slot, usize, String, String),
    AcceptTextureVersion(ViewPromptScope, Slot, usize, String, String),
    Handoff(PathBuf),
    DepthHandoff(ViewPromptScope, PathBuf),
    ContinueTexturePackages(ViewPromptScope),
    Inventory,
    GroupAssignment(PathBuf),
    ExportInventory(PathBuf),
    Advance,
    Reopen(usize),
    RepairHeadFit,
    Preview(Slot),
    PreviewGroup(production::GroupPreview),
    Assemble,
    PreviewReturn(ReturnReview),
    PreviewReturnHistory(ReturnHistory),
    RestoreReturnHistory(ReturnHistory),
    AcceptReturn(ReturnReview),
    RejectReturn(ReturnReview),
    PrepareRigSource,
    ReceiveRig(PathBuf),
    RestoreRigReturn(String),
    AuditRigReturn(String),
    ScanTextures,
    RepairTexture(Option<(usize, PathBuf)>),
    PreviewTexture(bool),
    ExportTexture(PathBuf),
    CleanupWeights(bool),
    PreviewWeights,
    PreviewRiggedJoin(String),
    UseJoinedWeightInput(Option<String>),
    ExportWeights(PathBuf),
    PrepareFinal,
    PreviewFinal,
    ExportFinal(PathBuf),
    ExportFinalFbx(PathBuf),
    ExportFinalObj(PathBuf),
    PreviewRig,
    ExportRigEvidence(PathBuf),
    OpenFitDraft,
    Fit(production::FitTransform, AssemblyReview),
    PreviewAssembly(bool),
    AcceptAssembly(AssemblyReview),
    ExportAssembly(PathBuf),
}
enum Output {
    State(Route, String),
    ChooseZip(Arc<UserMeshZip>),
    Preview(Slot, Box<glb::Scene>),
    GroupPreview(production::GroupPreview, Box<glb::Scene>),
    ReturnPreview(ReturnReview, Box<glb::Scene>),
    ReturnHistoryPreview(ReturnHistory, Box<glb::Scene>),
    AssemblyPreview(bool, Option<AssemblyReview>, Box<glb::Scene>),
    HeadFitDraft(
        AssemblyReview,
        Box<glb::Scene>,
        Option<production::HeadFitPreview>,
    ),
    RigPreview(Box<glb::Scene>),
    TexturePreview(bool, Box<glb::Scene>),
    WeightsPreview(Box<glb::Scene>),
    RiggedJoinPreview(String,Box<glb::Scene>),
    FinalPreview(Box<glb::Scene>),
}

impl Studio {
    /// Only a selected saved model in its exact visible stage is an overlay
    /// target. Never reuse it for a 2D image, live draft or texture editing.
    pub(super) fn production_reference_owner(&self, root: &Path) -> Option<(String, String, String)> {
        let ui = &self.production_ui;
        if self.page != Page::Production || self.import_busy || self.chat.busy()
            || ui.preview.is_none() || !self.in_character_scope()
            || self.project.as_ref()?.root != root
        {
            return None;
        }
        let card = self.catalog.selected()?;
        if ui.root.as_ref() != Some(&card.path(root)) { return None; }
        if matches!(ui.chosen,7|8) {
            let pin=self.current_group_preview()?;
            return Some((card.id.clone(),format!("{}:group:{}:{}",ui.route.revision,pin.phase,pin.group_id),
                pin.model_sha256.clone()));
        }
        // The route clears the model surface on revision or stage changes.
        // Only the visible pane may contribute a saved, exact model identity.
        let (key, file) = match ui.chosen {
            4 | 6 => {
                let slot=ui.review?;
                if !matches!(slot, Slot::Mesh(..)) || slot.phase()!=ui.chosen { return None; }
                let file=ui.route.get(slot)?;
                if file.triangles.is_none_or(|count|count==0) { return None; }
                (slot.key(), file)
            }
            9 if ui.fit_draft.is_none() => {
                if let Some(fitted)=ui.assembly_view {
                    match fitted {
                        false => ("textured-assembly".into(), &ui.route.assembly()?.preview),
                        true => ("fitted-assembly".into(), &ui.route.fitted()?.preview),
                    }
                } else if let Some(pin)=&ui.return_history_preview {
                    if ui.return_history!=Some(pin.slot) || ui.route.completed!=9
                        || ui.route.return_history_pin(pin.slot,pin.version,root,&self.project.as_ref()?.info.id,&card.id).as_ref()!=Some(pin) {
                        return None;
                    }
                    let (_,file)=ui.route.return_history(pin.slot).find(|(index,_)|*index==pin.version)?;
                    (format!("return-history:{}:{}",pin.slot.key(),pin.version),file)
                } else {
                    let pin=ui.return_preview.as_ref()?;
                    if ui.return_history.is_some() || ui.route.completed!=9
                        || ui.route.return_review(pin.slot).as_ref()!=Some(pin) {return None;}
                    (format!("return-current:{}",pin.slot.key()),ui.route.get(pin.slot)?)
                }
            }
            13 if !self.showing_character_correction() => {
                let after=ui.texture_view?;
                let file=match ui.route.texture_candidate() {
                    Some(c) if after=>&c.preview,
                    Some(c)=>&c.before_preview,
                    None if !after=>ui.route.texture_preview()?,
                    None=>return None,
                };
                ((if after {"texture-after"} else {"texture-before"}).into(),file)
            }
            12 if ui.rig_view => ("returned-rig".into(), &ui.route.returned_rig()?.preview),
            14 if ui.weights_view => ("weight-candidate".into(), &ui.route.weight_candidate()?.preview),
            15 if ui.final_view => ("final-glb".into(), &ui.route.final_candidate()?.glb),
            _ => return None,
        };
        if file.extension!="glb" || !crate::characters::valid_digest(&file.sha256) { return None; }
        Some((card.id.clone(),format!("{}:{key}",ui.route.revision),file.sha256.clone()))
    }

    fn production_scope(&self) -> Option<(PathBuf, String, Vec<String>)> {
        let root = &self.project.as_ref()?.root;
        let ch = self.catalog.selected()?;
        let source = ch
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect();
        Some((ch.path(root), ch.name.clone(), source))
    }

    /// One pure, explicit presentation route for an already active card.
    /// No Catalog::select, stage update, candidate adoption, or session start.
    pub(crate) fn mount_checked_production_step(
        &mut self, character: &str, expected_revision: u64, step: &str, cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.mount_checked_character_route(character,expected_revision,Some(step),cx)
    }

    pub(crate) fn mount_checked_character_route(
        &mut self, character: &str, expected_revision: u64, step: Option<&str>, cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.page != Page::Characters || self.import_busy || self.chat.busy()
            || self.entry.is_some() || !self.in_character_scope()
        {
            return Err("Open the exact Character before requesting a production step.".into());
        }
        let root = self.catalog_root.as_ref().ok_or("Project is closed.")?;
        let current = crate::characters::Catalog::open(root)?;
        let card = current.selected().filter(|c| c.id == character)
            .ok_or("The exact Character is not selected in the project.")?;
        let shown = self.catalog.selected().filter(|c| c.id == character && c.generation() == card.generation())
            .ok_or("The visible Character changed. Reopen Characters.")?;
        let path = shown.path(root);
        let source_pins = step.is_none().then(|| shown.references.iter()
            .map(|r|r.digest().to_owned()).collect::<Vec<_>>());
        if self.workspace.as_ref() != Some(&path) || !self.can_leave_prompt_editor(cx) {
            return Err("The exact Character editor is not ready.".into());
        }
        let root = self.catalog_root.as_ref().ok_or("Project is closed.")?;
        let route = Route::read_owned_review_route(root, character)?;
        if route.revision != expected_revision {
            return Err("The Character production revision changed.".into());
        }
        let index = if let Some(step)=step {
            production::STEPS.iter().position(|row| row.0 == step)
                .filter(|&i| i <= route.completed)
                .ok_or("That step is not an available current or earlier production step.")?
        } else {
            route.check_source(source_pins.as_deref().unwrap_or_default())?;
            route.completed
        };
        if let Some(surface) = self.production_ui.preview.take() {
            self.retired = Some(surface);
        }
        self.production_ui.close_view_history();
        self.production_ui.close_color_correction();
        let retired_view_images = std::mem::take(&mut self.production_ui.retired_view_images);
        self.production_ui = ProductionUi {
            root: Some(path), route, chosen:index, retired_view_images, ..Default::default()
        };
        self.page = Page::Production;
        self.status = None;
        self.load_view_prompts(cx);
        self.refresh_session_header();
        cx.notify();
        Ok(())
    }

    pub fn open_production(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.page = Page::Production;
        self.entry = None;
        self.status = None;
        self.refresh_production(cx);
    }

    pub(crate) fn can_leave_prompt_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let ui = &mut self.production_ui;
        if let Some(draft) = ui.view_prompt_draft.as_ref()
            && (draft.saving || !draft.clean(cx))
        {
            ui.view_prompt_notice = Some(
                if draft.saving {
                    "Wait for the prompt to finish saving."
                } else {
                    "Save or cancel the prompt before leaving this slot."
                }
                .into(),
            );
            cx.notify();
            return false;
        }
        true
    }

    fn refresh_production(&mut self, cx: &mut Context<Self>) {
        if let Some((_,surface))=self.production_ui.rigged_join_view.take(){
            self.retired=Some(surface);
        }
        if !self.can_leave_prompt_editor(cx) {
            return;
        }

        self.cancel_head_fit_draft(cx);
        self.production_ui.clear_character_workbench();
        self.production_ui.clear_session_header();
        if let Some((root, _, _)) = self.production_scope() {
            if let Some(surface) = self.production_ui.preview.take() {
                self.retired = Some(surface);
            }
            self.production_ui.assembly_view = None;
            self.production_ui.assembly_review = None;
            self.production_ui.return_preview = None;
            self.production_ui.return_history = None;
            self.production_ui.return_history_preview = None;
            self.production_ui.rig_view = false;
            self.production_ui.texture_view = None;
            self.production_ui.weights_view = false;
            self.production_ui.final_view = false;
            self.production_ui.confirm = false;
            self.production_ui.confirm_fit_repair = false;
            self.production_ui.zip = None;
            self.production_ui.mesh_history = None;
            if self.production_ui.root.as_ref() != Some(&root) {
                self.production_ui.close_view_history();
                self.production_ui.close_color_correction();
                self.production_ui = ProductionUi {
                    root: Some(root.clone()),
                    retired_view_images: std::mem::take(
                        &mut self.production_ui.retired_view_images,
                    ),
                    ..Default::default()
                };
            }
            self.production_ui.clear_view_prompts();
            match Route::open(&root) {
                Ok(route) => {
                    let ui = &mut self.production_ui;
                    // A newer Stage 10 return can supersede the last review notice.
                    // Reopening the same revision still keeps its current feedback.
                    if ui.route.completed == 9
                        && route.completed == 9
                        && route.revision > ui.route.revision
                    {
                        ui.note = None;
                    }
                    ui.chosen = route.completed;
                    ui.route = route;
                    self.load_view_prompts(cx);
                    self.refresh_session_header();
                }
                Err(e) => self.production_ui.note = Some(e),
            }
        }
        cx.notify();
    }

    fn active_view_prompt_scope(&self) -> Option<ViewPromptScope> {
        let ui = &self.production_ui;
        if self.page != Page::Production
            || ui.chosen != ui.route.completed
            || !matches!(ui.chosen, 1 | 8)
            || self.import_busy
            || self.chat.busy()
        {
            return None;
        }
        let (project, card) = self.project.as_ref().zip(self.catalog.selected())?;
        if ui.root.as_ref() != Some(&card.path(&project.root)) {
            return None;
        }
        Some(ViewPromptScope {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: card.id.clone(),
            revision: ui.route.revision,
            texture_group: if ui.chosen == 8 {
                let groups = &ui.route.group_run()?.groups;
                Some(
                    groups
                        .get(ui.group.min(groups.len().saturating_sub(1)))?
                        .id
                        .clone(),
                )
            } else {
                None
            },
            source: card
                .references
                .iter()
                .map(|r| r.digest().to_owned())
                .collect(),
        })
    }

    fn head_hair_controls(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        use production::HeadHairMode::{ReferenceFaithful, Simplified};
        let current = self.production_ui.route.head_hair_mode();
        let editing = self.production_ui.view_prompt_draft.is_some();
        let scope = (!editing).then(|| self.active_view_prompt_scope()).flatten();
        let mut choices = div().flex().flex_wrap().items_center().gap_2()
            .child(small("Head Color hairstyle"));
        if let Some(scope) = scope {
            for (id, mode) in [
                ("guided-head-hair-simplified", Simplified),
                ("guided-head-hair-reference-faithful", ReferenceFaithful),
            ] {
                let expected = scope.clone();
                choices = choices.child(button(id, mode.label(), current == Some(mode), cx, move |studio, cx| {
                    if studio.active_view_prompt_scope().as_ref() == Some(&expected)
                        && studio.production_ui.view_prompt_draft.is_none()
                        && studio.production_ui.route.head_hair_mode() != Some(mode)
                    {
                        studio.production_job(Job::SetHeadHair(expected.clone(), mode), cx);
                    }
                }));
            }
        }
        panel().id("guided-head-hair-settings").p_2().gap_1().flex_shrink_0().child(choices)
            .child(small(current.map_or_else(
                || "No hair mode selected. Existing prompts are unchanged.".to_owned(),
                |mode| format!("Selected: {} · for Head Color prompts only.", mode.label()),
            )).id("guided-head-hair-status"))
            .child(small(if editing {
                "Save or cancel the open prompt before changing the hairstyle."
            } else {
                "Simplified joins thin strands and closes small gaps. Match reference keeps major locks and texture. Neither changes saved images or Depth."
            }))
    }

    fn load_view_prompts(&mut self, cx: &mut Context<Self>) {
        self.production_ui.clear_view_prompts();
        if self.production_ui.chosen == 0 {
            self.character_plan_job(character_reference_plan::Job::Status, cx);
            return;
        }
        let Some(scope) = self.active_view_prompt_scope() else {
            return;
        };
        if scope.texture_group.is_some() {
            self.check_group_packages(scope.clone(), cx);
        }
        let epoch = self.production_ui.view_prompt_job.clone();
        let work = scope.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work.visible() });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.view_prompt_job) || current.as_ref() != Some(&scope) {
                    return;
                }
                match result {
                    Ok(prompts) => ui.view_prompts = Some((scope, prompts)),
                    Err(err) => ui.view_prompt_notice = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_view_prompt_editor(&mut self, slot: Slot, cx: &mut Context<Self>) {
        if self.production_ui.view_prompt_draft.is_some() || self.production_ui.color_correction.is_some() {
            return;
        }
        let Some(scope) = self.active_view_prompt_scope() else {
            return;
        };
        let ui = &mut self.production_ui;
        ui.view_prompt_job = Arc::new(()); // Opening a draft cancels an in-flight row copy.
        ui.view_prompt_notice = None;
        let epoch = ui.view_prompt_job.clone();
        let work = scope.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work.edit_target(slot) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.view_prompt_job) || current.as_ref() != Some(&scope) {
                    return;
                }
                match result {
                    Ok(target) => {
                        let editor = cx.new(|cx| {
                            let mut editor = Editor::plain(
                                target.original.clone().unwrap_or_default(),
                                production::MAX_PROMPT,
                                cx,
                            );
                            if matches!(slot, Slot::View(..)) {
                                // Fit the first frame before its viewport has been measured.
                                editor.width = px(480.);
                            }
                            editor
                        });
                        let subscription = cx.observe(&editor, |_, _, cx| cx.notify());
                        ui.view_prompt_draft = Some(ViewPromptDraft {
                            scope,
                            target,
                            editor,
                            _subscription: subscription,
                            saving: false,
                            focus_pending: true,
                            error: None,
                        });
                    }
                    Err(err) => ui.view_prompt_notice = Some(format!("Cannot edit prompt. {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn focus_view_prompt_editor(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.production_ui.view_prompt_draft.as_mut()
            && std::mem::take(&mut draft.focus_pending)
        {
            let focus = draft.editor.read(cx).focus.clone();
            window.defer(cx, move |window, _| window.focus(&focus));
        }
    }

    fn cancel_view_prompt_editor(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.production_ui;
        if ui.view_prompt_draft.as_ref().is_some_and(|d| !d.saving) {
            ui.view_prompt_job = Arc::new(());
            ui.view_prompt_draft = None;
            cx.notify();
        }
    }

    fn save_view_prompt_editor(&mut self, cx: &mut Context<Self>) {
        let current = self.active_view_prompt_scope();
        let ui = &mut self.production_ui;
        let Some(draft) = ui.view_prompt_draft.as_mut() else {
            return;
        };
        if draft.saving
            || draft.clean(cx)
            || draft.editor.read(cx).is_composing()
            || current.as_ref() != Some(&draft.scope)
        {
            return;
        }
        let text = draft.editor.read(cx).text.to_string();
        draft.saving = true;
        draft.error = None;
        ui.view_prompt_job = Arc::new(());
        let epoch = ui.view_prompt_job.clone();
        let scope = draft.scope.clone();
        let target = draft.target.clone();
        let slot = target.slot;
        let work = scope.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work.save_edit(&target, &text) });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.view_prompt_job) || current.as_ref() != Some(&scope) {
                    return;
                }
                match result {
                    Ok(route) => {
                        ui.route = route;
                        studio.load_view_prompts(cx);
                        studio.production_ui.view_prompt_notice =
                            Some(format!("Saved prompt for {}.", slot.key()));
                    }
                    Err(err) => {
                        if let Some(draft) = ui.view_prompt_draft.as_mut() {
                            draft.saving = false;
                            draft.error = Some(err);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn local_reference_toggle(
        &self,
        slot: Slot,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let scope = self.active_view_prompt_scope()?;
        let ui = &self.production_ui;
        if ui.view_prompt_draft.is_some() {
            return None;
        }
        let shown = ui
            .local_references
            .as_ref()
            .is_some_and(|(pin, shown, _)| pin == &scope && *shown == slot);
        Some(
            button(
                SharedString::from(format!("local-ref-show-{}", slot.key())),
                if shown {
                    "Hide references"
                } else {
                    "Reference files"
                },
                false,
                cx,
                move |s, cx| {
                    s.use_local_references(
                        slot,
                        if shown {
                            LocalReferenceAction::Hide
                        } else {
                            LocalReferenceAction::Show
                        },
                        cx,
                    )
                },
            )
            .into_any_element(),
        )
    }

    fn local_reference_panel(&self, slot: Slot, cx: &mut Context<Self>) -> Option<Div> {
        let scope = self.active_view_prompt_scope()?;
        let ui = &self.production_ui;
        let (pin, shown, files) = ui.local_references.as_ref()?;
        if ui.view_prompt_draft.is_some() || pin != &scope || *shown != slot {
            return None;
        }
        let mut references = panel().p_2().gap_1().flex_shrink_0().child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(small(format!("Exact reference images · {}", slot.key())))
                .child(button(
                    "local-ref-open",
                    "Open reference folder",
                    false,
                    cx,
                    move |s, cx| s.use_local_references(slot, LocalReferenceAction::OpenFolder, cx),
                )),
        );
        for (index, (label, _)) in files.files.iter().enumerate() {
            references = references.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(small(label.clone())))
                    .child(button(
                        SharedString::from(format!("local-ref-copy-{index}")),
                        "Copy file path",
                        false,
                        cx,
                        move |s, cx| {
                            s.use_local_references(slot, LocalReferenceAction::CopyFile(index), cx)
                        },
                    )),
            );
        }
        Some(references)
    }

    fn use_local_references(
        &mut self,
        slot: Slot,
        action: LocalReferenceAction,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.active_view_prompt_scope() else {
            return;
        };
        let ui = &mut self.production_ui;
        if ui.view_prompt_draft.is_some() {
            return;
        }
        if matches!(action, LocalReferenceAction::Hide) {
            ui.local_references = None;
            ui.reference_job = Arc::new(());
            cx.notify();
            return;
        }
        let expected = match action {
            LocalReferenceAction::Show => {
                ui.local_references = None;
                None
            }
            _ => {
                let Some((pin, shown, files)) = &ui.local_references else {
                    return;
                };
                if pin != &scope || *shown != slot {
                    return;
                }
                Some(files.lineage.clone())
            }
        };
        ui.reference_job = Arc::new(());
        ui.view_prompt_notice = None;
        let epoch = ui.reference_job.clone();
        let task = cx.background_executor().spawn({
            let work = scope.clone();
            async move {
                match slot {
                    Slot::Texture(..) => {
                        work.prepare_texture_reference_files(slot, expected.as_deref())
                    }
                    _ => work.prepare_color_reference_files(slot, expected.as_deref()),
                }
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.reference_job)
                    || current.as_ref() != Some(&scope)
                    || ui.view_prompt_draft.is_some()
                {
                    return;
                }
                ui.view_prompt_notice = match result {
                    Ok((files, _guards)) => match action {
                        LocalReferenceAction::Hide => None,
                        LocalReferenceAction::Show => {
                            ui.local_references = Some((scope, slot, files));
                            None
                        }
                        LocalReferenceAction::OpenFolder => {
                            cx.open_with_system(&files.directory);
                            Some(format!("Opened reference folder for {}.", slot.key()))
                        }
                        LocalReferenceAction::CopyFile(index) => {
                            let text = files.files.get(index).and_then(|(_, path)| path.to_str());
                            Some(if let Some(text) = text {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                                format!("Copied reference file path for {}.", slot.key())
                            } else {
                                "This file path cannot be copied. Open the reference folder instead.".into()
                            })
                        }
                    },
                    Err(err) => {
                        ui.local_references = None;
                        Some(format!("References not prepared. {err}"))
                    }
                };
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn use_depth_references(
        &mut self,
        slot: Slot,
        action: DepthReferenceAction,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.active_view_prompt_scope() else {
            return;
        };
        let ui = &mut self.production_ui;
        if ui.view_prompt_draft.is_some() {
            return;
        }
        ui.reference_job = Arc::new(());
        ui.view_prompt_notice = None;
        let epoch = ui.reference_job.clone();
        let task = cx.background_executor().spawn({
            let work = scope.clone();
            async move { work.prepare_depth_reference_files(slot) }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.reference_job)
                    || current.as_ref() != Some(&scope)
                    || ui.view_prompt_draft.is_some()
                {
                    return;
                }
                ui.view_prompt_notice = Some(match result {
                    Ok((files, _guards)) => {
                        match action {
                            DepthReferenceAction::OpenFolder => {
                                cx.open_with_system(&files.directory);
                                format!("Opened reference folder for {}.", slot.key())
                            }
                            DepthReferenceAction::CopyColor | DepthReferenceAction::CopyStyle => {
                                let path = if matches!(action, DepthReferenceAction::CopyColor) {
                                    files.color
                                } else {
                                    files.style
                                };
                                if let Some(text) = path.to_str() {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                                    format!("Copied reference file path for {}.", slot.key())
                                } else {
                                    "This file path cannot be copied. Open the reference folder instead.".into()
                                }
                            }
                        }
                    }
                    Err(err) => format!("References not prepared. {err}"),
                });
                cx.notify();
            });
        }).detach();
    }

    fn copy_view_prompt(
        &mut self,
        scope: ViewPromptScope,
        expected: VisibleViewPrompt,
        cx: &mut Context<Self>,
    ) {
        let current = self.active_view_prompt_scope();
        let ui = &mut self.production_ui;
        if current.as_ref() != Some(&scope)
            || ui
                .view_prompt_draft
                .as_ref()
                .is_some_and(|draft| !draft.clean(cx) || draft.saving)
            || ui.color_correction.is_some()
            || !ui
                .view_prompts
                .as_ref()
                .is_some_and(|(pin, prompts)| pin == &scope && prompts.current.contains(&expected))
        {
            return;
        }
        ui.view_prompt_notice = None;
        ui.view_prompt_job = Arc::new(());
        let epoch = ui.view_prompt_job.clone();
        let (work, target) = (scope.clone(), expected.clone());
        let task = cx
            .background_executor()
            .spawn(async move { work.checked_copy(&target) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.view_prompt_job)
                    || current.as_ref() != Some(&scope)
                    || ui
                        .view_prompt_draft
                        .as_ref()
                        .is_some_and(|draft| !draft.clean(cx) || draft.saving)
                    || !ui.view_prompts.as_ref().is_some_and(|(pin, prompts)| {
                        pin == &scope && prompts.current.contains(&expected)
                    })
                {
                    return;
                }
                match result {
                    Ok((text, proof)) => {
                        match proof.recheck(&scope.root) {
                            Ok(()) => {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                ui.view_prompt_notice = Some(format!("Copied prompt for {}.", expected.slot.key()));
                            }
                            Err(error) => {
                                ui.view_prompts = None;
                                ui.view_prompt_notice = Some(format!("Prompt not copied. {error}"));
                            }
                        }
                    }
                    Err(err) => {
                        ui.view_prompts = None;
                        ui.view_prompt_notice = Some(format!("Prompt not copied. {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Discover a resume point without creating or fixing any route file.
    /// This result is re-read on click, never inferred from a Review GLB.
    pub(crate) fn read_selected_card_continue(&self) -> Option<(PathBuf, CardContinue, Option<Route>)> {
        let project = self.project.as_ref()?;
        let shown = self.catalog.selected()?;
        let folder = shown.path(&project.root);
        let unavailable = || Some((folder.clone(),CardContinue::Unavailable,None));
        let Ok((active, header)) = crate::projects::inspect_project(&project.root) else {return unavailable()};
        if active!=project.root || header.id!=project.info.id {return unavailable();}
        let Ok(catalog)=crate::characters::Catalog::open(&project.root) else {return unavailable()};
        if catalog.selected()!=Some(shown) {return unavailable();}
        let relative = Path::new("characters").join(&shown.id).join(production::INDEX);
        match crate::projects::checked(&project.root,&relative) {
            Ok(None) => Some((folder,CardContinue::Standalone,None)),
            Ok(Some(m)) if m.is_file() => {
                let Ok(route)=Route::read_owned_review_route(&project.root,&shown.id) else {return unavailable()};
                let inputs=shown.references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
                if route.check_source(&inputs).is_err() {return unavailable();}
                Some((folder,CardContinue::Production{revision:route.revision,step:route.completed},Some(route)))
            }
            _=>unavailable(),
        }
    }

    pub fn refresh_character_final(&mut self) {
        let saved = self.read_selected_card_continue();
        self.production_ui.card_continue=saved.as_ref().map(|(folder,route,_)|(folder.clone(),route.clone()));
        self.production_ui.card_final=saved.and_then(|(folder,_,route)|{
            let route=route?;
            (route.completed==production::IMPLEMENTED && route.final_candidate().is_some())
                .then_some(folder)
        });
    }

    fn production_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let from_card = self.page == Page::Characters && matches!(job, Job::ExportFinal(_));
        if (self.page != Page::Production && !from_card)
            || (self.production_ui.fit_draft.is_some() && !matches!(job, Job::Fit(..)))
            || (matches!(job, Job::Advance) && self.production_ui.source_refresh.busy())
            || self.import_busy
            || self.chat.busy()
            || !self.can_leave_prompt_editor(cx)
        {
            return;
        }
        let Some((scope, _, source)) = self.production_scope() else {
            return;
        };
        let managed = self
            .project
            .as_ref()
            .zip(self.catalog.selected())
            .map(|(p, ch)| (p.root.clone(), p.info.id.clone(), ch.id.clone()));
        self.production_ui.zip = None;
        self.production_ui.mesh_history = None;
        let root = scope.clone();
        let initial = if from_card {
            Route::open(&scope)
        } else {
            Ok(self.production_ui.route.clone())
        };
        let source_plan = matches!(job, Job::Advance).then(|| self.character_plan_scope()).flatten();
        self.production_ui.cancel_character_editor_open();
        self.cancel_head_fit_draft(cx);
        self.entry = None;
        self.production_ui.confirm = false;
        self.production_ui.confirm_fit_repair = false;
        self.production_ui.clear_view_prompts();
        self.status = Some("Working on the selected production files…".into());
        self.import_busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let initial = initial?;
            if !matches!(job, Job::Reopen(_)) {
                initial.check_source(&source)?;
            }
            match job {
                Job::SetHeadHair(scope, mode) => {
                    let route = scope.save_head_hair_mode(&initial, mode)
                        .map_err(depth_views::native_scope_error)?;
                    Ok(Output::State(route, format!("{} saved for Head Color prompts. Existing images did not change.", mode.label())))
                }
                Job::RestoreViewVersion(scope, slot, index, hash, lineage) => {
                    let route = scope.restore_view_version(slot, index, &hash, lineage.as_deref())?;
                    Ok(Output::State(route, format!("Version {} restored to {} for review. Stage not approved.", index + 1, initial.slot_label(slot))))
                }
                Job::AcceptTextureVersion(scope, slot, index, hash, partition) => {
                    let route = scope.accept_texture_version(slot, index, &hash, &partition)?;
                    Ok(Output::State(route, format!("{} accepted.", initial.slot_label(slot))))
                }
                Job::RejectTextureVersion(scope, slot, index, hash, partition) => {
                    let route = scope.reject_texture_version(slot, index, &hash, &partition)?;
                    Ok(Output::State(route, format!(
                        "{} returned for changes. Import or restore a reference before creating packages.", initial.slot_label(slot))))
                }
                Job::RejectMeshVersion(selected, index, hash) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let r = production::reject_mesh_revision(project, pid, cid, &source, &selected, index, &hash)?;
                    Ok(Output::State(r, format!("{} rejected. Its files stay in Versions; import or restore a model before confirming.", selected.slot.key())))
                }
                Job::RestoreMeshVersion(history, index, hash) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let r = production::restore_mesh_revision(project, pid, cid, &source, &history, index, &hash)?;
                    Ok(Output::State(r, format!("Version {} restored to {}. Review it before confirming the stage.", index + 1, history.slot.key())))
                }
                Job::Ingest(slot, path) => initial.ingest(&root, slot, &path).map(|s| {
                    Output::State(s, format!("Saved {} as an immutable version.", slot.key()))
                }),
                Job::IngestDepth(scope, slot, path) => {
                    let route = scope.import_scoped_depth(&initial, slot, &path)
                        .map_err(depth_views::native_scope_error)?;
                    let message = if route.revision == initial.revision {
                        "This exact Depth version is already saved for the current Color.".into()
                    } else {
                        format!("Saved {} for its exact current Color. Review the views before approving.", slot.key())
                    };
                    Ok(Output::State(route, message))
                }
                Job::IngestMeshGltf(slot, path) => initial.ingest_mesh_gltf(&root,slot,&path).map(|r|
                    Output::State(r,format!("Imported glTF into {}. Original package and checked GLB saved; confirm the stage separately.",slot.key()))),
                Job::IngestMeshObj(slot, path) => initial.ingest_mesh_obj(&root,slot,&path).map(|r|
                    Output::State(r,format!("Imported OBJ into {}. Original package and checked GLB saved; confirm the stage separately.",slot.key()))),
                Job::IngestMeshFbx(slot, path) => initial.ingest_mesh_fbx(&root,slot,&path).map(|r|
                    Output::State(r,format!("Imported FBX into {}. Original and checked GLB saved; confirm the stage separately.",slot.key()))),
                Job::OpenMeshZip(slot, path) => {
                    let zip = production::open_user_mesh_zip(&initial, slot, &path)?;
                    if zip.names.len() == 1 {
                        let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                        let r = zip.import(project, pid, cid, &source, &zip.names[0])?;
                        Ok(Output::State(r, format!("Imported {} from ZIP into {}. Review it before confirming the stage.",zip.format(&zip.names[0])?,slot.key())))
                    } else {
                        Ok(Output::ChooseZip(Arc::new(zip)))
                    }
                }
                Job::ChooseMeshZip(zip, name) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let r = zip.import(project, pid, cid, &source, &name)?;
                    Ok(Output::State(r, format!("Imported {} from ZIP into {}. Review it before confirming the stage.",zip.format(&name)?,zip.slot.key())))
                }
                Job::ContinueTexturePackages(scope) => scope.continue_after_texture_packages()
                    .map(|route| Output::State(route, "Texture packages verified. Continue with the returned materials.".into())),
                Job::Handoff(path) => initial.handoff(&root, &path).map(|(s, p)| {
                    let note = if initial.completed == 11 {
                        format!("Local rig package saved: {}. Complete the rig manually, then continue.", p.display())
                    } else { format!("Tripo handoff saved: {}", p.display()) };
                    Output::State(s, note)
                }),
                Job::DepthHandoff(scope, path) => {
                    let (route, folder) = scope.materialize_depth_handoff(&initial, &path)
                        .map_err(depth_views::native_scope_error)?;
                    Ok(Output::State(route, format!("Tripo handoff saved: {}", folder.display())))
                }
                Job::Inventory => initial.compute_groups(&root, None).map(|r| {
                    Output::State(
                        r,
                        "Component inventory saved. Export a template to classify the parts."
                            .into(),
                    )
                }),
                Job::GroupAssignment(path) => initial.compute_groups(&root, Some(&path)).map(|r| {
                    Output::State(
                        r,
                        "Group partition saved. Inspect the front and back before approving."
                            .into(),
                    )
                }),
                Job::ExportInventory(path) => initial.export_inventory(&root, &path).map(|p| {
                    Output::State(
                        initial,
                        format!("Inventory and assignment template saved: {}", p.display()),
                    )
                }),
                Job::PrepareRigSource => initial.prepare_rig_source(&root).map(|state|
                    Output::State(state, "Mesh-only FBX reopened and verified. Its geometry and surface baselines were saved.".into())),
                Job::ReceiveRig(path) => {
                    let (project,pid,cid) = managed.as_ref().ok_or("Open a character first.")?;
                    production::file_rig_return(project,pid,cid,initial.revision,&source,&path).map(|r|
                        Output::State(r,"Returned FBX saved. No Blender check has run; this did not approve the rig.".into()))
                }
                Job::RestoreRigReturn(sha) => {
                    let (project,pid,cid) = managed.as_ref().ok_or("Open a character first.")?;
                    production::restore_rig_return(project,pid,cid,initial.revision,&source,&sha).map(|r|
                        Output::State(r,"Materials restored and mapping proof saved. Run the independent rig audit next.".into()))
                }
                Job::AuditRigReturn(sha) => {
                    let (project,pid,cid) = managed.as_ref().ok_or("Open a character first.")?;
                    production::audit_rig_return(project,pid,cid,initial.revision,&source,&sha).map(|r|
                        Output::State(r,"Independent rig audit passed. Inspect the rest pose before approving.".into()))
                }
                Job::PreviewRig => {
                    let file=&initial.returned_rig().ok_or("No verified rig candidate.")?.preview;
                    let scene=glb::load_reusing(&file.path(&root),None)?;
                    if !file.matches(&scene.bytes) {return Err("Saved rig preview digest mismatch.".into());}
                    Ok(Output::RigPreview(Box::new(scene)))
                }
                Job::ExportRigEvidence(path) => initial.export_rig_evidence(&root,&path).map(|p|
                    Output::State(initial,format!("Restored rig and audit saved: {}",p.display()))),
                Job::ScanTextures => initial.scan_textures(&root).map(|state|{
                    let n=state.texture_targets().map_or(0,|t|t.len());
                    Output::State(state,format!("{n} supported packed texture slots found."))
                }),
                Job::RepairTexture(selection) => initial.repair_texture(&root,selection.as_ref().map(|(i,p)|(*i,p.as_path())))
                    .map(|state|Output::State(state,if selection.is_some() {
                        "PNG packed and audited. Review the candidate before approving.".into()
                    } else {"Current maps passed the independent audit. Review before keeping them.".into()})),
                Job::PreviewTexture(after) => {
                    let file=match initial.texture_candidate() {
                        Some(c) if after=>&c.preview,
                        Some(c)=>&c.before_preview,
                        None if !after=>initial.texture_preview().ok_or("Missing approved rig.")?,
                        None=>return Err("No audited texture candidate.".into()),
                    };
                    let scene=glb::load_reusing(&file.path(&root),None)?;
                    if !file.matches(&scene.bytes) {return Err("Texture comparison preview digest mismatch.".into());}
                    Ok(Output::TexturePreview(after,Box::new(scene)))
                }
                Job::ExportTexture(path) => initial.export_texture_evidence(&root,&path).map(|p|
                    Output::State(initial,format!("Texture BLEND, audit and preview copies saved: {}",p.display()))),
                Job::UseJoinedWeightInput(key) => initial.select_joined_weight_input(&root,key.as_deref())
                    .map(|state| Output::State(state, if key.is_some() {
                        "Joined rig selected for weight cleanup. Approved textures remain unchanged."
                    } else {
                        "Weight cleanup will use the original approved texture master."
                    }.into())),
                Job::CleanupWeights(cap) => initial.cleanup_weights(&root,cap).map(|state|{
                    let c=state.weight_candidate().unwrap();
                    let note=if cap {format!("{} over-limit vertices were normalized; all other rows matched exactly.",c.changed_vertices)}
                       else {"Existing weights passed the independent four-influence audit. No rows were edited.".into()};
                    Output::State(state,note)
                }),
                Job::PreviewRiggedJoin(id) => initial.verify_rigged_join_preview(&root,&id)
                    .map(|scene|Output::RiggedJoinPreview(id,Box::new(scene))),
                Job::PreviewWeights => {
                    let file=&initial.weight_candidate().ok_or("No audited weight candidate.")?.preview;
                    let scene=glb::load_reusing(&file.path(&root),None)?;
                    if !file.matches(&scene.bytes) {return Err("Saved weight preview checksum mismatch.".into());}
                    Ok(Output::WeightsPreview(Box::new(scene)))
                }
                Job::ExportWeights(path) => initial.export_weight_evidence(&root,&path).map(|p|
                    Output::State(initial,format!("BLEND and weight audit saved: {}",p.display()))),
                Job::PrepareFinal => initial.prepare_final(&root).map(|state|
                    Output::State(state,"GLB and editable BLEND verified. Preview the actual GLB before approving.".into())),
                Job::PreviewFinal => {
                    let file=&initial.final_candidate().ok_or("No verified final GLB.")?.glb;
                    let scene=glb::load_reusing(&file.path(&root),None)?;
                    if !file.matches(&scene.bytes) {return Err("Saved final GLB checksum mismatch.".into());}
                    Ok(Output::FinalPreview(Box::new(scene)))
                },
                Job::ExportFinal(path) => {
                    let result = if let Some((project, pid, cid)) = managed.as_ref() {
                        initial.issue_final_delivery(project, pid, cid, &path)
                    } else {
                        initial.export_final(&root, &path)
                    };
                    result.map(|p| Output::State(initial, format!("Final GLB, editable BLEND and audit saved: {}", p.display())))
                },
                Job::ExportFinalFbx(path) => initial.export_final_fbx(&root,&path).map(|p|
                    Output::State(initial,format!("Verified FBX and PBR map reference saved: {}",p.display()))),
                Job::ExportFinalObj(path) => initial.export_final_obj(&root,&path).map(|p|
                    Output::State(initial,format!("Verified static OBJ and MTL saved: {}",p.display()))),
                Job::PreviewReturn(review) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let scene = production::preview_texture_return(project, pid, cid, &source, &review)?;
                    Ok(Output::ReturnPreview(review, Box::new(scene)))
                }
                Job::PreviewReturnHistory(pin) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let scene = production::preview_return_history(project, pid, cid, &source, &pin)?;
                    Ok(Output::ReturnHistoryPreview(pin, Box::new(scene)))
                }
                Job::RestoreReturnHistory(pin) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let route = production::restore_return_history(project, pid, cid, &source, &pin)?;
                    Ok(Output::State(route, format!("Version {} restored to {} for review. No assembly was started.", pin.version + 1, initial.slot_label(pin.slot))))
                }
                Job::AcceptReturn(review) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let route = production::accept_texture_return(project, pid, cid, &source, &review)?;
                    Ok(Output::State(route, format!("{} accepted. No assembly was started.", initial.slot_label(review.slot))))
                }
                Job::RejectReturn(review) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let route = production::reject_texture_return(project, pid, cid, &source, &review)?;
                    Ok(Output::State(route, format!("{} returned for changes. Import a replacement GLB.", initial.slot_label(review.slot))))
                }
                Job::Assemble => initial.assemble(&root).map(|r| Output::State(r,
                    "Textured assembly verified and saved. Inspect the result before fitting the head.".into())),
                Job::OpenFitDraft => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let pin = initial.assembly_review(project,pid,cid).ok_or("No accepted assembly.")?;
                    let (scene, draft) = production::open_head_fit_draft(project,pid,cid,&source,&pin)?;
                    Ok(Output::HeadFitDraft(pin,Box::new(scene),draft))
                }
                Job::Fit(transform, pin) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let route = production::save_head_fit(project,pid,cid,&source,&pin,transform)?;
                    Ok(Output::State(route,"Head-fit candidate saved. Only the head groups moved; inspect the join before approval.".into()))
                }
                Job::AcceptAssembly(pin) => {
                    let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                    let route = production::accept_textured_assembly(project, pid, cid, &source, &pin)?;
                    Ok(Output::State(route, "Textured assembly accepted. Head placement still needs its own confirmation.".into()))
                }
                Job::PreviewAssembly(fitted) => {
                    if !fitted && initial.completed == 9 {
                        let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                        let pin = initial.assembly_review(project, pid, cid).ok_or("No saved assembly to inspect.")?;
                        let scene = production::preview_textured_assembly(project, pid, cid, &source, &pin)?;
                        return Ok(Output::AssemblyPreview(false, Some(pin), Box::new(scene)));
                    }
                    let file = if fitted { initial.fitted().map(|a| &a.preview) } else { initial.assembly().map(|a| &a.preview) }
                        .ok_or("Assembly preview has not been generated.")?;
                    let scene=glb::load_reusing(&file.path(&root),None)?;
                    if !file.matches(&scene.bytes) { return Err("Saved assembly preview checksum mismatch.".into()); }
                    Ok(Output::AssemblyPreview(fitted,None,Box::new(scene)))
                }
                Job::ExportAssembly(path) => initial.export_assembly_evidence(&root,&path).map(|p| Output::State(initial,
                    format!("Assembly and proof copies saved: {}",p.display()))),
                Job::Advance => {
                    let result = if initial.completed == 0 {
                        source_plan.ok_or("Reopen the active Character Source artwork.")?.advance(&initial)
                    } else if matches!(initial.completed, 1 | 2) {
                        let (project, pid, cid) = managed.as_ref().ok_or("Open a character first.")?;
                        ViewPromptScope {root:project.clone(),project:pid.clone(),card:cid.clone(),
                            revision:initial.revision,source:source.clone(),texture_group:None}
                            .advance_scoped_views(&initial)
                            .map_err(depth_views::native_scope_error)
                    } else {
                        initial.advance(&root, &source)
                    };
                    result.map(|s| Output::State(s, "Stage approved.".into()))
                }
                Job::RepairHeadFit => initial.repair_head_fit(&root).map(|r| Output::State(r,
                    "Previous fit and rig remain in history. Save and confirm a fresh fit before exporting a new rig source.".into())),
                Job::Reopen(phase) => initial.reopen(&root, phase).map(|s| {
                    Output::State(
                        s,
                        "Stage reopened. Later revisions are preserved but need fresh input."
                            .into(),
                    )
                }),
                Job::PreviewGroup(pin) => {
                    let (project,pid,cid)=managed.as_ref().ok_or("Open a character first.")?;
                    let scene=production::preview_group_model(project,pid,cid,&source,&pin)?;
                    Ok(Output::GroupPreview(pin,Box::new(scene)))
                }
                Job::Preview(slot) => {
                    let a = initial.get(slot).ok_or("That slot is empty.")?;
                    let scene = glb::load_reusing(&a.path(&root), None)?;
                    if !a.matches(&scene.bytes) {
                        return Err("Saved model digest mismatch.".into());
                    }
                    Ok(Output::Preview(slot, Box::new(scene)))
                }
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.production_scope().map(|x| x.0).as_ref() != Some(&scope) {
                    cx.notify();
                    return;
                }
                if from_card {
                    s.status = Some(match result {
                        Ok(Output::State(_, note)) => note,
                        Err(err) => err,
                        _ => "Unexpected export result.".into(),
                    });
                    s.refresh_character_final();
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Output::State(r, note)) => {
                        if r.completed != s.production_ui.route.completed {
                            s.production_ui.chosen = r.completed;
                            s.production_ui.group = 0;
                            s.production_ui.overview = 0;
                        } else if r.group_run().map(|g| &g.manifest.sha256)
                            != s.production_ui
                                .route
                                .group_run()
                                .map(|g| &g.manifest.sha256)
                        {
                            s.production_ui.group = 0;
                            s.production_ui.overview = 0;
                        }
                        if r.revision != s.production_ui.route.revision {
                            s.production_ui.review = None;
                            s.production_ui.group_preview = None;
                            s.production_ui.return_preview = None;
                            s.production_ui.return_history = None;
                            s.production_ui.return_history_preview = None;
                            s.production_ui.assembly_view = None;
                            s.production_ui.assembly_review = None;
                            s.production_ui.rig_view = false;
                            s.production_ui.texture_view = None;
                            s.production_ui.clear_character_workbench();
                            s.production_ui.weights_view = false;
                            if let Some((_,surface))=s.production_ui.rigged_join_view.take(){
                                s.retired=Some(surface);
                            }
                            s.production_ui.final_view = false;
                            if let Some(surface) = s.production_ui.preview.take() {
                                s.retired = Some(surface);
                            }
                        }
                        s.production_ui.route = r;
                        s.production_ui.note = Some(note);
                    }
                    Ok(Output::ChooseZip(zip)) => {
                        s.production_ui.note = None;
                        s.production_ui.zip = Some(zip);
                    }
                    Ok(Output::GroupPreview(pin, scene)) => {
                        let ui=&mut s.production_ui;
                        if s.page!=Page::Production || ui.chosen!=pin.phase
                            || (pin.phase==8 && ui.group!=pin.index)
                            || ui.route.group_preview_pin(pin.phase,pin.index).as_ref()!=Some(&pin) {return;}
                        if let Some(surface)=ui.preview.take(){s.retired=Some(surface);}
                        ui.review=None;
                        ui.group_preview=Some(pin);
                        let scene:Arc<glb::Scene>=Arc::from(scene);
                        ui.preview=Some(cx.new(|_|ModelSurface::new(scene,guide_view(0.))));
                        ui.note=Some("Verified group model preview. No model was replaced.".into());
                    }
                    Ok(Output::Preview(slot, scene)) => {
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.review = Some(slot);
                        s.production_ui.assembly_view = None;
                        s.production_ui.assembly_review = None;
                        s.production_ui.rig_view = false;
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Ok(Output::ReturnPreview(review, scene)) => {
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        s.production_ui.review = None;
                        s.production_ui.assembly_view = None;
                        s.production_ui.assembly_review = None;
                        s.production_ui.return_history = None;
                        s.production_ui.return_history_preview = None;
                        s.production_ui.return_preview = Some(review);
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Ok(Output::ReturnHistoryPreview(pin, scene)) => {
                        let ui = &mut s.production_ui;
                        if ui.return_history == Some(pin.slot) {
                            if let Some(surface) = ui.preview.take() {
                                s.retired = Some(surface);
                            }
                            ui.review = None;
                            ui.assembly_view = None;
                            ui.assembly_review = None;
                            ui.return_preview = None;
                            ui.return_history_preview = Some(pin);
                            let scene: Arc<glb::Scene> = Arc::from(scene);
                            ui.preview = Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                        }
                    }
                    Ok(Output::HeadFitDraft(pin, scene, draft)) => {
                        if s.page != Page::Production || s.production_ui.chosen != 9 { return; }
                        let ui = &mut s.production_ui;
                        let camera = ui.preview.as_ref().filter(|_| ui.assembly_view.is_some())
                            .map(|p| p.read(cx).camera_view()).unwrap_or_else(|| guide_view(0.));
                        if let Some(surface) = ui.preview.take() { s.retired = Some(surface); }
                        ui.review = None;
                        ui.return_preview = None;
                        ui.return_history = None;
                        ui.return_history_preview = None;
                        ui.assembly_view = Some(false);
                        ui.assembly_review = None;
                        ui.fit_draft = Some((pin, draft.is_some()));
                        ui.note = Some(if draft.is_some() {
                            "Unsaved preview · only head-source groups move.".into()
                        } else {
                            "This older assembly has no verified pivot. You can still save with Blender; the 3D view shows the original.".into()
                        });
                        let model: Arc<glb::Scene> = Arc::from(scene);
                        ui.preview = Some(cx.new(|_| match draft {
                            Some(draft) => ModelSurface::new_head_fit(model,camera,draft),
                            None => ModelSurface::new(model,camera),
                        }));
                        s.show_path(PathAction::ProductionFit,cx);
                        if let Some(entry) = &mut s.entry {
                            entry.value = "0 0 0 0 0 0 1".into();
                        }
                    }
                    Ok(Output::AssemblyPreview(fitted, pin, scene)) => {
                        s.production_ui.return_preview = None;
                        s.production_ui.return_history = None;
                        s.production_ui.return_history_preview = None;
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.review = None;
                        s.production_ui.assembly_view = Some(fitted);
                        s.production_ui.assembly_review = pin;
                        s.production_ui.rig_view = false;
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Ok(Output::RigPreview(scene)) => {
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.review = None;
                        s.production_ui.assembly_view = None;
                        s.production_ui.assembly_review = None;
                        s.production_ui.rig_view = true;
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Ok(Output::TexturePreview(after, scene)) => {
                        s.close_character_correction_preview(cx);
                        let view = s
                            .production_ui
                            .preview
                            .as_ref()
                            .and_then(|surface| {
                                s.production_ui
                                    .texture_view
                                    .map(|_| surface.read(cx).camera_view())
                            })
                            .unwrap_or(guide_view(0.));
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.texture_view = Some(after);
                        s.production_ui.rig_view = false;
                        s.production_ui.assembly_view = None;
                        s.production_ui.assembly_review = None;
                        s.production_ui.review = None;
                        s.production_ui.preview = Some(cx.new(|_| ModelSurface::new(scene, view)));
                    }
                    Ok(Output::FinalPreview(scene)) => {
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.final_view = true;
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Ok(Output::RiggedJoinPreview(id,scene)) => {
                        if s.page!=Page::Production || s.production_ui.chosen!=14 {return;}
                        if let Some((_,surface))=s.production_ui.rigged_join_view.take(){
                            s.retired=Some(surface);
                        }
                        let scene:Arc<glb::Scene>=Arc::from(scene);
                        let settled=std::rc::Rc::new(std::cell::Cell::new(true));
                        s.production_ui.rigged_join_view=Some((id,cx.new(|_|
                            ModelSurface::new_character_capture(scene,guide_view(0.),settled))));
                        s.production_ui.note=Some("Joined rig preview. Opening it does not switch the weight source.".into());
                    }
                    Ok(Output::WeightsPreview(scene)) => {
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.review = None;
                        s.production_ui.assembly_view = None;
                        s.production_ui.assembly_review = None;
                        s.production_ui.rig_view = false;
                        s.production_ui.texture_view = None;
                        s.production_ui.weights_view = true;
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Err(e) => s.production_ui.note = Some(e),
                }
                s.load_view_prompts(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn production_input(&mut self, slot: Slot, path: PathBuf, cx: &mut Context<Self>) {
        if matches!(slot, Slot::View(_, _, true)) {
            if let Some(expected) = self.production_ui.depth_path.take().filter(|intent| intent.slot() == slot) {
                self.submit_depth_input(expected, path, cx);
            } else {
                self.production_ui.note = Some("Reopen the exact Depth import before choosing a file.".into());
                cx.notify();
            }
            return;
        }
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let job = if matches!(slot, Slot::Mesh(..)) && extension.eq_ignore_ascii_case("zip") {
            Job::OpenMeshZip(slot, path)
        } else if matches!(slot, Slot::Mesh(..)) && extension.eq_ignore_ascii_case("fbx") {
            Job::IngestMeshFbx(slot, path)
        } else if matches!(slot, Slot::Mesh(..)) && extension.eq_ignore_ascii_case("obj") {
            Job::IngestMeshObj(slot, path)
        } else if matches!(slot, Slot::Mesh(..)) && extension.eq_ignore_ascii_case("gltf") {
            Job::IngestMeshGltf(slot, path)
        } else {
            Job::Ingest(slot, path)
        };
        self.production_job(job, cx);
    }
    pub fn production_handoff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.production_ui.chosen == 3 {
            if let Some(intent) = self.production_ui.depth_handoff_path.take() {
                self.submit_depth_handoff(intent, path, cx);
            } else {
                self.production_ui.note = Some("Reopen the exact mesh handoff before choosing its folder.".into());
                cx.notify();
            }
            return;
        }
        self.production_job(Job::Handoff(path), cx);
    }

    pub fn production_group_file(&mut self, path: PathBuf, export: bool, cx: &mut Context<Self>) {
        self.production_job(
            if export {
                Job::ExportInventory(path)
            } else {
                Job::GroupAssignment(path)
            },
            cx,
        )
    }
    pub(crate) fn live_head_fit(&self) -> bool {
        self.production_ui
            .fit_draft
            .as_ref()
            .is_some_and(|(_, live)| *live)
    }
    pub(crate) fn head_fit_values_changed(&mut self, cx: &mut Context<Self>) {
        if !self.live_head_fit() {
            return;
        }
        let values = self
            .entry
            .as_ref()
            .filter(|e| e.action == PathAction::ProductionFit)
            .map(|e| production::FitTransform::parse(&e.value));
        if let (Some(values), Some(surface)) = (values, &self.production_ui.preview) {
            self.production_ui.note = Some(if values.is_ok() {
                "Unsaved preview · only head-source groups move.".into()
            } else {
                "Enter all seven valid values to preview the draft.".into()
            });
            surface.update(cx, |p, cx| p.set_head_fit(values.unwrap_or_default(), cx));
        }
    }
    pub(crate) fn cancel_head_fit_draft(&mut self, cx: &mut Context<Self>) {
        if self.production_ui.fit_draft.take().is_some() {
            self.production_ui.confirm = false;
            self.production_ui.confirm_fit_repair = false;
            self.production_ui.note = None;
            if self
                .entry
                .as_ref()
                .is_some_and(|e| e.action == PathAction::ProductionFit)
            {
                self.entry = None;
            }
            if let Some(surface) = &self.production_ui.preview {
                surface.update(cx, |p, cx| {
                    p.set_head_fit(production::FitTransform::default(), cx)
                });
            }
        }
    }
    pub(crate) fn submit_head_fit_draft(
        &mut self,
        transform: production::FitTransform,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.import_busy || self.chat.busy() || self.page != Page::Production {
            return false;
        }
        let Some((pin, live)) = self.production_ui.fit_draft.clone() else {
            return false;
        };
        if live
            && !self
                .production_ui
                .preview
                .as_ref()
                .is_some_and(|p| p.read(cx).head_fit_ready(transform))
        {
            self.production_ui.note =
                Some("Wait until the current draft finishes rendering, then save.".into());
            cx.notify();
            return false;
        }
        self.production_job(Job::Fit(transform, pin), cx);
        true
    }
    fn production_fit(&mut self, transform: production::FitTransform, cx: &mut Context<Self>) {
        if !self.production_ui.route.assembly_accepted() {
            return;
        }
        let Some((p, c)) = self.project.as_ref().zip(self.catalog.selected()) else {
            return;
        };
        if let Some(pin) = self
            .production_ui
            .route
            .assembly_review(&p.root, &p.info.id, &c.id)
        {
            self.production_job(Job::Fit(transform, pin), cx);
        }
    }
    pub fn production_assembly_export(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::ExportAssembly(path), cx);
    }
    pub fn production_rig_path(&mut self, path: PathBuf, export: bool, cx: &mut Context<Self>) {
        self.production_job(
            if export {
                Job::ExportRigEvidence(path)
            } else {
                Job::ReceiveRig(path)
            },
            cx,
        );
    }

    fn production_rig_picker(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let root = self.production_ui.root.clone();
        let revision = self.production_ui.route.revision;
        let output = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select one returned binary FBX".into()),
        });
        cx.spawn(async move |weak, cx| {
            let response = output.await;
            let _ = weak.update(cx, |studio, cx| {
                if studio.page != Page::Production
                    || studio.production_ui.root != root
                    || studio.production_ui.route.revision != revision
                    || studio.production_ui.chosen != 12
                {
                    return;
                }
                match response {
                    Ok(Ok(Some(mut p))) if p.len() == 1 => {
                        studio.production_rig_path(p.remove(0), false, cx)
                    }
                    Ok(Ok(_)) => (),
                    _ => studio.show_path(PathAction::ProductionRigReturn, cx),
                }
            });
        })
        .detach();
    }

    pub fn production_texture_path(
        &mut self,
        slot: Option<usize>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.production_job(
            if let Some(i) = slot {
                Job::RepairTexture(Some((i, path)))
            } else {
                Job::ExportTexture(path)
            },
            cx,
        )
    }
    pub fn production_weights_export(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::ExportWeights(path), cx);
    }
    pub fn production_final_export(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::ExportFinal(path), cx);
    }
    pub fn production_final_fbx(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::ExportFinalFbx(path), cx);
    }

    pub fn production_final_obj(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::ExportFinalObj(path), cx);
    }

    fn production_picker(&mut self, slot: Option<Slot>, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let before = self.production_ui.root.clone();
        let phase = self.production_ui.chosen;
        let depth_intent = slot.and_then(|slot|self.depth_intake(slot));
        if slot.is_some_and(|slot|matches!(slot, Slot::View(_,_,true))) && depth_intent.is_none() {
            return;
        }
        let handoff_intent = (slot.is_none() && phase == 3).then(||self.depth_handoff_intent()).flatten();
        if slot.is_none() && phase == 3 && handoff_intent.is_none() { return; }
        let resp = cx.prompt_for_paths(PathPromptOptions {
            files: slot.is_some(),
            directories: slot.is_none(),
            multiple: false,
            prompt: Some(
                if slot.is_some() {
                    "Select production input"
                } else {
                    "Select a handoff destination folder"
                }
                .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let response = resp.await;
            let _ = entity.update(cx, |s, cx| {
                if s.page != Page::Production
                    || s.production_ui.root != before
                    || s.production_ui.chosen != phase
                    || depth_intent.as_ref().is_some_and(|pin|!s.exact_depth_intake(pin))
                    || handoff_intent.as_ref().is_some_and(|pin|!s.exact_depth_handoff(pin))
                {
                    return;
                }
                match response {
                    Ok(Ok(Some(mut p))) if p.len() == 1 => {
                        let path = p.remove(0);
                        if let Some(intent) = depth_intent {
                            s.submit_depth_input(intent, path, cx);
                        } else if let Some(intent) = handoff_intent {
                            s.submit_depth_handoff(intent, path, cx);
                        } else if let Some(slot) = slot {
                            s.production_input(slot, path, cx)
                        } else {
                            s.production_handoff(path, cx)
                        }
                    }
                    Ok(Ok(_)) => (),
                    _ => s.show_path(
                        slot.map_or(PathAction::ProductionHandoff, PathAction::ProductionInput),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    fn select_production_stage(&mut self, phase: usize, cx: &mut Context<Self>) {
        if self.import_busy || !self.can_leave_prompt_editor(cx) {
            return;
        }
        if let Some(surface) = self.production_ui.preview.take() {
            self.retired = Some(surface);
        }
        self.production_ui.review = None;
        self.production_ui.group_preview = None;
        self.production_ui.return_preview = None;
        self.production_ui.return_history = None;
        self.production_ui.return_history_preview = None;
        self.cancel_head_fit_draft(cx);
        self.production_ui.chosen = phase;
        self.load_view_prompts(cx);
        self.production_ui.assembly_view = None;
        self.production_ui.assembly_review = None;
        self.production_ui.rig_view = false;
        self.production_ui.texture_view = None;
        self.production_ui.clear_character_workbench();
        self.production_ui.weights_view = false;
        self.production_ui.final_view = false;
        self.production_ui.zip = None;
        self.production_ui.mesh_history = None;
        self.production_ui.confirm = false;
        self.production_ui.confirm_fit_repair = false;
        self.entry = None;
        cx.notify();
    }

    fn show_view_history(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let Some(scope) = self.active_view_prompt_scope() else {
            return;
        };
        if self.production_ui.route.view_history(slot).next().is_none() {
            return;
        }
        self.production_ui.close_view_history();
        let epoch = Arc::new(());
        self.production_ui.view_history = Some(ViewHistory {
            scope: scope.clone(),
            slot,
            epoch: epoch.clone(),
            shown: None,
            error: None,
            texture_lineage: None,
        });
        if matches!(slot, Slot::Texture(..)) {
            let work = scope.clone();
            let task = cx
                .background_executor()
                .spawn(async move { work.texture_history_lineage(slot) });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |studio, cx| {
                    if studio.active_view_prompt_scope().as_ref() != Some(&scope) {
                        return;
                    }
                    let Some(panel) = studio
                        .production_ui
                        .view_history
                        .as_mut()
                        .filter(|h| h.slot == slot && Arc::ptr_eq(&h.epoch, &epoch))
                    else {
                        return;
                    };
                    match result {
                        Ok(lineage) => panel.texture_lineage = Some(lineage),
                        Err(error) => panel.error = Some(error),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn preview_past_view(
        &mut self,
        scope: ViewPromptScope,
        slot: Slot,
        index: usize,
        sha: String,
        cx: &mut Context<Self>,
    ) {
        if self.active_view_prompt_scope().as_ref() != Some(&scope) {
            return;
        }
        let Some(panel) = self
            .production_ui
            .view_history
            .as_mut()
            .filter(|h| h.scope == scope && h.slot == slot)
        else {
            return;
        };
        let lineage = panel.texture_lineage.clone();
        if matches!(slot, Slot::Texture(..)) && lineage.is_none() {
            return;
        }
        let retired = panel.shown.take();
        panel.error = None;
        panel.epoch = Arc::new(());
        let epoch = panel.epoch.clone();
        if let Some((_, image)) = retired {
            self.production_ui.retired_view_images.push(image);
        }
        let work = scope.clone();
        let task = cx.background_executor().spawn(async move {
            let (mut pixels, guards) =
                work.preview_view_version(slot, index, &sha, lineage.as_deref())?;
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Ok::<_, String>((
                Arc::new(RenderImage::new([image::Frame::new(pixels)])),
                guards,
            ))
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                if studio.active_view_prompt_scope().as_ref() != Some(&scope) {
                    return;
                }
                let Some(panel) = studio
                    .production_ui
                    .view_history
                    .as_mut()
                    .filter(|h| h.slot == slot && Arc::ptr_eq(&h.epoch, &epoch))
                else {
                    return;
                };
                match result {
                    Ok((pixels, _guards)) => panel.shown = Some((index, pixels)),
                    Err(error) => panel.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn restore_past_view(
        &mut self,
        scope: ViewPromptScope,
        slot: Slot,
        index: usize,
        sha: String,
        cx: &mut Context<Self>,
    ) {
        if self.active_view_prompt_scope().as_ref() != Some(&scope) {
            return;
        }
        let Some(panel) = self
            .production_ui
            .view_history
            .as_ref()
            .filter(|h| h.slot == slot && h.scope == scope)
        else {
            return;
        };
        let lineage = panel.texture_lineage.clone();
        if matches!(slot, Slot::Texture(..)) && lineage.is_none() {
            return;
        }
        if matches!(slot, Slot::View(_,_,true)) && !self.depth_restore_ready(slot, index) { return; }
        self.production_job(
            Job::RestoreViewVersion(scope, slot, index, sha, lineage),
            cx,
        );
    }

    fn view_history_panel(&self, slot: Slot, cx: &mut Context<Self>) -> Option<Div> {
        let scope = self.active_view_prompt_scope()?;
        let state = self
            .production_ui
            .view_history
            .as_ref()
            .filter(|h| h.slot == slot && h.scope == scope)?;
        let texture = matches!(slot, Slot::Texture(..));
        let label = if texture {
            self.production_ui.route.slot_label(slot)
        } else {
            slot.key()
        };
        let mut versions = panel().p_2().flex_col().gap_2().flex_shrink_0()
            .child(title(format!("Previous versions: {label}")))
            .child(small("Restoring puts the selected image back in the slot for review. It does not approve the stage."))
            .child(button("close-view-history", "Close versions", false, cx, |s, cx| {
                s.production_ui.close_view_history();
                cx.notify();
            }))
            .children(state.error.as_ref().map(|e| small(format!("Version not shown. {e}"))));
        let depth = matches!(slot, Slot::View(_, _, true));
        if texture && state.texture_lineage.is_none() {
            if state.error.is_none() {
                versions =
                    versions.child(small("Verifying the active partition and reference files…"));
            }
            return Some(versions);
        }
        let full = self
            .production_ui
            .route
            .items
            .get(&slot.key())
            .is_some_and(|v| v.len() >= 8);
        if full {
            versions = versions.child(small("This slot already has eight immutable revisions."));
        }
        for (index, artifact) in self.production_ui.route.view_history(slot) {
            let preview_sha = artifact.sha256.clone();
            let preview_scope = scope.clone();
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(small(format!(
                    "Version {} · {} · {}{}",
                    index + 1,
                    artifact.original,
                    &artifact.sha256[..10],
                    if self
                        .production_ui
                        .route
                        .texture_version_rejected(slot, index)
                    {
                        " · Returned for changes"
                    } else {
                        ""
                    }
                )))
                .child(button(
                    ("preview-view-version", index),
                    "View candidate",
                    false,
                    cx,
                    move |s, cx| {
                        if depth {
                            s.open_depth_review(slot, Some(index), cx);
                        } else {
                            s.preview_past_view(
                                preview_scope.clone(),
                                slot,
                                index,
                                preview_sha.clone(),
                                cx,
                            );
                        }
                    },
                ));
            if depth {
                let pairing = self.production_ui.route.depth_pair_state(slot, Some(index));
                row = row.child(small(pairing.label()));
            }
            if let Some(note)=self.production_ui.route.texture_correction_note(slot,Some(index)) {
                row=row.child(div().id(SharedString::from(format!("texture-correction-history-{}-{index}",slot.key())))
                    .w_full().child(small(format!("Correction note: {note}"))));
            }
            if !full && (!depth || self.depth_restore_ready(slot, index)) {
                let restore_sha = artifact.sha256.clone();
                let restore_scope = scope.clone();
                row = row.child(button(
                    ("restore-view-version", index),
                    "Restore as pending",
                    false,
                    cx,
                    move |s, cx| {
                        s.restore_past_view(
                            restore_scope.clone(),
                            slot,
                            index,
                            restore_sha.clone(),
                            cx,
                        )
                    },
                ));
            }
            versions = versions.child(row);
            if depth {
                versions = versions.children(self.depth_review_panel(slot,Some(index),cx));
            }
            if let Some((shown, image)) = &state.shown
                && *shown == index
            {
                versions = versions.child(
                    div()
                        .h(px(160.))
                        .flex_shrink_0()
                        .relative()
                        .overflow_hidden()
                        .bg(rgb(0x191919))
                        .child(
                            img(image.clone())
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                );
                versions = versions.children(self.color_reconstruction_panel(slot, index));
            }
        }
        Some(versions)
    }

    fn color_reconstruction_panel(&self, slot: Slot, version: usize) -> Option<gpui::Stateful<Div>> {
        if !matches!(slot, Slot::View(_, _, false)) {
            return None;
        }
        let note = self.production_ui.route.color_reconstruction_note(slot, version)?;
        Some(div()
            .id(SharedString::from(format!("reconstructed-detail-{}-{version}", slot.key())))
            .flex_col()
            .gap_1()
            .w_full()
            .flex_shrink_0()
            .child(small(self.language.text("Reconstructed detail", "Реконструированная деталь")))
            .child(small(note.to_owned())))
    }

    fn production_mesh_history(&mut self, slot: Slot, cx: &mut Context<Self>) {
        if self.page != Page::Production
            || self.import_busy
            || self.chat.busy()
            || self.production_ui.chosen != slot.phase()
            || self.production_ui.route.mesh_history(slot).next().is_none()
        {
            return;
        }
        let Some((project, card)) = self.project.as_ref().zip(self.catalog.selected()) else {
            return;
        };
        self.production_ui.zip = None;
        self.production_ui.confirm = false;
        self.production_ui.confirm_fit_repair = false;
        self.production_ui.mesh_history = Some(MeshHistory {
            project: project.info.id.clone(),
            character: card.id.clone(),
            revision: self.production_ui.route.revision,
            slot,
        });
        cx.notify();
    }

    pub fn production_page(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let Some((root, name, source)) = self.production_scope() else {
            return panel()
                .size_full()
                .p_4()
                .child(title(t("Production route", "Этапы работы")))
                .child(small(t("Open a character inside a managed project first.", "Сначала открой персонажа в проекте AetherFlow.")))
                .child(button(
                    "production-back",
                    t("← Characters", "← Персонажи"),
                    true,
                    cx,
                    |s, cx| s.navigate(Page::Characters, cx),
                ));
        };
        let stage_label = |key: &str, en: &'static str| t(en, match key {
            "source" => "Исходные изображения",
            "views" => "Цвет и глубина",
            "review-images" => "Проверка изображений",
            "generate-mesh" => "Пакет для генерации сетки",
            "receive-mesh" => "Приём головы и тела",
            "segment-mesh" => "Пакет для сегментации",
            "receive-segments" => "Проверка сегментов",
            "prepare-groups" => "Подготовка групп",
            "texture-references" => "Референсы текстур",
            "receive-materials" => "Сборка и подгонка головы",
            "export-rig-source" => "Экспорт основы для рига",
            "rig-manual" => "Риг в Tripo Studio",
            "receive-rig" => "Проверка рига",
            "texture-repair" => "Исправление текстур",
            "weight-cleanup" => "Правка весов",
            "finish" => "Проверка и экспорт",
            _ => en,
        });
        let ui = &self.production_ui;
        let phase = ui.chosen.min(production::STEPS.len() - 1);
        let stage = production::STEPS[phase];
        let earlier = phase < ui.route.completed;
        let active = phase == ui.route.completed && phase < production::IMPLEMENTED;
        let depth_blocker = (active && matches!(phase,1|2))
            .then(||ui.route.depth_review_blocker()).flatten();
        let mut steps = div()
            .id("production-stages")
            .flex()
            .flex_col()
            .gap_1()
            .min_h_0()
            .overflow_y_scroll();
        for (i, (key, label, owner)) in production::STEPS.iter().enumerate() {
            let status = if i < ui.route.completed {
                "✓"
            } else if i == ui.route.completed {
                "›"
            } else {
                "·"
            };
            steps = steps.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .flex_shrink_0()
                    .bg(rgb(if i == phase { 0x242424 } else { 0x111111 }))
                    .child(button(
                        ("guided-step", i),
                        format!("{status} {:02} {}", i + 1, stage_label(key, label)),
                        i == phase,
                        cx,
                        move |s, cx| s.select_production_stage(i, cx),
                    ))
                    .child(small(if i >= production::IMPLEMENTED {
                        t("Pending port", "Ещё не перенесено")
                    } else {
                        *owner
                    })),
            );
        }
        let mut stage_view = div()
            .id("production-stage-content")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_y_scroll()
            .child(title(stage_label(stage.0, stage.1)))
            .child(small(format!("{} / {}", stage.2, stage.0)))
            .children(depth_blocker.as_ref().map(|why| {
                let next = if phase == 2 { " Reopen Color and depth views to fix this pair." } else { "" };
                small(format!("{why}{next}")).id("guided-depth-blocker").flex_shrink_0()
            }))
            .children(
                ui.note
                    .as_ref()
                    .map(|n| panel().p_2().flex_shrink_0().child(small(n.clone()))),
            );
        if phase >= production::IMPLEMENTED {
            stage_view=stage_view.child(small(t("This later step is listed for orientation; its production operations are not ported yet.", "Этот этап показан для ориентира; его операции ещё не перенесены.")));
        } else if phase == 0 {
            stage_view = stage_view
                .child(small(format!(
                    "{} source references on the character card.",
                    source.len()
                )))
                .child(self.source_refresh_controls(active, cx))
                .children(self.character_reference_plan_panel(active, cx));
        } else if matches!(phase, 3 | 5) {
            let depth_blocker = (active && phase == 3)
                .then(||ui.route.depth_review_blocker()).flatten();
            stage_view=stage_view.child(small(if phase==3{
                "The handoff keeps each approved Color and its exact Depth separate. Upload them manually in Tripo Studio."
            }else{
                "The handoff contains separate head and body GLB copies. Perform segmentation manually and return both files."
            }))
            .children(depth_blocker.as_ref().map(|note|small(format!("{note} Reopen Color and depth views to fix this pair."))))
            .children((active && depth_blocker.is_none()).then(|| div().flex().gap_2()
                .child(button("guided-handoff",t("Create Tripo handoff", "Подготовить пакет для Tripo"),true,cx,|s,cx|s.production_picker(None,cx)))
                .child(button("guided-handoff-path",t("Choose folder by path", "Указать путь к папке"),false,cx,|s,cx|s.show_path(PathAction::ProductionHandoff,cx)))));
        } else if phase == 7 {
            stage_view = stage_view.child(self.partition_stage(&root, active, cx));
        } else if phase == 8 {
            stage_view = stage_view.child(self.texture_stage(&root, active, cx));
        } else if phase == 9 {
            stage_view = stage_view.child(self.assembly_stage(active, cx));
        } else if matches!(phase, 10 | 11) {
            stage_view = stage_view.child(self.rig_stage(phase, active, cx));
        } else if phase == 12 {
            stage_view = stage_view.child(self.returned_rig_stage(active, cx));
        } else if phase == 13 {
            stage_view = stage_view.child(self.texture_repair_stage(active, cx));
        } else if phase == 14 {
            stage_view = stage_view.child(self.weight_cleanup_stage(active, cx));
        } else if phase == 15 {
            stage_view = stage_view.child(self.final_export_stage(active, cx));
        } else {
            if matches!(phase, 4 | 6) {
                stage_view=stage_view.child(small("Choose a GLB, glTF, binary FBX, OBJ or ZIP, or drop it on its slot. Keep local glTF or OBJ sidecars with the model. If a ZIP contains several models, choose the one for that slot. Confirm the stage separately."));
                if let Some(zip) = ui.zip.as_ref().filter(|_| active) {
                    let mut selector = panel()
                        .p_2()
                        .flex_col()
                        .gap_1()
                        .flex_shrink_0()
                        .child(title(format!("Choose a model for {}", zip.slot.key())))
                        .child(small(zip.label.clone()))
                        .child(button(
                            "guided-zip-cancel",
                            t("Cancel ZIP import", "Отменить импорт ZIP"),
                            false,
                            cx,
                            |s, cx| {
                                s.production_ui.zip = None;
                                cx.notify();
                            },
                        ));
                    for (i, name) in zip.names.iter().cloned().enumerate() {
                        let picked = name.clone();
                        let archive = zip.clone();
                        selector = selector.child(button(
                            ("guided-zip-entry", i),
                            name,
                            false,
                            cx,
                            move |s, cx| {
                                s.production_job(
                                    Job::ChooseMeshZip(archive.clone(), picked.clone()),
                                    cx,
                                )
                            },
                        ));
                    }
                    stage_view = stage_view.child(selector);
                }
            }
            let view_prompts = (active && phase == 1)
                .then(|| self.active_view_prompt_scope())
                .flatten()
                .and_then(|current| ui.view_prompts.as_ref().filter(|(pin, _)| pin == &current));
            if active && phase == 1 {
                stage_view = stage_view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .child(button(
                            "refresh-view-prompts",
                            t("Refresh saved prompts", "Обновить сохранённые промпты"),
                            false,
                            cx,
                            |s, cx| {
                                if s.active_view_prompt_scope().is_some() {
                                    s.refresh_production(cx);
                                }
                            },
                        ))
                        .children(
                            ui.view_prompt_notice
                                .as_ref()
                                .map(|notice| small(notice.clone())),
                        ),
                ).child(self.head_hair_controls(cx));
            }
            for slot in production::slots(phase) {
                let file = ui.route.get(slot);
                let is_view = matches!(slot, Slot::View(..));
                let identity = div()
                    .flex_1()
                    .min_w_0()
                    .child(small(slot.key()))
                    .child(small(file.map_or_else(
                        || {
                            ui.route.rejected_mesh(slot).map_or_else(
                                || "No file".into(),
                                |a| format!("Rejected: {}", a.original),
                            )
                        },
                        |a| a.original.clone(),
                    )));
                let row = panel()
                    .p_2()
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .gap_2();
                let mut row = if is_view {
                    // Keep slot and file readable at the minimum width. The
                    // actions can move to another line instead of crushing it.
                    row.flex_wrap()
                        .child(identity.min_w(px(160.)).flex_shrink_0())
                } else {
                    row.child(identity)
                };
                let depth = matches!(slot, Slot::View(_,_,true));
                if file.is_some() {
                    row = row.child(button(
                        SharedString::from(format!("preview-{}", slot.key())),
                        "Preview",
                        false,
                        cx,
                        move |s, cx| {
                            if slot.model() {
                                s.production_job(Job::Preview(slot), cx);
                            } else if depth {
                                s.open_depth_review(slot, None, cx);
                            } else {
                                if let Some(surface) = s.production_ui.preview.take() {
                                    s.retired = Some(surface);
                                }
                                s.production_ui.review = Some(slot);
                                cx.notify();
                            }
                        },
                    ));
                }
                if active && phase != 2 {
                    row = row
                        .child(button(
                            SharedString::from(format!("pick-{}", slot.key())),
                            if file.is_some() {
                                "New version"
                            } else {
                                "Import"
                            },
                            false,
                            cx,
                            move |s, cx| s.production_picker(Some(slot), cx),
                        ))
                        .child(button(
                            SharedString::from(format!("path-{}", slot.key())),
                            "By path",
                            false,
                            cx,
                            move |s, cx| s.show_path(PathAction::ProductionInput(slot), cx),
                        ));
                }
                if active && phase == 1 && ui.route.view_history(slot).next().is_some() {
                    row = row.child(button(
                        SharedString::from(format!("view-history-{}", slot.key())),
                        "Versions",
                        false,
                        cx,
                        move |s, cx| s.show_view_history(slot, cx),
                    ));
                }
                if active && ui.route.mesh_history(slot).next().is_some() {
                    row = row.child(button(
                        SharedString::from(format!("history-{}", slot.key())),
                        "Versions",
                        false,
                        cx,
                        move |s, cx| s.production_mesh_history(slot, cx),
                    ));
                }
                if active
                    && let Some((index, artifact)) = ui.route.rejectable_mesh(slot)
                    && let Some((project, card)) =
                        self.project.as_ref().zip(self.catalog.selected())
                {
                    let selected = MeshHistory {
                        project: project.info.id.clone(),
                        character: card.id.clone(),
                        revision: ui.route.revision,
                        slot,
                    };
                    let hash = artifact.sha256.clone();
                    row = row.child(button(
                        SharedString::from(format!("reject-{}", slot.key())),
                        "Reject model",
                        false,
                        cx,
                        move |s, cx| {
                            s.production_job(
                                Job::RejectMeshVersion(selected.clone(), index, hash.clone()),
                                cx,
                            )
                        },
                    ));
                }
                if active
                    && phase == 1
                    && self.active_view_prompt_scope().is_some()
                    && ui.view_prompt_draft.is_none()
                    && ui.color_correction.is_none()
                    && match slot {
                        Slot::View(part, face, true) => {
                            ui.route.get(Slot::View(part, face, false)).is_some()
                        }
                        Slot::View(.., false) => true,
                        _ => false,
                    }
                {
                    row = row.child(button(
                        SharedString::from(format!("edit-view-prompt-{}", slot.key())),
                        "Edit prompt",
                        false,
                        cx,
                        move |studio, cx| studio.open_view_prompt_editor(slot, cx),
                    ));
                }
                if active && phase == 1 && matches!(slot, Slot::View(.., false)) {
                    row = row.children(self.local_reference_toggle(slot, cx))
                        .children(self.color_correction_button(slot, cx))
                        .children(self.color_codex_button(slot, cx));
                }
                if active && phase == 1 && depth {
                    row = row.children(self.depth_codex_button(slot, cx));
                }
                if active && matches!(slot, Slot::Mesh(..)) {
                    stage_view = stage_view.child(
                        row.id(SharedString::from(format!(
                            "production-mesh-drop-{}",
                            slot.key()
                        )))
                        .on_drop(cx.listener(
                            move |s, paths: &ExternalPaths, _, cx| {
                                cx.stop_propagation();
                                if let [path] = paths.paths() {
                                    s.production_input(slot, path.clone(), cx);
                                } else {
                                    s.production_ui.note = Some(
                                    "Drop one GLB, glTF, binary FBX, OBJ or ZIP onto the intended slot."
                                        .into(),
                                );
                                    cx.notify();
                                }
                            },
                        )),
                    );
                } else {
                    stage_view = stage_view.child(row);
                }
                if active && phase == 1 && matches!(slot, Slot::View(.., false)) {
                    stage_view = stage_view.children(self.color_correction_panel(slot, cx));
                }
                if depth {
                    stage_view = stage_view
                        .child(small(ui.route.depth_pair_state(slot,None).label())
                            .id(SharedString::from(format!("guided-depth-status-{}",slot.key())))
                            .w_full().flex_shrink_0())
                        .children(self.depth_review_panel(slot,None,cx));
                }
                if active && phase == 1 && matches!(slot, Slot::View(.., false)) {
                    stage_view = stage_view.children(self.local_reference_panel(slot, cx));
                }
                if active
                    && phase == 1
                    && ui.view_prompt_draft.is_none()
                    && self.active_view_prompt_scope().is_some()
                    && let Slot::View(part, face, true) = slot
                    && ui.route.get(Slot::View(part, face, false)).is_some()
                {
                    let mut references = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .child(small(format!("Exact reference images · {}", slot.key())));
                    for (key, label, action) in [
                        (
                            "folder",
                            "Open reference folder",
                            DepthReferenceAction::OpenFolder,
                        ),
                        (
                            "color",
                            "Copy color file path",
                            DepthReferenceAction::CopyColor,
                        ),
                        (
                            "style",
                            "Copy style file path",
                            DepthReferenceAction::CopyStyle,
                        ),
                    ] {
                        references = references.child(button(
                            SharedString::from(format!("depth-ref-{key}-{}", slot.key())),
                            label,
                            false,
                            cx,
                            move |studio, cx| studio.use_depth_references(slot, action, cx),
                        ));
                    }
                    stage_view = stage_view.child(references);
                }
                stage_view = stage_view.children(self.manual_prompt_panel(slot, view_prompts, cx));
                if active && phase == 1 && matches!(slot, Slot::View(..)) {
                    stage_view = stage_view.children(self.view_history_panel(slot, cx));
                }
                if let Some(history) = ui
                    .mesh_history
                    .as_ref()
                    .filter(|h| active && h.slot == slot && h.revision == ui.route.revision)
                {
                    let mut versions = panel().p_2().flex_col().gap_1().flex_shrink_0()
                        .child(title(format!("Previous versions: {}",history.slot.key())))
                        .child(small("Use a saved version without importing it again. This does not approve the stage."))
                        .child(button("close-mesh-history","Close versions",false,cx,|s,cx|{
                            s.production_ui.mesh_history=None;
                            cx.notify();
                        }));
                    let limit = ui
                        .route
                        .items
                        .get(&history.slot.key())
                        .is_some_and(|v| v.len() >= 8);
                    if limit {
                        versions = versions
                            .child(small("This slot already has eight immutable revisions."));
                    }
                    for (index, artifact) in ui.route.mesh_history(history.slot) {
                        let label = format!(
                            "Version {} · {} · {}{}",
                            index + 1,
                            artifact.original,
                            &artifact.sha256[..10],
                            if ui.route.mesh_version_rejected(history.slot, index) {
                                " · Rejected"
                            } else {
                                ""
                            }
                        );
                        if limit {
                            versions = versions.child(small(label));
                        } else {
                            let history = history.clone();
                            let hash = artifact.sha256.clone();
                            versions = versions.child(button(
                                ("restore-mesh-version", index),
                                format!("Use {label}"),
                                false,
                                cx,
                                move |s, cx| {
                                    s.production_job(
                                        Job::RestoreMeshVersion(
                                            history.clone(),
                                            index,
                                            hash.clone(),
                                        ),
                                        cx,
                                    )
                                },
                            ));
                        }
                    }
                    stage_view = stage_view.child(versions);
                }
            }
            if let Some(current) = ui.review
                && let Some(file) = ui.route.get(current)
            {
                let pane = if let Some(preview) = &ui.preview {
                    let mut bar = div().flex().gap_2();
                    for (id, label, yaw) in [
                        ("front", "Front", 0.),
                        ("side", "Side", std::f32::consts::FRAC_PI_2),
                        ("back", "Back", std::f32::consts::PI),
                    ] {
                        bar = bar.child(button(id, label, false, cx, move |s, cx| {
                            if let Some(preview) = &s.production_ui.preview {
                                preview.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                            }
                        }));
                    }
                    panel()
                        .p_2()
                        .gap_2()
                        .child(bar)
                        .children(self.review_reference_controls(cx))
                        .child(div().relative().overflow_hidden().h(px(310.)).bg(rgb(0x171717))
                            .child(preview.clone()).children(self.review_reference_layer()))
                } else {
                    panel().p_2().child(div().h(px(210.)).child(Self::photo(
                        Some(file.path(&root)),
                        "Image unavailable",
                        false,
                    )))
                };
                let current_note = ui.route.current_view(current)
                    .and_then(|(version, _)| self.color_reconstruction_panel(current, version));
                stage_view = stage_view.child(pane.flex_col().flex_shrink_0().children(current_note));
            }
        }
        let texture_packages = (active && phase == 8 && ui.route.group_run().is_some())
            .then_some(ui.group_package_status.as_ref());
        let can_advance = active
            && !matches!(phase, 3 | 5 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15)
            && depth_blocker.is_none()
            && (phase != 0 || (!ui.source_refresh.busy() && ui.character_plan_can_continue()))
            && (phase != 7 || ui.route.group_run().is_some());
        let fit_review_ready = active
            && phase == 9
            && ui.fit_draft.is_none()
            && ui.route.assembly_accepted()
            && ui.route.fitted().is_some()
            && ui.assembly_view == Some(true)
            && ui.preview.is_some()
            && !self.import_busy;
        let fit_repair_ready = phase == ui.route.completed.min(production::STEPS.len() - 1)
            && phase >= 10
            && ui.route.fitted().is_some()
            && ui.route.rig_source().is_some()
            && !self.import_busy;
        if fit_repair_ready {
            stage_view = stage_view.child(
            panel()
                .p_2()
                .gap_2()
                .child(small(if ui.confirm_fit_repair {
                    "The textured assembly and group work are kept. The old fit and rig outputs stay in history, but you will need to save a new fit and rebuild the rig source."
                } else {
                    "Need to adjust the neck? Return to fitting without importing or texturing the groups again."
                }))
                .child(div().flex().flex_wrap().gap_2()
                    .child(button("repair-head-fit", if ui.confirm_fit_repair {
                        "Confirm return to head fitting"
                    } else { "Change head placement" }, false, cx, |s,cx| {
                        if s.production_ui.chosen.min(production::STEPS.len() - 1) != s.production_ui.route.completed.min(production::STEPS.len() - 1)
                            || s.production_ui.route.rig_source().is_none() { return; }
                        if s.production_ui.confirm_fit_repair {
                            s.production_job(Job::RepairHeadFit,cx);
                        } else {
                            s.production_ui.confirm_fit_repair = true;
                            cx.notify();
                        }
                    }))
                    .children(ui.confirm_fit_repair.then(|| button("cancel-repair-head-fit","Cancel",false,cx,|s,cx| {
                        s.production_ui.confirm_fit_repair = false;
                        cx.notify();
                    }))))
            );
        }
        let rig_review_ready = active
            && phase == 12
            && ui.route.returned_rig().is_some()
            && ui.rig_view
            && ui.preview.is_some()
            && !self.import_busy;
        let texture_review_ready = active
            && phase == 13
            && ui.route.texture_candidate().is_some()
            && ui.texture_view == Some(true)
            && ui.preview.is_some()
            && !self.import_busy;
        let final_review_ready = active
            && phase == 15
            && ui.route.final_candidate().is_some()
            && ui.final_view
            && ui.preview.is_some()
            && !self.import_busy;
        let weights_review_ready = active
            && phase == 14
            && ui.route.weight_candidate().is_some()
            && ui.weights_view
            && ui.preview.is_some()
            && !self.import_busy;
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .child(
                panel()
                    .p_3()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(title(format!("Production route · {name}")))
                            .child(button(
                                "guided-back",
                                t("← Characters", "← Персонажи"),
                                false,
                                cx,
                                |s, cx| s.navigate(Page::Characters, cx),
                            )),
                    )
                    .child(small(format!(
                        "{} of 16 stages complete · Local production files",
                        ui.route.completed
                    )))
                    .children(self.production_session_header(cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(panel().w(px(250.)).flex_shrink_0().min_h_0().child(steps))
                    .child(panel().flex_1().min_w_0().min_h_0().p_2().child(stage_view)),
            )
            .children(
                (earlier
                    || can_advance
                    || texture_packages.is_some()
                    || fit_review_ready
                    || rig_review_ready
                    || texture_review_ready
                    || weights_review_ready
                    || final_review_ready)
                    .then(|| {
                        div()
                            .flex()
                            .gap_2()
                            .p_2()
                            .items_center()
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .children(can_advance.then(|| {
                                button(
                                    "guided-advance",
                                    if phase == 2 {
                                        "Approve images"
                                    } else if phase == 0 {
                                        "Continue to Color and depth views"
                                    } else {
                                        "Confirm stage"
                                    },
                                    true,
                                    cx,
                                    |s, cx| s.production_job(Job::Advance, cx),
                                )
                            }))
                            .children(texture_packages.map(|status| {
                                let groups = &ui.route.group_run().unwrap().groups;
                                let count = status
                                    .and_then(|status| status.as_ref().ok())
                                    .map(|rows| rows.iter().filter(|row| row.is_ok()).count());
                                let waiting = ui.group_package_busy
                                    || ui.group_package_copy.busy()
                                    || self.import_busy
                                    || status.is_none();
                                let can_continue = !waiting
                                    && count == Some(groups.len())
                                    && ui.view_prompt_draft.is_none();
                                let summary = match (count, status) {
                                    (Some(n), _) => {
                                        format!("{n}/{} group packages ready", groups.len())
                                    }
                                    (_, Some(Err(reason))) => reason.clone(),
                                    _ => "Checking group packages…".into(),
                                };
                                div()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(small(summary))
                                    .children(can_continue.then(|| {
                                        button(
                                            "continue-textures",
                                            "Continue",
                                            true,
                                            cx,
                                            |s, cx| {
                                                if !s.production_ui.group_package_busy
                                                    && !s.production_ui.group_package_copy.busy()
                                                    && let Some(scope) =
                                                        s.active_view_prompt_scope()
                                                {
                                                    s.production_job(
                                                        Job::ContinueTexturePackages(scope),
                                                        cx,
                                                    );
                                                }
                                            },
                                        )
                                    }))
                            }))
                            .children(fit_review_ready.then(|| {
                                button(
                                    "approve-fitted",
                                    if ui.confirm {
                                        "Confirm this exact neck fit"
                                    } else {
                                        "Approve fitted assembly"
                                    },
                                    true,
                                    cx,
                                    |s, cx| {
                                        if s.production_ui.confirm {
                                            s.production_job(Job::Advance, cx);
                                        } else {
                                            s.production_ui.confirm = true;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                            .children(rig_review_ready.then(|| {
                                button(
                                    "approve-rig-return",
                                    if ui.confirm {
                                        t("Confirm this exact rig candidate", "Подтвердить именно этот риг")
                                    } else {
                                        t("Approve verified rig", "Одобрить проверенный риг")
                                    },
                                    true,
                                    cx,
                                    |s, cx| {
                                        if s.production_ui.confirm {
                                            s.production_job(Job::Advance, cx);
                                        } else {
                                            s.production_ui.confirm = true;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                            .children(texture_review_ready.then(|| {
                                button(
                                    "approve-texture-repair",
                                    if ui.confirm {
                                        t("Confirm this texture decision", "Подтвердить решение по текстурам")
                                    } else {
                                        t("Approve texture candidate", "Одобрить предложенные текстуры")
                                    },
                                    true,
                                    cx,
                                    |s, cx| {
                                        if s.production_ui.confirm {
                                            s.production_job(Job::Advance, cx);
                                        } else {
                                            s.production_ui.confirm = true;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                            .children(weights_review_ready.then(|| {
                                button(
                                    "approve-weight-candidate",
                                    if ui.confirm {
                                        t("Confirm this weight decision", "Подтвердить решение по весам")
                                    } else {
                                        t("Approve weight candidate", "Одобрить предложенные веса")
                                    },
                                    true,
                                    cx,
                                    |s, cx| {
                                        if s.production_ui.confirm {
                                            s.production_job(Job::Advance, cx);
                                        } else {
                                            s.production_ui.confirm = true;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                            .children(final_review_ready.then(|| {
                                button(
                                    "approve-final-candidate",
                                    if ui.confirm {
                                        t("Confirm this exact final GLB", "Подтвердить именно этот финальный GLB")
                                    } else {
                                        t("Approve final GLB", "Одобрить финальный GLB")
                                    },
                                    true,
                                    cx,
                                    |s, cx| {
                                        if s.production_ui.confirm {
                                            s.production_job(Job::Advance, cx);
                                        } else {
                                            s.production_ui.confirm = true;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                            .children(earlier.then(|| {
                                button(
                                    "guided-reopen",
                                    if ui.confirm {
                                        t("Confirm reopen and reset later stages", "Подтвердить возврат и сброс следующих этапов")
                                    } else {
                                        t("Reopen completed stage", "Открыть завершённый этап заново")
                                    },
                                    false,
                                    cx,
                                    move |s, cx| {
                                        if s.production_ui.confirm {
                                            s.production_job(Job::Reopen(phase), cx);
                                        } else {
                                            s.production_ui.confirm = true;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                    }),
            )
    }
    fn current_group_preview(&self)->Option<&production::GroupPreview>{
        let ui=&self.production_ui;
        let pin=ui.group_preview.as_ref()?;
        if ui.chosen!=pin.phase || ui.preview.is_none()
            || (pin.phase==8 && ui.group!=pin.index)
            || ui.route.group_preview_pin(pin.phase,pin.index).as_ref()!=Some(pin) {return None;}
        Some(pin)
    }

    fn group_preview_button(&self, phase:usize,index:usize,cx:&mut Context<Self>)->Option<Div>{
        let pin=self.production_ui.route.group_preview_pin(phase,index)?;
        let selected=self.current_group_preview()==Some(&pin);
        Some(div().flex().child(button(("group-model-preview",index),self.language.text("Preview group in 3D","Посмотреть группу в 3D"),selected,cx,
            move |s,cx|s.production_job(Job::PreviewGroup(pin.clone()),cx))))
    }

    fn group_preview_pane(&self,cx:&mut Context<Self>)->Option<Div>{
        let pin=self.current_group_preview()?;
        let surface=self.production_ui.preview.as_ref()?;
        let group=self.production_ui.route.group_run()?.groups.get(pin.index)?;
        let mut bar=div().flex().flex_wrap().gap_2();
        for (id,name,yaw) in [("group-model-front","Front",0.),
            ("group-model-side","Side",std::f32::consts::FRAC_PI_2),
            ("group-model-back","Back",std::f32::consts::PI)]{
            bar=bar.child(button(id,name,false,cx,move |s,cx|{
                if s.current_group_preview().is_some(){
                    if let Some(surface)=&s.production_ui.preview{
                        surface.update(cx,|p,cx|p.set_view(guide_view(yaw),false,cx));
                    }
                }
            }));
        }
        Some(panel().p_2().gap_2().child(small(group.name.clone())).child(bar)
            .children(self.review_reference_controls(cx))
            .child(div().relative().overflow_hidden().h(px(300.)).bg(rgb(0x171717))
                .child(surface.clone()).children(self.review_reference_layer())))
    }

    fn partition_stage(&self, root: &std::path::Path, active: bool, cx: &mut Context<Self>) -> Div {
        let ui = &self.production_ui;
        let mut view=div().flex().flex_col().gap_2().flex_shrink_0()
            .child(small("Analyze the exact segmented head and body in local Blender 5.3. Source files are never replaced."));
        if let Some(n) = ui.route.component_count() {
            view = view.child(small(format!("{n} components in the saved inventory.")));
            if active {
                view=view.child(small("Open the exported inventory.blend to identify each component. Fill the group field in assignments.json, then import it. Use head, upper_body, lower_body, optional hair and accessories, or give custom groups a name in groupDefinitions."))
                    .child(div().flex().flex_wrap().gap_2()
                        .child(button("group-template","Export inventory + template",false,cx,|s,cx|s.show_path(PathAction::ProductionGroups(true),cx)))
                        .child(button("group-apply","Apply assignments.json",false,cx,|s,cx|s.show_path(PathAction::ProductionGroups(false),cx))));
            }
        } else if active {
            view = view.child(button(
                "group-scan",
                "Inventory components",
                true,
                cx,
                |s, cx| s.production_job(Job::Inventory, cx),
            ));
        }
        if let Some(run) = ui.route.group_run() {
            let mut tabs = div().flex().flex_wrap().gap_2();
            for (i, key) in ["Head front", "Head back", "Body front", "Body back"]
                .into_iter()
                .enumerate()
            {
                tabs = tabs.child(button(
                    ("group-overview", i),
                    key,
                    ui.overview == i,
                    cx,
                    move |s, cx| {
                        s.production_ui.overview = i;
                        cx.notify();
                    },
                ));
            }
            view = view.child(tabs);
            view = view.child(panel().p_2().child(div().h(px(310.)).child(Self::photo(
                Some(run.overview[ui.overview.min(3)].path(root)),
                "Partition preview unavailable",
                false,
            ))));
            for (index,g) in run.groups.iter().enumerate() {
                view = view.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(div().size(px(9.)).bg(rgb(u32::from_be_bytes([
                            0,
                            g.swatch[0],
                            g.swatch[1],
                            g.swatch[2],
                        ]))))
                        .child(small(format!(
                            "{} · {:?} · {} components",
                            g.name, g.source, g.components
                        )))
                        .children(self.group_preview_button(7,index,cx)),
                );
            }
            view=view.children(self.group_preview_pane(cx));
        }
        view
    }

    fn manual_prompt_panel(
        &self,
        slot: Slot,
        view_prompts: Option<&(ViewPromptScope, VisibleViewPrompts)>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let ui = &self.production_ui;
        let prompt_draft = ui
            .view_prompt_draft
            .as_ref()
            .filter(|d| d.target.slot == slot);
        if let Some(draft) = prompt_draft {
            let editor = draft.editor.read(cx);
            let scroll = editor.scroll.clone();
            let focus = editor.focus.clone();
            let can_save = !draft.clean(cx)
                && !editor.is_composing()
                && editor.text.trim().chars().count() >= 24
                && !draft.saving;
            let current = view_prompts.and_then(|(scope, prompts)| {
                Some((
                    scope.clone(),
                    prompts.current.iter().find(|p| p.slot == slot)?.clone(),
                ))
            });
            let mut controls = div().flex().gap_2().items_center();
            if draft.saving {
                controls = controls.child(small("Saving prompt…"));
            } else {
                if can_save {
                    controls = controls.child(button(
                        "save-view-edit",
                        "Save prompt",
                        true,
                        cx,
                        |studio, cx| studio.save_view_prompt_editor(cx),
                    ));
                }
                if draft.clean(cx)
                    && let Some((scope, prompt)) = current
                {
                    controls = controls.child(button(
                        "copy-clean-view-edit",
                        "Copy prompt",
                        false,
                        cx,
                        move |studio, cx| {
                            studio.copy_view_prompt(scope.clone(), prompt.clone(), cx)
                        },
                    ));
                }
                controls = controls.child(button(
                    "cancel-view-edit",
                    "Cancel",
                    false,
                    cx,
                    |studio, cx| studio.cancel_view_prompt_editor(cx),
                ));
            }
            return Some(
                panel()
                    .p_2()
                    .gap_2()
                    .flex_shrink_0()
                    .child(small(format!("Editing image prompt · {}", slot.key())))
                    .child(if draft.saving {
                        div()
                            .id("view-prompt-saving")
                            .child(small("Checking the current references…"))
                    } else {
                        let editor_box = div()
                            .id("view-prompt-editor")
                            .h(px(110.))
                            .px_2()
                            .border_1()
                            .border_color(rgb(LINE))
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                                window.focus(&focus);
                            });
                        let editor_box = if matches!(slot, Slot::View(..)) {
                            let editor = draft.editor.downgrade();
                            editor_box.relative().min_w_0().child(
                                gpui::canvas(
                                    move |bounds, window, cx| {
                                        let width = px(f32::from(bounds.size.width).floor());
                                        if let Some(editor) = editor.upgrade()
                                            && width >= px(100.)
                                            && editor.read(cx).width != width
                                        {
                                            let editor = editor.downgrade();
                                            // Reflow the same draft; never replace its text or selection.
                                            window.defer(cx, move |_, cx| {
                                                let _ = editor.update(cx, |draft, cx| {
                                                    if draft.width != width {
                                                        draft.width = width;
                                                        cx.notify();
                                                    }
                                                });
                                            });
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .left_2()
                                .right_2()
                                .top_0()
                                .h(px(1.)),
                            )
                        } else {
                            editor_box
                        };
                        editor_box.child(draft.editor.clone())
                    })
                    .child(controls)
                    .children(draft.error.as_ref().map(|error| small(error.clone()))),
            );
        } else if let Some((scope, prompts)) = view_prompts {
            if let Some(prompt) = prompts.current.iter().find(|p| p.slot == slot) {
                let scope = scope.clone();
                let prompt = prompt.clone();
                return Some(
                    panel()
                        .p_2()
                        .gap_1()
                        .flex_shrink_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(small(format!("Saved image prompt · {}", slot.key())))
                                .children((ui.view_prompt_draft.is_none() && ui.color_correction.is_none()).then(|| {
                                    button(
                                        SharedString::from(format!(
                                            "copy-view-prompt-{}",
                                            slot.key()
                                        )),
                                        "Copy prompt",
                                        false,
                                        cx,
                                        {
                                            let prompt = prompt.clone();
                                            move |s, cx| {
                                                s.copy_view_prompt(
                                                    scope.clone(),
                                                    prompt.clone(),
                                                    cx,
                                                )
                                            }
                                        },
                                    )
                                })),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "saved-view-prompt-{}",
                                    slot.key()
                                )))
                                .max_h(px(100.))
                                .overflow_y_scroll()
                                .child(small(prompt.text)),
                        ),
                );
            } else if prompts.stale.contains(&slot) {
                return Some(
                    small(if matches!(slot, Slot::View(production::Part::Head, _, false))
                        && ui.route.head_hair_mode().is_some()
                    {
                        "Saved prompt uses earlier Head Color settings or references. Edit the prompt to update it."
                    } else {
                        "Saved prompt is stale because its references changed."
                    }).flex_shrink_0(),
                );
            }
        }
        None
    }

    fn check_group_packages(&mut self, scope: ViewPromptScope, cx: &mut Context<Self>) {
        let ui = &mut self.production_ui;
        let epoch = Arc::new(());
        ui.group_package_job = epoch.clone();
        ui.group_package_status = None;
        let work = scope.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work.texture_package_status() });
        cx.spawn(async move |weak, cx| {
            let status = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if Arc::ptr_eq(&epoch, &ui.group_package_job) && current.as_ref() == Some(&scope) {
                    ui.group_package_status = Some(status);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn use_group_package(
        &mut self,
        scope: ViewPromptScope,
        index: u8,
        partition: String,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if self.active_view_prompt_scope().as_ref() != Some(&scope)
            || self.production_ui.view_prompt_draft.is_some()
            || self.production_ui.group_package_busy
            || self.production_ui.group_package_copy.busy()
        {
            return;
        }
        let ui = &mut self.production_ui;
        let lineage = if open {
            let Some(package) = ui
                .group_package_status
                .as_ref()
                .and_then(|status| status.as_ref().ok())
                .and_then(|rows| rows.get(index as usize))
                .and_then(|row| row.as_ref().ok())
            else {
                return;
            };
            Some(package.lineage.clone())
        } else {
            None
        };
        ui.group_package_note = None;
        ui.group_package_busy = true;
        let epoch = Arc::new(());
        ui.group_package_job = epoch.clone();
        let work = scope.clone();
        let task = cx.background_executor().spawn(async move {
            work.prepare_texture_group_package(index, &partition, lineage.as_deref())
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let current = studio.active_view_prompt_scope();
                let ui = &mut studio.production_ui;
                if !Arc::ptr_eq(&epoch, &ui.group_package_job) {
                    return;
                }
                ui.group_package_busy = false;
                if current.as_ref() == Some(&scope) && ui.view_prompt_draft.is_none() {
                    match result {
                        Ok((package, _guards)) => {
                            if open {
                                cx.open_with_system(&package.directory);
                            }
                        }
                        Err(error) => ui.group_package_note = Some(error),
                    }
                    studio.check_group_packages(scope, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn texture_stage(&self, root: &std::path::Path, active: bool, cx: &mut Context<Self>) -> Div {
        let ui = &self.production_ui;
        let mut view = div().flex().flex_col().gap_2().flex_shrink_0();
        let Some(run) = ui.route.group_run() else {
            return view.child(small("Complete the component partition first."));
        };
        let group_index = ui.group.min(run.groups.len().saturating_sub(1));
        let group_titles = run
            .groups
            .iter()
            .map(|group| {
                if run
                    .groups
                    .iter()
                    .any(|other| other.id != group.id && other.name == group.name)
                {
                    format!("{} · {}", group.name, group.id)
                } else {
                    group.name.clone()
                }
            })
            .collect::<Vec<_>>();
        let mut tabs = div().flex().flex_wrap().gap_2();
        for (i, label) in group_titles.iter().enumerate() {
            tabs = tabs.child(button(
                ("texture-group", i),
                label.clone(),
                group_index == i,
                cx,
                move |s, cx| {
                    let ui = &s.production_ui;
                    let Some(groups) = ui.route.group_run().map(|run| &run.groups) else {
                        return;
                    };
                    if s.import_busy
                        || s.chat.busy()
                        || ui.group.min(groups.len().saturating_sub(1)) == i
                        || !s.can_leave_prompt_editor(cx)
                    {
                        return;
                    }
                    s.production_ui.group = i;
                    if s.production_ui.group_preview.take().is_some(){
                        if let Some(surface)=s.production_ui.preview.take(){s.retired=Some(surface);}
                    }
                    s.entry = None;
                    s.load_view_prompts(cx);
                    cx.notify();
                },
            ));
        }
        view=view.child(tabs).child(small("Compare each reference with its mesh guide. Accept both sides to prepare the selected group."));
        let Some(g) = run.groups.get(group_index) else {
            return view;
        };
        view=view.children(self.group_preview_button(8,group_index,cx))
            .children(self.group_preview_pane(cx));
        let active_scope = active.then(|| self.active_view_prompt_scope()).flatten();
        let prompts = ui
            .view_prompts
            .as_ref()
            .filter(|(scope, _)| active_scope.as_ref() == Some(scope));
        if active_scope.is_some() {
            view = view.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(button(
                        "refresh-texture-prompts",
                        "Refresh saved prompts",
                        false,
                        cx,
                        |s, cx| s.refresh_production(cx),
                    ))
                    .children(
                        ui.view_prompt_notice
                            .as_ref()
                            .map(|notice| small(notice.clone())),
                    ),
            );
        }
        if let Some(scope) = active_scope
            .as_ref()
            .filter(|_| ui.view_prompt_draft.is_none())
        {
            let i = group_index as u8;
            let ready = [production::Face::Front, production::Face::Back]
                .into_iter()
                .all(|face| ui.route.texture_accepted(Slot::Texture(i, face)));
            let package = ui
                .group_package_status
                .as_ref()
                .and_then(|status| status.as_ref().ok())
                .and_then(|rows| rows.get(group_index));
            let prepared = package.is_some_and(Result::is_ok);
            let reason = package.and_then(|row| row.as_ref().err());
            if ready {
                let scope = scope.clone();
                let partition = run.manifest.sha256.clone();
                let copy = package.and_then(|row| row.as_ref().ok()).map(|files| {
                    production::TextureCopyTarget {
                        scope: scope.clone(),
                        index: i,
                        partition: partition.clone(),
                        lineage: files.lineage.clone(),
                    }
                });
                view = view.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .child(small(format!("Selected group: {}", group_titles[group_index])))
                        .children(
                            (!ui.group_package_busy && !ui.group_package_copy.busy()
                                && ui.group_package_status.is_some()).then(
                                || {
                                    button(
                                        "texture-group-package",
                                        if prepared {
                                            "Open package folder"
                                        } else {
                                            "Prepare group package"
                                        },
                                        false,
                                        cx,
                                        move |s, cx| {
                                            s.use_group_package(
                                                scope.clone(),
                                                i,
                                                partition.clone(),
                                                prepared,
                                                cx,
                                            )
                                        },
                                    )
                                },
                            ),
                        )
                        .children(
                            (ui.group_package_busy || ui.group_package_status.is_none())
                                .then(|| small("Verifying package files…")),
                        )
                        .children(prepared.then(|| small("Group package ready. Stage unchanged.")))
                        .children(copy.filter(|_| !ui.group_package_busy)
                            .and_then(|target| self.texture_package_copy_button(target, cx)))
                        .children(
                            ui.group_package_note
                                .as_ref()
                                .or(reason)
                                .map(|note| small(note.clone())),
                        ),
                ).children(ui.group_package_copy.notice().map(|note| {
                    small(note.to_owned()).id("texture-group-copy-status").flex_shrink_0()
                }));
            }
        }
        for (label, face, guide) in [
            ("Front", production::Face::Front, &g.front),
            ("Back", production::Face::Back, &g.back),
        ] {
            let slot = Slot::Texture(group_index as u8, face);
            let image = ui.route.get(slot);
            let mut row = panel().p_2().gap_2().child(title(label)).child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(small("Mesh guide"))
                            .child(div().h(px(190.)).child(Self::photo(
                                Some(guide.path(root)),
                                "Mesh guide unavailable",
                                false,
                            ))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(small(image.map_or_else(
                                || "Color reference".to_owned(),
                                |a| a.original.clone(),
                            )))
                            .child(div().h(px(190.)).child(Self::photo(
                                image.map(|a| a.path(root)),
                                "No color reference",
                                false,
                            ))),
                    ),
            );
            if active {
                row = row.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(button(
                            SharedString::from(format!("choose-texture-{label}")),
                            "Import reference",
                            false,
                            cx,
                            move |s, cx| s.production_picker(Some(slot), cx),
                        ))
                        .child(button(
                            SharedString::from(format!("path-texture-{label}")),
                            "By path",
                            false,
                            cx,
                            move |s, cx| s.show_path(PathAction::ProductionInput(slot), cx),
                        )),
                );
            }
            if image.is_some() {
                row = row.child(small(if ui.route.texture_accepted(slot) {
                    "Accepted image"
                } else {
                    "Pending review"
                }));
            }
            if let Some(note)=ui.route.texture_correction_note(slot,None) {
                row=row.child(div().id(SharedString::from(format!("texture-correction-note-{}",slot.key())))
                    .w_full().child(small(format!("Correction note: {note}"))));
            }
            if let Some(rejected) = ui.route.rejected_texture(slot) {
                row = row.child(small(format!(
                    "Returned for changes: {}. Import a replacement or restore an image from Versions.",
                    rejected.original
                )));
            }
            if let Some(scope) = active_scope
                .as_ref()
                .filter(|_| ui.view_prompt_draft.is_none())
            {
                row = row.child(
                    div()
                        .flex()
                        .gap_2()
                        .flex_wrap()
                        .child(button(
                            SharedString::from(format!("edit-texture-prompt-{}", slot.key())),
                            "Edit prompt",
                            false,
                            cx,
                            move |s, cx| s.open_view_prompt_editor(slot, cx),
                        ))
                        .children(self.texture_codex_button(slot, cx))
                        .children(self.local_reference_toggle(slot, cx))
                        .children(
                            active_scope
                                .as_ref()
                                .filter(|_| ui.route.view_history(slot).next().is_some())
                                .map(|scope| {
                                    let scope = scope.clone();
                                    button(
                                        SharedString::from(format!(
                                            "texture-versions-{}",
                                            slot.key()
                                        )),
                                        "Versions",
                                        false,
                                        cx,
                                        move |s, cx| {
                                            if s.active_view_prompt_scope().as_ref() == Some(&scope)
                                                && s.production_ui.view_prompt_draft.is_none()
                                            {
                                                s.show_view_history(slot, cx);
                                            }
                                        },
                                    )
                                }),
                        )
                        .children(ui.route.pending_texture(slot).map(|(index, artifact)| {
                            let partition = run.manifest.sha256.clone();
                            let hash = artifact.sha256.clone();
                            let scope = scope.clone();
                            button(
                                SharedString::from(format!("accept-texture-{}", slot.key())),
                                "Accept image",
                                true,
                                cx,
                                move |s, cx| {
                                    if s.active_view_prompt_scope().as_ref() == Some(&scope) {
                                        s.production_job(
                                            Job::AcceptTextureVersion(
                                                scope.clone(),
                                                slot,
                                                index,
                                                hash.clone(),
                                                partition.clone(),
                                            ),
                                            cx,
                                        );
                                    }
                                },
                            )
                        }))
                        .children(ui.route.rejectable_texture(slot).map(|(index, artifact)| {
                            let partition = run.manifest.sha256.clone();
                            let hash = artifact.sha256.clone();
                            let scope = scope.clone();
                            button(
                                SharedString::from(format!("return-texture-{}", slot.key())),
                                "Return for changes",
                                false,
                                cx,
                                move |s, cx| {
                                    if s.active_view_prompt_scope().as_ref() == Some(&scope) {
                                        s.production_job(
                                            Job::RejectTextureVersion(
                                                scope.clone(),
                                                slot,
                                                index,
                                                hash.clone(),
                                                partition.clone(),
                                            ),
                                            cx,
                                        );
                                    }
                                },
                            )
                        })),
                );
                row = row
                    .children(self.local_reference_panel(slot, cx))
                    .children(self.view_history_panel(slot, cx));
            }
            row = row.children(self.manual_prompt_panel(slot, prompts, cx));
            view = view.child(row);
        }
        if active {
            let all = ui.route.stage_slots(8);
            let have = all
                .iter()
                .filter(|s| ui.route.texture_accepted(**s))
                .count();
            view = view.child(small(format!(
                "{have} of {} color references accepted.",
                all.len()
            )));
        }
        view
    }
    fn assembly_stage(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let ui = &self.production_ui;
        let mut view=div().flex().flex_col().gap_2().flex_shrink_0()
            .child(small("Import, preview and accept the textured GLB for each group. Building the assembly is a separate action."));
        let Some(run) = ui.route.group_run() else {
            return view.child(small(
                "Complete the group partition and the texture handoff first.",
            ));
        };
        let count = run.groups.len();
        let entered = ui
            .route
            .stage_slots(9)
            .iter()
            .filter(|s| ui.route.get(**s).is_some())
            .count();
        let accepted = ui
            .route
            .stage_slots(9)
            .iter()
            .filter(|s| ui.route.return_accepted(**s))
            .count();
        let mut actions = div().flex().flex_wrap().gap_2();
        if active && accepted == count && ui.route.assembly().is_none() {
            actions = actions.child(button(
                "assemble-returns",
                "Build verified assembly",
                true,
                cx,
                |s, cx| s.production_job(Job::Assemble, cx),
            ));
        }
        if let Some(assembly) = ui.route.assembly() {
            view = view.child(small(format!(
                "{} matched triangles · Immutable BLEND and surface report saved.",
                assembly.mapped_faces
            )));
            actions = actions
                .child(button(
                    "preview-assembly",
                    "Preview texture assembly",
                    ui.assembly_view == Some(false),
                    cx,
                    |s, cx| s.production_job(Job::PreviewAssembly(false), cx),
                ))
                .child(button(
                    "assembly-evidence",
                    "Export BLEND + reports",
                    false,
                    cx,
                    |s, cx| s.show_path(PathAction::ProductionAssemblyEvidence, cx),
                ));
            if ui.route.fitted().is_some() && ui.fit_draft.is_none() {
                actions = actions.child(button(
                    "preview-fitted",
                    "Preview fitted candidate",
                    ui.assembly_view == Some(true),
                    cx,
                    |s, cx| s.production_job(Job::PreviewAssembly(true), cx),
                ));
            }
            if active {
                view = view.child(small(if ui.route.assembly_accepted() {
                    "Textured assembly accepted · head fit is a separate review."
                } else {
                    "Inspect and accept the textured assembly before fitting."
                }));
            }
            if active
                && !ui.route.assembly_accepted()
                && ui.assembly_view == Some(false)
                && ui.preview.is_some()
                && let Some(pin) = ui.assembly_review.clone()
            {
                actions = actions.child(button(
                    "accept-textured-assembly",
                    "Accept textured assembly",
                    true,
                    cx,
                    move |s, cx| {
                        if s.production_ui.assembly_review.as_ref() == Some(&pin)
                            && s.production_ui.assembly_view == Some(false)
                            && s.production_ui.preview.is_some()
                        {
                            s.production_job(Job::AcceptAssembly(pin.clone()), cx);
                        }
                    },
                ));
            }
            if active && ui.route.assembly_accepted() && ui.fit_draft.is_none() {
                actions = actions
                    .child(button(
                        "fit-adjust",
                        "Adjust head placement",
                        false,
                        cx,
                        |s, cx| s.production_job(Job::OpenFitDraft, cx),
                    ))
                    .child(button(
                        "fit-keep",
                        "Use original head placement",
                        false,
                        cx,
                        |s, cx| s.production_fit(production::FitTransform::default(), cx),
                    ));
            }
            if let Some(surface) = &ui.preview
                && let Some(fitted) = ui.assembly_view
            {
                let mut cameras = div().flex().flex_wrap().gap_2();
                for (id, label, yaw) in [
                    ("assembly-front", "Front", 0.),
                    ("assembly-left", "Left", -std::f32::consts::FRAC_PI_2),
                    ("assembly-right", "Right", std::f32::consts::FRAC_PI_2),
                    ("assembly-back", "Back", std::f32::consts::PI),
                ] {
                    cameras = cameras.child(button(id, label, false, cx, move |s, cx| {
                        if let Some(preview) = &s.production_ui.preview {
                            preview.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                        }
                    }));
                }
                let pane = panel().p_2().gap_2()
                    .child(small(if fitted {"Candidate · inspect the neck join and hair placement from multiple angles."}
                        else if ui.fit_draft.as_ref().is_some_and(|(_,live)| *live) {"Live draft · only head and hair move; body and framing stay fixed."}
                        else {"Unfitted assembly · review the transferred materials before placing the head."}))
                    .child(cameras)
                    .children(self.review_reference_controls(cx))
                    .child(div().relative().overflow_hidden().h(px(370.)).bg(rgb(0x171717))
                        .child(surface.clone()).children(self.review_reference_layer()));
                view = view.child(actions).child(pane);
            } else {
                view = view.child(actions);
            }
        } else {
            view = view.child(actions);
        }
        view = view.child(small(format!(
            "{entered} of {count} textured groups saved · {accepted} of {count} accepted."
        )));
        for (i, g) in run.groups.iter().enumerate() {
            let slot = Slot::Return(i as u8);
            let current = ui.route.get(slot);
            let is_accepted = ui.route.return_accepted(slot);
            let pin = ui.route.return_review(slot);
            let rejected = ui.route.rejected_return(slot);
            let rejectable = ui.route.rejectable_return(slot);
            let shown = ui.return_history.is_none()
                && pin.is_some()
                && pin.as_ref() == ui.return_preview.as_ref()
                && ui.preview.is_some();
            let history_open = active && ui.return_history == Some(slot);
            let history_shown = ui
                .return_history_preview
                .as_ref()
                .filter(|old| history_open && old.slot == slot);

            let mut row = panel().p_2().gap_2().flex_row().items_center().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(small(g.name.clone()))
                    .child(small(match (current, rejected) {
                        (Some(a), _) => a.original.clone(),
                        (_, Some(a)) => format!("Returned for changes · {}", a.original),
                        _ => "No GLB imported".into(),
                    })),
            );
            if active {
                if let Some(review) = pin {
                    let inspect = review.clone();
                    row = row
                        .child(small(if is_accepted {
                            "Accepted GLB"
                        } else {
                            "Awaiting review"
                        }))
                        .child(button(
                            ("return-preview", i),
                            "Preview GLB",
                            shown,
                            cx,
                            move |s, cx| s.production_job(Job::PreviewReturn(inspect.clone()), cx),
                        ))
                        .children((shown && !is_accepted).then(|| {
                            button(
                                ("return-accept", i),
                                "Accept GLB",
                                false,
                                cx,
                                move |s, cx| {
                                    if s.production_ui.return_history.is_none()
                                        && s.production_ui.return_preview.as_ref() == Some(&review)
                                        && s.production_ui.preview.is_some()
                                    {
                                        s.production_job(Job::AcceptReturn(review.clone()), cx);
                                    }
                                },
                            )
                        }));
                }
                if shown && !is_accepted {
                    if let Some(review) = rejectable {
                        row = row.child(button(
                            ("return-reject", i),
                            "Return for changes",
                            false,
                            cx,
                            move |s, cx| {
                                if s.production_ui.return_history.is_none()
                                    && s.production_ui.return_preview.as_ref() == Some(&review)
                                    && s.production_ui.preview.is_some()
                                {
                                    s.production_job(Job::RejectReturn(review.clone()), cx);
                                }
                            },
                        ));
                    } else {
                        row = row.child(small("History full · no replacement slot"));
                    }
                }
                if ui.route.return_history(slot).next().is_some() {
                    row = row.child(button(
                        ("return-history", i),
                        if history_open {
                            "Close history"
                        } else {
                            "GLB history"
                        },
                        history_open,
                        cx,
                        move |s, cx| {
                            if s.import_busy {
                                return;
                            }
                            let ui = &mut s.production_ui;
                            ui.return_history = (ui.return_history != Some(slot)).then_some(slot);
                            ui.return_history_preview = None;
                            ui.return_preview = None;
                            ui.assembly_view = None;
                            ui.assembly_review = None;
                            if let Some(surface) = ui.preview.take() {
                                s.retired = Some(surface);
                            }
                            cx.notify();
                        },
                    ));
                }
                row = row
                    .child(button(
                        ("return-pick", i),
                        if current.is_some() {
                            "Replace GLB"
                        } else {
                            "Import GLB"
                        },
                        false,
                        cx,
                        move |s, cx| s.production_picker(Some(slot), cx),
                    ))
                    .child(button(
                        ("return-path", i),
                        "By path",
                        false,
                        cx,
                        move |s, cx| s.show_path(PathAction::ProductionInput(slot), cx),
                    ));
            }
            view = view.child(row);
            if history_open
                && let Some((project, card)) = self.project.as_ref().zip(self.catalog.selected())
            {
                let mut archive = panel()
                    .p_2()
                    .gap_2()
                    .child(small(format!("GLB history · {}", g.name)));
                for (version, a) in ui.route.return_history(slot) {
                    let Some(pin) = ui.route.return_history_pin(
                        slot,
                        version,
                        &project.root,
                        &project.info.id,
                        &card.id,
                    ) else {
                        continue;
                    };
                    let selected = history_shown == Some(&pin);
                    let preview = pin.clone();
                    let mut entry = div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .items_center()
                        .child(small(format!(
                            "Version {} · {} · {}",
                            version + 1,
                            if ui.route.return_version_rejected(slot, version) {
                                "Returned for changes"
                            } else {
                                "Earlier"
                            },
                            a.original
                        )))
                        .child(button(
                            ("return-history-preview", version),
                            "Inspect version",
                            selected,
                            cx,
                            move |s, cx| {
                                s.production_job(Job::PreviewReturnHistory(preview.clone()), cx)
                            },
                        ));
                    if selected && ui.route.can_restore_return(slot) {
                        entry = entry.child(button(
                            ("return-history-restore", version),
                            "Restore for review",
                            false,
                            cx,
                            move |s, cx| {
                                if s.production_ui.return_history_preview.as_ref() == Some(&pin) {
                                    s.production_job(Job::RestoreReturnHistory(pin.clone()), cx);
                                }
                            },
                        ));
                    }
                    archive = archive.child(entry);
                }
                if !ui.route.can_restore_return(slot) {
                    archive = archive.child(small("History full · inspection only"));
                }
                view = view.child(archive);
            }
            if (shown || history_shown.is_some())
                && let Some(surface) = &ui.preview
            {
                let mut cameras = div().flex().flex_wrap().gap_2().child(small(
                    if let Some(pin) = history_shown {
                        format!("History only · version {} · {}", pin.version + 1, g.name)
                    } else {
                        format!("Reviewing {}", g.name)
                    },
                ));
                for (label, yaw) in [
                    ("Front", 0.),
                    ("Side", std::f32::consts::FRAC_PI_2),
                    ("Back", std::f32::consts::PI),
                ] {
                    cameras = cameras.child(button(
                        SharedString::from(format!("return-camera-{label}")),
                        label,
                        false,
                        cx,
                        move |s, cx| {
                            if let Some(surface) = &s.production_ui.preview {
                                surface.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                            }
                        },
                    ));
                }
                view = view.child(
                    panel()
                        .p_2()
                        .gap_2()
                        .child(cameras)
                        .children(self.review_reference_controls(cx))
                        .child(div().relative().overflow_hidden().h(px(300.)).bg(rgb(0x171717))
                            .child(surface.clone()).children(self.review_reference_layer())),
                );
            }
        }
        view
    }
    fn rig_stage(&self, phase: usize, active: bool, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        let ui = &self.production_ui;
        let mut view = div().flex().flex_col().gap_2().flex_shrink_0();
        if phase == 10 {
            view=view.child(small(t("Export a mesh-only FBX from the exact approved fit using local Blender 5.3. The app reopens the FBX and independently verifies every world-space triangle. The original fitted BLEND remains unchanged.", "Создай FBX без скелета из утверждённой модели в Blender 5.3. Приложение заново откроет FBX и сверит все треугольники в мировых координатах. Исходный BLEND не изменится.")));
            if active {
                view = view.child(button(
                    "build-rig-source",
                    t("Generate verified rig-source FBX", "Создать и проверить FBX для рига"),
                    true,
                    cx,
                    |s, cx| s.production_job(Job::PrepareRigSource, cx),
                ));
            }
        } else {
            view=view.child(small(t("Create a folder for manual rigging. Upload only rig-source.fbx to Tripo Studio and keep handoff.json locally. Creating the package does not submit a job.", "Подготовь пакет для ручного рига. В Tripo Studio загрузи только rig-source.fbx, а handoff.json оставь у себя. Приложение само ничего не отправит.")));
            if active && ui.route.rig_source().is_some() {
                view = view.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(button(
                            "make-rig-handoff",
                            if ui.route.rig_handoff_receipt().is_some() {
                                t("Copy Tripo rig package", "Скопировать пакет для Tripo")
                            } else {
                                t("Create Tripo rig package", "Создать пакет для Tripo")
                            },
                            ui.route.rig_handoff_receipt().is_none(),
                            cx,
                            |s, cx| s.production_picker(None, cx),
                        ))
                        .child(button(
                            "rig-handoff-path",
                            t("Destination by path", "Указать папку по пути"),
                            false,
                            cx,
                            |s, cx| s.show_path(PathAction::ProductionHandoff, cx),
                        )),
                );
            }
            if ui.route.rig_handoff_receipt().is_some() {
                view=view.child(small(t("Local package ready. Finish the rig manually in Tripo, then continue. The app has not submitted or verified a rig.", "Пакет готов. Сделай риг в Tripo вручную, затем переходи к импорту. Приложение ещё не отправляло и не проверяло риг.")));
                if active {
                    view = view.child(button(
                        "continue-manual-rig",
                        t("Continue to rig import", "Перейти к импорту рига"),
                        true,
                        cx,
                        |s, cx| s.production_job(Job::Advance, cx),
                    ));
                }
            }
        }
        if let Some(source) = ui.route.rig_source() {
            view=view.child(panel().p_3().gap_2()
                .child(title(t("Verified rig source", "Проверенный исходник для рига")))
                .child(small(match language {
                    crate::locale::Language::En => format!("{} matched triangles · {} groups · no armature, materials or animation in the FBX", source.triangles, source.groups),
                    crate::locale::Language::Ru => format!("Треугольников сверено: {} · Группы: {} · FBX без скелета, материалов и анимации", source.triangles, source.groups),
                }))
                .child(small(t("Geometry report and textured surface baseline saved with the project.", "Отчёт геометрии и исходная модель с текстурами сохранены в проекте."))));
        } else if !active {
            view = view.child(small(
                t("Complete the approved fit and rig-source export first.", "Сначала утверди подгонку модели и подготовь FBX для рига."),
            ));
        }
        view
    }
    fn returned_rig_stage(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        let ui = &self.production_ui;
        let mut view=div().flex().flex_col().gap_2().flex_shrink_0()
            .child(small(t("Import the binary FBX returned for this exact rig handoff. Import only saves the file. Restoring materials and checking the rig are a separate action. GLB and ZIP are not accepted.", "Выбери бинарный FBX, полученный для этого пакета. Импорт только сохраняет файл. Затем восстанови материалы и запусти проверку рига. GLB и ZIP не подходят.")));
        if active {
            view = view.child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(button(
                        "receive-skeletal-fbx",
                        if ui.route.staged_rig_fbx().is_some() || ui.route.returned_rig().is_some()
                        {
                            t("Replace returned FBX", "Заменить полученный FBX")
                        } else {
                            t("Import returned FBX", "Импортировать полученный FBX")
                        },
                        true,
                        cx,
                        |s, cx| s.production_rig_picker(cx),
                    ))
                    .child(button(
                        "receive-skeletal-fbx-path",
                        t("By path", "Указать путь к FBX"),
                        false,
                        cx,
                        |s, cx| s.show_path(PathAction::ProductionRigReturn, cx),
                    )),
            );
        }
        let Some(rig) = ui.route.returned_rig() else {
            if let Some(fbx) = ui.route.staged_rig_fbx() {
                let sha = fbx.sha256.clone();
                view = view.child(panel().p_3().gap_2()
                    .child(title(t("Returned FBX saved", "Полученный FBX сохранён")))
                    .child(small(fbx.original.clone()))
                    .child(small(if ui.route.rig_restoration().is_some() {
                        t("Restored BLEND and surface-mapping proof saved. Independent audit still pending.", "BLEND с восстановленными материалами сохранён. Теперь запусти независимую проверку рига.")
                    } else { t("Awaiting material restoration. Not approved.", "Сначала восстанови материалы. Риг ещё не утверждён.") }))
                    .children(active.then(|| {
                        let button = if let Some(saved) = ui.route.rig_restoration() {
                            let proof=saved.proof.sha256.clone();
                            button("audit-returned-rig",t("Run independent rig audit", "Запустить независимую проверку рига"),true,cx,move |s,cx| {
                                s.production_job(Job::AuditRigReturn(proof.clone()),cx)
                            }).into_any_element()
                        } else {
                            button("restore-returned-materials",t("Restore rig materials", "Восстановить материалы рига"),true,cx,move |s,cx| {
                                s.production_job(Job::RestoreRigReturn(sha.clone()),cx)
                            }).into_any_element()
                        };
                        div().flex().child(button)
                    })));
                return view;
            }
            return view.child(small(
                t("No returned FBX saved. The rig-source upload itself does not contain a skeleton.", "Полученный FBX ещё не импортирован. В исходном файле для Tripo скелета нет."),
            ));
        };
        view=view.child(panel().p_3().gap_2()
            .child(title(if ui.route.completed>12 {t("Approved rig", "Утверждённый риг")}else{t("Verified rig candidate", "Проверенный кандидат рига")}))
            .child(small(rig.input.original.clone()))
            .child(small(match language {
                crate::locale::Language::En => format!("{} matched triangles · {} bones · {} weighted vertices · {} max influences · {} clips", rig.triangles, rig.bones, rig.weighted_vertices, rig.max_influences, rig.actions),
                crate::locale::Language::Ru => format!("Треугольников сверено: {} · Костей: {} · Вершин с весами: {} · Костей на вершину (макс.): {} · Клипов: {}", rig.triangles, rig.bones, rig.weighted_vertices, rig.max_influences, rig.actions),
            }))
            .child(small(t("Binding and preservation checks passed. This is not a deformation or posing approval.", "Проверка привязки и сохранности данных прошла. Позы и деформации нужно проверить отдельно.")))
            .child(div().flex().flex_wrap().gap_2()
                .child(button("show-rig-preview",t("Preview rest pose", "Показать исходную позу"),ui.rig_view,cx,|s,cx|s.production_job(Job::PreviewRig,cx)))
                .child(button("export-rig-evidence",t("Export BLEND + rig audit", "Экспортировать BLEND и отчёт о риге"),false,cx,|s,cx|s.show_path(PathAction::ProductionRigEvidence,cx)))));
        if ui.rig_view
            && let Some(surface) = &ui.preview
        {
            let mut cameras = div().flex().flex_wrap().gap_2();
            for (id, label, yaw) in [
                ("rig-front", t("Front", "Спереди"), 0.),
                ("rig-left", t("Left", "Слева"), -std::f32::consts::FRAC_PI_2),
                ("rig-right", t("Right", "Справа"), std::f32::consts::FRAC_PI_2),
                ("rig-back", t("Back", "Сзади"), std::f32::consts::PI),
            ] {
                cameras = cameras.child(button(id, label, false, cx, move |s, cx| {
                    if let Some(surface) = &s.production_ui.preview {
                        surface.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                    }
                }));
            }
            view = view.child(
                panel()
                    .p_2()
                    .gap_2()
                    .child(cameras)
                    .children(self.review_reference_controls(cx))
                    .child(div().relative().overflow_hidden().h(px(370.)).bg(rgb(0x171717))
                        .child(surface.clone()).children(self.review_reference_layer())),
            );
        }
        view
    }
    fn texture_repair_stage(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let ui = &self.production_ui;
        let mut view=div().flex().flex_col().gap_2().flex_shrink_0()
            .child(small("Replace an existing packed Base Color or tangent Normal map with a same-size PNG, or audit the current model without additional repairs. Each candidate is a new revision."));
        let mut actions = div().flex().flex_wrap().gap_2().child(button(
            "texture-show-before",
            "Before",
            ui.texture_view == Some(false),
            cx,
            |s, cx| s.production_job(Job::PreviewTexture(false), cx),
        ));
        if let Some(c) = ui.route.texture_candidate() {
            view = view.child(small(if c.target.is_some() {
                "Texture replacement verified in a reopened BLEND."
            } else {
                "Current maps audited independently. No additional repair applied."
            }));
            if let Some(t) = &c.target {
                view = view.child(small(format!(
                    "{} · {} · {} × {}",
                    t.material, t.channel, t.width, t.height
                )));
            }
            actions = actions
                .child(button(
                    "texture-show-after",
                    "Preview candidate",
                    ui.texture_view == Some(true),
                    cx,
                    |s, cx| s.production_job(Job::PreviewTexture(true), cx),
                ))
                .child(button(
                    "texture-export",
                    "Export BLEND + texture audit",
                    false,
                    cx,
                    |s, cx| s.show_path(PathAction::ProductionTextureEvidence, cx),
                ));
        }
        if active {
            actions = actions
                .child(button(
                    "scan-texture-slots",
                    "Scan texture slots",
                    false,
                    cx,
                    |s, cx| s.production_job(Job::ScanTextures, cx),
                ))
                .child(button(
                    "texture-keep",
                    "Keep current textures · audit",
                    false,
                    cx,
                    |s, cx| s.production_job(Job::RepairTexture(None), cx),
                ));
        }
        if let Some(accepted) = ui.route.accepted_character_correction() {
            view = view.child(small(format!(
                "Accepted Workbench texture correction · {}",
                &accepted.model.sha256[..12]
            )));
        }
        if active {
            view = view.child(self.character_workbench_controls(cx));
        }
        view = view.child(actions);
        let correction = self.showing_character_correction();
        if (ui.texture_view.is_some() || correction)
            && let Some(surface) = &ui.preview
        {
            let mut cameras = div().flex().flex_wrap().gap_2();
            for (id, label, yaw) in [
                ("tex-front", "Front", 0.),
                ("tex-left", "Left", -std::f32::consts::FRAC_PI_2),
                ("tex-right", "Right", std::f32::consts::FRAC_PI_2),
                ("tex-back", "Back", std::f32::consts::PI),
            ] {
                cameras = cameras.child(button(id, label, false, cx, move |s, cx| {
                    if let Some(surface) = &s.production_ui.preview {
                        surface.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                    }
                }));
            }
            let viewport = div().h(px(350.)).bg(rgb(0x171717));
            view = view.child(panel().p_2().gap_2().child(cameras)
                .children((!correction).then(||self.review_reference_controls(cx)).flatten())
                .child(if correction {
                // Fix only the Workbench's scroll-clipped nested viewport.
                // Its inner canvas must fill the actual visible review area.
                viewport.id("character-workbench-surface").relative().w_full().overflow_hidden()
                    .child(div().absolute().top_0().right_0().bottom_0().left_0().flex().child(surface.clone()))
                    .into_any_element()
            } else {
                viewport.relative().overflow_hidden().child(surface.clone())
                    .children(self.review_reference_layer()).into_any_element()
            }));
        }
        if let Some(targets) = ui.route.texture_targets() {
            if targets.is_empty() {
                view=view.child(small("No supported standalone image nodes were detected. Shared or procedural maps were left untouched."));
            }
            for (i, t) in targets.iter().enumerate() {
                let mut row = panel().p_2().flex_row().items_center().gap_2().child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(small(t.material.clone()))
                        .child(small(format!("{} · {} × {}", t.channel, t.width, t.height))),
                );
                if active {
                    row = row.child(button(
                        ("texture-replace", i),
                        "Replace with PNG",
                        false,
                        cx,
                        move |s, cx| s.show_path(PathAction::ProductionTexture(i), cx),
                    ));
                }
                view = view.child(row);
            }
        }
        view
    }
    fn final_export_stage(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let ui = &self.production_ui;
        let mut view = div().flex().flex_col().gap_2().flex_shrink_0().child(small(
            "Create a rigged GLB from the approved weight master. Blender reopens it and a separate process checks winding, skin, UVs, normals, maps and bound motion. This does not run Unity."
        ));
        if active && ui.route.final_candidate().is_none() {
            view = view.child(div().flex().child(button(
                "prepare-final-glb",
                "Build and verify GLB",
                true,
                cx,
                |s, cx| s.production_job(Job::PrepareFinal, cx),
            )));
        }
        let Some(c) = ui.route.final_candidate() else {
            return view.child(small("No final candidate yet."));
        };
        let row = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(button(
                "preview-final-glb",
                "Preview actual GLB",
                ui.final_view,
                cx,
                |s, cx| s.production_job(Job::PreviewFinal, cx),
            ))
            .children(active.then(|| {
                button(
                    "rebuild-final-glb",
                    "Rebuild candidate",
                    false,
                    cx,
                    |s, cx| s.production_job(Job::PrepareFinal, cx),
                )
            }))
            .children((ui.route.completed == 16).then(|| {
                button(
                    "export-final-package",
                    "Export GLB + editable BLEND",
                    true,
                    cx,
                    |s, cx| s.show_path(PathAction::ProductionFinalExport, cx),
                )
            }))
            .children((ui.route.completed == 16).then(|| {
                button(
                    "export-final-fbx",
                    if c.checked_clips == 0 {
                        "Export bind-pose FBX"
                    } else {
                        "Export FBX with clips"
                    },
                    false,
                    cx,
                    |s, cx| s.show_path(PathAction::ProductionFinalFbx, cx),
                )
            }))
            .children((ui.route.completed == 16).then(|| {
                button(
                    "export-final-obj",
                    "Export static OBJ + MTL",
                    false,
                    cx,
                    |s, cx| s.show_path(PathAction::ProductionFinalObj, cx),
                )
            }));
        view = view.child(panel().p_3().gap_2()
            .child(title(if ui.route.completed == 16 { "Final approved" } else { "Independently verified candidate" }))
            .child(small(format!("{} triangles · {} bones · {} clips · {} sampled frames",c.triangles,c.bones,c.checked_clips,c.sampled_frames)))
            .child(small("Includes a separately reopened, byte-identical editable BLEND. The in-app preview shows the bind mesh, not motion."))
            .children((ui.route.completed==16).then(|| small(if c.checked_clips==0 {
                "Optional FBX: rest geometry, skin and embedded base maps. Extra PBR maps are provided separately; Unity is not run."
            } else {
                "FBX export bakes the approved clips and reopens them in Blender to check motion. GLB and the editable BLEND remain available."
            })))
            .child(row));
        if ui.final_view
            && let Some(surface) = &ui.preview
        {
            let mut cameras = div().flex().flex_wrap().gap_2();
            for (id, name, yaw) in [
                ("front", "Front", 0.),
                ("left", "Left", -std::f32::consts::FRAC_PI_2),
                ("right", "Right", std::f32::consts::FRAC_PI_2),
                ("back", "Back", std::f32::consts::PI),
            ] {
                cameras = cameras.child(button(
                    SharedString::from(format!("final-view-{id}")),
                    name,
                    false,
                    cx,
                    move |s, cx| {
                        if let Some(surface) = &s.production_ui.preview {
                            surface.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                        }
                    },
                ));
            }
            view = view.child(
                panel()
                    .p_2()
                    .gap_2()
                    .child(cameras)
                    .children(self.review_reference_controls(cx))
                    .child(div().relative().overflow_hidden().h(px(350.)).bg(rgb(0x171717))
                        .child(surface.clone()).children(self.review_reference_layer())),
            );
        }
        view
    }

    fn weight_cleanup_stage(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let ui = &self.production_ui;
        let mut view=div().flex().flex_col().gap_2().flex_shrink_0();
        if active {
            let choices=ui.route.live_rigged_join_previews().collect::<Vec<_>>();
            if !choices.is_empty(){
                let mut join=panel().p_2().gap_2().child(title("Rigged join previews"))
                    .child(small(if ui.route.joined_weight_audit().is_some(){
                        "Weight cleanup source: the selected joined rig. The approved texture master is kept."
                    } else {
                        "Weight cleanup source: the original approved texture master."
                    }));
                let mut rows=div().flex().flex_wrap().gap_2();
                for (index,candidate) in choices.iter().enumerate(){
                    let key=candidate.audit_id().to_owned();
                    let (meshes,bones,triangles)=candidate.summary();
                    let current=ui.rigged_join_view.as_ref().is_some_and(|(id,_)|id==&key);
                    rows=rows.child(button(SharedString::from(format!("inspect-joined-rig-{}",index+1)),
                        SharedString::from(format!("Preview {} · {meshes} meshes · {bones} bones · {triangles} tris",index+1)),
                        current,cx,move |s,cx|s.production_job(Job::PreviewRiggedJoin(key.clone()),cx)));
                }
                if ui.route.joined_weight_audit().is_some() && ui.route.weight_candidate().is_none() {
                    rows=rows.child(button("use-original-weight-input","Use original for weights",false,cx,
                        |s,cx|s.production_job(Job::UseJoinedWeightInput(None),cx)));
                }
                join=join.child(rows);
                if let Some((shown,surface))=&ui.rigged_join_view
                    && choices.iter().any(|p|p.audit_id()==shown.as_str()) {
                    let mut angles=div().flex().flex_wrap().gap_2();
                    for (id,name,yaw) in [("join-rig-front","Front",0.),
                        ("join-rig-side","Side",std::f32::consts::FRAC_PI_2),
                        ("join-rig-back","Back",std::f32::consts::PI)]{
                        angles=angles.child(button(id,name,false,cx,move |s,cx|{
                            if let Some((_,surface))=&s.production_ui.rigged_join_view {
                                surface.update(cx,|render,cx| render.set_view(guide_view(yaw),false,cx));
                            }
                        }));
                    }
                    if ui.route.weight_candidate().is_none() && ui.route.joined_weight_audit()!=Some(shown.as_str()) {
                        let key=shown.clone();
                        angles=angles.child(div().id("use-reviewed-joined-weight-input").px_2().py_1()
                            .border_1().border_color(rgb(LINE)).bg(rgb(PANEL)).text_color(rgb(WHITE))
                            .text_size(px(12.)).cursor_pointer().hover(|d|d.bg(rgb(0x272727)))
                            .child("Use this joined rig for weights")
                            .on_click(cx.listener(move |s,_,window,cx|{
                                let ui=&s.production_ui;
                                if s.page!=Page::Production || ui.chosen!=14 || ui.route.completed!=14 || !ui.rigged_join_view
                                    .as_ref().is_some_and(|(id,surface)|id==&key && surface.read(cx).capture_frame(window).is_some()) {
                                    s.production_ui.note=Some("Wait for the matching rig preview to finish drawing fully before selecting it.".into());
                                    cx.notify();
                                    return;
                                }
                                s.production_job(Job::UseJoinedWeightInput(Some(key.clone())),cx);
                            })));
                    }
                    join=join.child(angles).child(div().id("rigged-join-viewport").h(px(192.)).bg(rgb(0x171717)).child(surface.clone()));
                }
                view=view.child(join);
            }
        }
        view=view.child(small("Four-influence target. Keep the highest weights only on over-limit vertices, normalize those rows, and verify all other vertices, materials, UVs and bones remained unchanged."));
        if let Some(original) = ui.route.returned_rig() {
            view = view.child(small(format!(
                "Input maximum: {} bone influences · {} bound vertices",
                original.max_influences, original.weighted_vertices
            )));
            if active {
                let cap = original.max_influences > 4;
                view = view.child(div().flex().flex_wrap().gap_2().child(button(
                    "make-weight-candidate",
                    if cap {
                        "Create four-influence candidate"
                    } else {
                        "Audit weights without edits"
                    },
                    true,
                    cx,
                    move |s, cx| s.production_job(Job::CleanupWeights(cap), cx),
                )));
            }
        }
        let Some(w) = ui.route.weight_candidate() else {
            return view.child(small("No weight decision yet."));
        };
        view=view.child(panel().p_3().gap_2()
            .child(title(if ui.route.completed>14 {"Approved weights"} else {"Audited weight candidate"}))
            .child(small(format!("Maximum {} → {} · {} of {} vertices edited",w.before_max,w.after_max,w.changed_vertices,w.vertices)))
            .child(small("Reopened audit verified exact rows and unchanged mesh, materials, skeleton and actions. Rest-pose preview does not certify deformation quality."))
            .child(div().flex().flex_wrap().gap_2()
                .child(button("show-weights-preview","Preview rest pose",ui.weights_view,cx,|s,cx|s.production_job(Job::PreviewWeights,cx)))
                .child(button("export-weights-evidence","Export BLEND + weight audit",false,cx,
                   |s,cx|s.show_path(PathAction::ProductionWeightsEvidence,cx)))));
        if ui.weights_view
            && let Some(surface) = &ui.preview
        {
            let mut cameras = div().flex().flex_wrap().gap_2();
            for (id, label, yaw) in [
                ("weights-front", "Front", 0.),
                ("weights-left", "Left", -std::f32::consts::FRAC_PI_2),
                ("weights-right", "Right", std::f32::consts::FRAC_PI_2),
                ("weights-back", "Back", std::f32::consts::PI),
            ] {
                cameras = cameras.child(button(id, label, false, cx, move |s, cx| {
                    if let Some(surface) = &s.production_ui.preview {
                        surface.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                    }
                }));
            }
            view = view.child(
                panel()
                    .p_2()
                    .gap_2()
                    .child(cameras)
                    .children(self.review_reference_controls(cx))
                    .child(div().relative().overflow_hidden().h(px(350.)).bg(rgb(0x171717))
                        .child(surface.clone()).children(self.review_reference_layer())),
            );
        }
        view
    }
}

fn guide_view(yaw: f32) -> raster::View {
    raster::View {
        yaw,
        pitch: 0.,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
