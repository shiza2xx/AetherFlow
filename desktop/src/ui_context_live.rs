use crate::{Camera, Page, Studio, Tab, projects, model_surface::{CaptureStamp, ModelSurface}};
use gpui::{AnyElement, Context, Entity, EntityId, IntoElement, Styled, Task, Window, canvas, px};
use serde_json::{Value, json};
use std::{cell::{Cell, RefCell}, rc::Rc};
use std::{sync::Arc, time::{Duration, Instant}};
use uuid::Uuid;

mod camera;
mod navigation;
mod module_panel;
mod playback;
mod scene_part;
mod delivery;
mod export_cancel;
mod editor_open;
pub(crate) use editor_open::{Owner as EditorOpenOwner,Command as EditorOpenCommand,request as request_editor_open};
pub(crate) use export_cancel::{Owner as ExportCancelOwner,Command as ExportCancelCommand,request as request_export_cancel};
pub(crate) use delivery::{Issue as IssueFinalDelivery, Recover as RecoverFinalDelivery, SeparateFormat as FinalSeparateFormat,
    request as request_final_delivery, request_issue as request_final_issue};
pub(crate) use scene_part::{SelectPart as ScenePartCommand, request as request_scene_part};
pub(crate) use playback::{Command as PlaybackCommand, request as request_playback};
pub(crate) use module_panel::{OpenModule as ModulePanelCommand,ManagedSelection as ModuleManagedSelection,OpenMaterialEditor as MaterialEditorCommand};
use module_panel::GeometryTarget;
use transport::Navigation;
use navigation::{AssetReceipt, NavWitness, OpenScreen, ProductionReceipt, Screen};
mod transport;
use camera::{Command, Preset, Witness};
pub(crate) use transport::{Capability, scope_tag};

const SESSION: Duration = Duration::from_secs(30 * 60);

struct Live {
    project: String,
    instance: Uuid,
    endpoint: transport::Endpoint,
    _receiver: Task<()>,
    pending: Option<transport::NativeQuery>,
    camera_enabled: bool,
    proof: Rc<RefCell<Option<PaintProof>>>,
    awaiting: Option<AwaitingCamera>,
    navigation_enabled: bool,
    nav: Rc<RefCell<Option<NavWitness>>>,
    observed_screen: Option<Screen>,
    nav_acknowledgement: Option<(transport::NativeQuery, OpenScreen)>,
    geometry: Rc<RefCell<Option<GeometryTarget>>>,
    module_awaiting: Rc<RefCell<Option<AwaitingModule>>>,
    material_editor_awaiting: Rc<RefCell<Option<AwaitingMaterialEditor>>>,
    playback_enabled: bool,
    playback_proof: Rc<RefCell<Option<playback::Proof>>>,
    playback_wait: Option<playback::Waiting>,
    scene_proof: Rc<RefCell<Option<scene_part::Proof>>>,
    scene_awaiting: Rc<RefCell<Option<scene_part::Awaiting>>>,
    delivery_proof: Rc<RefCell<Option<delivery::Target>>>,
    delivery_wait: Rc<RefCell<Option<delivery::Awaiting>>>,
    delivery_issue_wait: Rc<RefCell<Option<delivery::AwaitingIssue>>>,
    export_cancel_proof: Rc<RefCell<Option<export_cancel::Target>>>,
    export_cancel_wait: Rc<RefCell<Option<export_cancel::Awaiting>>>,
    editor_open_proof: Rc<RefCell<Option<editor_open::Target>>>,
    editor_open_wait: Rc<RefCell<Option<editor_open::Awaiting>>>,
}

struct AwaitingMaterialEditor {
    query: transport::NativeQuery,
    command: MaterialEditorCommand,
    panel: Arc<()>,
}

struct AwaitingModule {
    query: transport::NativeQuery,
    command: ModulePanelCommand,
    panel: Arc<()>,
}

#[derive(Clone)]
struct PaintProof {
    witness: Witness,
    stamp: CaptureStamp,
    surface: EntityId,
    view_serial: u64,
    character_generation: u64,
}

struct AwaitingCamera {
    query: transport::NativeQuery,
    command: Command,
    before: CaptureStamp,
    surface: EntityId,
    view_serial: u64,
    character_generation: u64,
    desired: crate::raster::View,
}

struct FrameTarget {
    witness: Witness,
    surface: Entity<ModelSurface>,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct State(Option<Live>, Cell<u64>);
impl State {
    pub(crate) fn enabled(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.endpoint.current_capability().is_some())
    }
    pub(crate) fn stop(&mut self) {
        self.0.take();
    }
    pub(crate) fn retire_delivery(&self) {
        if let Some(state)=&self.0 {
            state.delivery_proof.borrow_mut().take();
            state.delivery_wait.borrow_mut().take();
            state.delivery_issue_wait.borrow_mut().take();
            state.export_cancel_proof.borrow_mut().take();
            state.export_cancel_wait.borrow_mut().take();
        }
    }

    pub(crate) fn editor_open_enabled(&self)->bool{
        self.0.as_ref().is_some_and(|s|s.navigation_enabled && s.endpoint.current_capability().is_some())
    }
    pub(crate) fn editor_open_paint(&self,cmd:&EditorOpenCommand)->Option<AnyElement>{
        let pending=self.0.as_ref()?.editor_open_wait.clone();
        if !pending.borrow().as_ref().is_some_and(|w|&w.command==cmd){return None;}
        let cmd=cmd.clone();
        Some(canvas(|_,_,_|(),move|bounds,(),window,_|{
            if crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none(){return;}
            if !pending.borrow().as_ref().is_some_and(|w|w.command==cmd){return;}
            if let Some(w)=pending.borrow_mut().take() && Instant::now()<w.query.expires {
                w.query.reply(Some(cmd.displayed()));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(12.)).into_any_element())
    }

    pub(crate) fn export_cancel_paint(&self,owner:&ExportCancelOwner,
        control:crate::production::blender_job_control::ExportControl)->Option<AnyElement>{
        let state=self.0.as_ref()?;
        let pending=state.export_cancel_wait.clone();
        if !pending.borrow().as_ref().is_some_and(|w|w.command.export_cancel_target.matches_owner(owner)){return None;}
        let owner=owner.clone();
        Some(canvas(|_,_,_|(),move|bounds,(),window,_|{
            if !control.can_offer_live_cancel() || crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none(){return;}
            if !pending.borrow().as_ref().is_some_and(|w|w.command.export_cancel_target.matches_owner(&owner)){return;}
            if let Some(w)=pending.borrow_mut().take() && Instant::now()<w.query.expires{
                w.query.reply(Some(w.command.displayed()));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(12.)).into_any_element())
    }

    pub(crate) fn final_issue_paint(&self,revision:u64,sha256:&str,card:&str,generation:u64,
        separate_format:Option<FinalSeparateFormat>)->Option<AnyElement> {
        let state=self.0.as_ref()?;
        let pending=state.delivery_issue_wait.clone();
        if !pending.borrow().as_ref().is_some_and(|w|w.cmd.expected_revision==revision
            && w.cmd.final_glb_sha256==sha256 && w.cmd.target.character_id==card
            && w.cmd.target.card_generation==generation && w.cmd.separate_format==separate_format)
        {
            return None;
        }
        Some(canvas(|_,_,_|(),move|bounds,(),window,_|{
            if crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none(){
                return;
            }
            if let Some(w)=pending.borrow_mut().take(){
                w.query.reply(Some(w.cmd.shown()));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(12.)).into_any_element())
    }

    pub(crate) fn final_delivery_paint(&self,receipt:&crate::production::FinalDelivery,
        card:&str,generation:u64) -> Option<AnyElement> {
        let state=self.0.as_ref()?;
        let pending=state.delivery_wait.clone();
        let matches=|w:&delivery::Awaiting|w.cmd.delivery_id==receipt.id && w.revision==receipt.revision
            && w.cmd.target.character_id==card && w.cmd.target.card_generation==generation;
        if !pending.borrow().as_ref().is_some_and(matches) {return None;}
        let id=receipt.id.clone();
        Some(canvas(|_,_,_|(),move |bounds,(),window,_|{
            if crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none()
                || !pending.borrow().as_ref().is_some_and(|w| w.cmd.delivery_id==id)
            {
                return;
            }
            if let Some(w)=pending.borrow_mut().take() {
                w.query.reply(Some(w.cmd.shown(w.revision)));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(12.)).into_any_element())
    }

    pub(crate) fn scene_observe(&self, owner:Option<&crate::model_parts::Owner>) {
        if let Some(state)=&self.0 {
            if state.scene_proof.borrow().as_ref().is_some_and(|p|Some(&p.owner)!=owner) {
                state.scene_proof.borrow_mut().take();
            }
            if state.scene_awaiting.borrow().as_ref().is_some_and(|w|Some(&w.owner)!=owner) {
                state.scene_awaiting.borrow_mut().take();
            }
        }
    }

    pub(crate) fn scene_changed(&self) {
        if let Some(state)=&self.0 {
            state.scene_proof.borrow_mut().take();
            state.scene_awaiting.borrow_mut().take();
        }
    }

    pub(crate) fn scene_selection_paint(&self,owner:&crate::model_parts::Owner,
        row:&crate::model_parts::PartRow) -> Option<AnyElement> {
        let state=self.0.as_ref()?;
        let pending=state.scene_awaiting.clone();
        if !pending.borrow().as_ref().is_some_and(|w|w.owner==*owner && w.cmd.node_index==row.node) {
            return None;
        }
        let owner=owner.clone();
        let node=row.node;
        let label=row.label.clone();
        Some(canvas(|_,_,_|(),move |bounds,(),window,_|{
            if crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none()
                || !pending.borrow().as_ref().is_some_and(|w|w.owner==owner && w.cmd.node_index==node)
            {
                return;
            }
            if let Some(w)=pending.borrow_mut().take() {
                w.query.reply(Some(w.cmd.receipt(&label)));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(12.)).into_any_element())
    }

    pub(crate) fn module_paint(&self, panel: &Arc<()>, operation: Option<uuid::Uuid>) -> Option<AnyElement> {
        let state = self.0.as_ref()?;
        let awaiting = state.module_awaiting.clone();
        let same = awaiting.borrow().as_ref().is_some_and(|a| Arc::ptr_eq(&a.panel, panel) && a.command.managed.as_ref().map(|m| m.operation_id) == operation);
        if !same { return None; }
        let panel = panel.clone();
        Some(canvas(|_,_,_| (), move |bounds, (), window, _| {
            if !awaiting.borrow().as_ref().is_some_and(|a| Arc::ptr_eq(&a.panel, &panel) && a.command.managed.as_ref().map(|m| m.operation_id) == operation)
                || crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none() {
                return;
            }
            if let Some(action) = awaiting.borrow_mut().take() {
                action.query.reply(Some(action.command.receipt()));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(16.)).into_any_element())
    }

    pub(crate) fn material_editor_paint(&self,panel:&Arc<()>,operation:uuid::Uuid) -> Option<AnyElement> {
        let awaiting=self.0.as_ref()?.material_editor_awaiting.clone();
        if !awaiting.borrow().as_ref().is_some_and(|r|Arc::ptr_eq(&r.panel,panel) && r.command.material.operation_id==operation) {
            return None;
        }
        let panel=panel.clone();
        Some(canvas(|_,_,_| (),move |bounds,(),window,_|{
            if crate::model_surface::review_clip(bounds,window.content_mask().bounds).is_none()
                || !awaiting.borrow().as_ref().is_some_and(|r|Arc::ptr_eq(&r.panel,&panel)
                    && r.command.material.operation_id==operation && Instant::now()<r.query.expires)
            {
                return;
            }
            if let Some(action)=awaiting.borrow_mut().take(){
                action.query.reply(Some(action.command.receipt()));
            }
        }).absolute().top_0().left_0().w(px(1.)).h(px(16.)).into_any_element())
    }

    pub(crate) fn changed_view(&self) {
        self.1.set(self.1.get().wrapping_add(1));
        if let Some(state) = &self.0 {
            state.proof.borrow_mut().take();
        }
    }
}

fn screen(page: Page) -> &'static str {
    match page {
        Page::Dashboard => "Dashboard",
        Page::Projects => "Projects",
        Page::Characters | Page::Production => "Characters",
        Page::Assets => "Assets",
        Page::References => "Gallery",
        Page::Notebook => "Notebook",
        Page::Tasks => "Planner",
        Page::Unity => "Unity Activity",
        Page::Settings => "Settings",
        Page::Workbench => "3D Workbench",
        Page::Review => "Model Review",
    }
}

impl Studio {
    pub(crate) fn temporary_ui_context_config(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        self.temporary_ui_config(false, false, false, cx)
    }

    pub(crate) fn temporary_viewer_config(&mut self, camera_enabled: bool, cx: &mut Context<Self>)
        -> Result<String, String>
    {
        self.temporary_ui_config(camera_enabled, false, false, cx)
    }

    pub(crate) fn temporary_navigation_config(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        self.temporary_ui_config(false, true, false, cx)
    }

    pub(crate) fn temporary_playback_config(&mut self, cx: &mut Context<Self>) -> Result<String,String> {
        self.temporary_ui_config(false,false,true,cx)
    }

    fn temporary_ui_config(&mut self, camera_enabled: bool, navigation_enabled: bool,
        playback_enabled: bool, cx: &mut Context<Self>)
        -> Result<String, String>
    {
        self.live_ui_context.stop();
        let active = self.project.as_ref().ok_or("Open a managed project first.")?;
        let (root, info) = projects::inspect_project(&active.root)?;
        if self.catalog_root.as_ref() != Some(&root) || info.id != active.info.id {
            return Err("The exact project window changed. Reopen Projects.".into());
        }
        let base = crate::project_mcp::command_config(&root)?;
        let (endpoint, rx) = transport::Endpoint::start_with_playback(info.id.clone(), scope_tag(&root,&info.id), SESSION, camera_enabled, navigation_enabled, playback_enabled)
            .map_err(str::to_string)?;
        let cap = endpoint.current_capability().ok_or(transport::NOT_LIVE)?;
        let (port, proof) = cap.values();
        let instance = Uuid::new_v4();
        let task = cx.spawn(async move |entity, cx| {
            while let Ok(request) = rx.recv().await {
                let updated = entity.update(cx, |studio, cx| {
                    let Some(state) = studio.live_ui_context.0.as_mut() else { return; };
                    if state.instance != instance || state.project != request.requested_project
                        || Instant::now() >= request.expires || state.pending.is_some() || state.awaiting.is_some() || state.nav_acknowledgement.is_some() {
                        return;
                    }
                    if state.material_editor_awaiting.borrow().as_ref().is_some_and(|a| Instant::now() >= a.query.expires) {
                        state.material_editor_awaiting.borrow_mut().take();
                    }
                    if state.module_awaiting.borrow().as_ref().is_some_and(|a| Instant::now() >= a.query.expires) {
                        state.module_awaiting.borrow_mut().take();
                    }
                    if state.playback_wait.as_ref().is_some_and(|w|Instant::now() >= w.query.expires) {
                        state.playback_wait.take();
                    }
                    if state.scene_awaiting.borrow().as_ref().is_some_and(|w|Instant::now()>=w.query.expires) {
                        state.scene_awaiting.borrow_mut().take();
                    }
                    if state.delivery_wait.borrow().as_ref().is_some_and(|w|Instant::now()>=w.query.expires) {
                        state.delivery_wait.borrow_mut().take();
                    }
                    if state.delivery_issue_wait.borrow().as_ref().is_some_and(|w|Instant::now()>=w.query.expires) {
                        state.delivery_issue_wait.borrow_mut().take();
                    }
                    if state.export_cancel_wait.borrow().as_ref().is_some_and(|w|Instant::now()>=w.query.expires) {
                        state.export_cancel_wait.borrow_mut().take();
                    }
                    if state.editor_open_wait.borrow().as_ref().is_some_and(|w|Instant::now()>=w.query.expires) {
                        state.editor_open_wait.borrow_mut().take();
                    }
                    if state.editor_open_wait.borrow().is_some() {return;}
                    if state.module_awaiting.borrow().is_some() || state.material_editor_awaiting.borrow().is_some() || state.playback_wait.is_some()
                        || state.scene_awaiting.borrow().is_some() || state.delivery_wait.borrow().is_some()
                        || state.delivery_issue_wait.borrow().is_some() || state.export_cancel_wait.borrow().is_some() { return; }
                    state.pending = Some(request);
                    cx.notify();
                });
                if updated.is_err() { break; }
            }
        });
        self.live_ui_context.0 = Some(Live {
            project: info.id,
            instance,
            endpoint,
            _receiver: task,
            pending: None,
            camera_enabled,
            proof: Default::default(),
            awaiting: None,
            navigation_enabled,
            nav: Default::default(),
            observed_screen: None,
            nav_acknowledgement: None,
            geometry: Default::default(),
            module_awaiting: Default::default(),
            material_editor_awaiting: Default::default(),
            playback_enabled,
            playback_proof: Default::default(),
            playback_wait: None,
            scene_proof: Default::default(),
            scene_awaiting: Default::default(),
            delivery_proof: Default::default(),
            delivery_wait: Default::default(),
            delivery_issue_wait: Default::default(),
            export_cancel_proof:Default::default(),
            editor_open_proof:Default::default(),
            editor_open_wait:Default::default(),
            export_cancel_wait:Default::default(),
        });
        // The temporary session never writes a proof to project/book or logs.
        Ok(format!("{base}\nenv = {{ AETHERFLOW_UI_CONTEXT_PORT = \"{port}\", AETHERFLOW_UI_CONTEXT_PROOF = \"{proof}\" }}"))
    }

    fn camera_target(&self, project: &str, instance: Uuid) -> Option<FrameTarget> {
        if self.page != Page::Review || self.tab != Tab::Review || !self.in_character_scope()
            || self.asset_comparison.active() || self.import_busy || self.chat.busy()
            || self.entry.is_some() || self.drag.is_some() || self.glb.is_none()
            || self.viewport_capture.camera_change_blocked() || self.look != crate::raster::Look::Material
            || self.archive_ui.open
        {
            return None;
        }
        let card = self.catalog.selected()?;
        let root = self.catalog_root.as_ref()?;
        if !self.project.as_ref().is_some_and(|p| p.root == *root && p.info.id == project) {
            return None;
        }
        let slot = self.slot?;
        let revision = self.review_state.get(slot)?;
        let slot = match slot {
            crate::workspace::Slot::Current => camera::Slot::Current,
            crate::workspace::Slot::Candidate => camera::Slot::Candidate,
            crate::workspace::Slot::Previous => camera::Slot::Previous,
        };
        Some(FrameTarget {
            witness: Witness { project_id: project.into(), window_instance: instance,
                owner_id: card.id.clone(), slot, revision_sha256: revision.id().into(),
                presented_view_id: Uuid::nil() },
            surface: self.surface.clone()?,
            generation: card.generation(),
        })
    }

    pub(crate) fn service_live_camera(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(state) = self.live_ui_context.0.as_ref() else { return; };
        let target = self.camera_target(&state.project, state.instance);
        let view_serial = self.live_ui_context.1.get();
        let state = self.live_ui_context.0.as_mut().unwrap();

        if let Some(action) = state.awaiting.take() {
            if Instant::now() >= action.query.expires { return; }
            let Some(mut target) = target else { return; };
            if view_serial != action.view_serial || target.surface.entity_id() != action.surface
                || target.generation != action.character_generation
                || !Command::is_same_source(&action.command.target, &target.witness)
            {
                return;
            }
            if let Some(frame) = target.surface.read(cx).capture_frame(window)
                && frame.stamp != action.before && frame.view() == action.desired
            {
                target.witness.presented_view_id = Uuid::new_v4();
                if action.command.verify_ack(&target.witness, Some(action.command.preset), false).is_ok() {
                    let result = camera_result(&action.command, &target.witness, false);
                    *state.proof.borrow_mut() = Some(PaintProof {
                        witness: target.witness, stamp: frame.stamp, surface: action.surface,
                        view_serial, character_generation: target.generation,
                    });
                    action.query.reply(Some(result));
                    return;
                }
            }
            // Even when a GPU result has not arrived yet, keep at most this
            // one bounded pending acknowledgement alive in this window.
            state.awaiting = Some(action);
            window.request_animation_frame();
            return;
        }

        if !state.pending.as_ref().is_some_and(|q| q.camera.is_some()) { return; }
        let mut query = state.pending.take().unwrap();
        let command = query.camera.take().unwrap();
        if Instant::now() >= query.expires || !state.camera_enabled { return; }
        let Some(mut target) = target else { return; };
        let Some(frame) = target.surface.read(cx).capture_frame(window) else { return; };
        let Some(proof) = state.proof.borrow().as_ref().cloned() else { return; };
        if !Command::is_same_source(&target.witness, &proof.witness)
            || target.generation != proof.character_generation || frame.stamp != proof.stamp
            || view_serial != proof.view_serial || target.surface.entity_id() != proof.surface
            || command.authorize(state.camera_enabled, false, Some(&proof.witness)).is_err()
            || Instant::now() >= query.expires
        {
            return;
        }
        state.proof.borrow_mut().take();

        let desired = match command.preset {
            Preset::Front => Camera::Front, Preset::Right => Camera::Side,
            Preset::Left => Camera::Left, Preset::Back => Camera::Back, Preset::Top => Camera::Top,
        };
        let (yaw,pitch) = desired.angles(0.,0.);
        let wanted = crate::raster::View { yaw, pitch, pan: glam::Vec2::ZERO, ..frame.view() };
        // Selecting an equivalent preset from Orbit may alter the button
        // state without changing the existing valid rendered camera.
        if wanted == frame.view() {
            self.camera = desired;
            target.witness.presented_view_id = Uuid::new_v4();
            let result = camera_result(&command, &target.witness, true);
            *state.proof.borrow_mut() = Some(PaintProof {
                witness: target.witness, stamp: frame.stamp, surface: proof.surface,
                view_serial, character_generation: target.generation,
            });
            query.reply(Some(result));
            return;
        }
        self.camera = desired;
        self.pan = glam::Vec2::ZERO;
        self.adjust(cx);
        let serial = self.live_ui_context.1.get();
        self.live_ui_context.0.as_mut().unwrap().awaiting = Some(AwaitingCamera {
            query, command, before: frame.stamp, surface: proof.surface,
            view_serial: serial, character_generation: target.generation, desired: wanted,
        });
        window.request_animation_frame();
    }

    fn remote_can_leave_screen(&self, cx: &Context<Self>) -> bool {
        if self.entry.is_some() || self.drag.is_some() || self.import_busy || self.chat.busy()
            || self.viewport_capture.camera_change_blocked() || self.archive_ui.open
        {
            return false;
        }
        match self.page {
            Page::References => !self.gallery.remote_navigation_blocked(),
            Page::Notebook => !self.notebook.remote_navigation_blocked(cx),
            Page::Tasks => !self.planner.remote_navigation_blocked(),
            Page::Unity => !self.unity_ui.remote_navigation_blocked(),
            Page::Assets => !self.asset_studio_ui.open && !self.asset_workflow_open
                && !self.sets_ui.open && !self.layout_ui.open && !self.asset_job_open
                && self.asset_job_operation.is_none() && self.asset_batch_queue.is_empty(),
            Page::Characters => !self.character_archive.remote_navigation_blocked() && !self.final_copies.remote_navigation_blocked(),
            Page::Dashboard | Page::Projects | Page::Settings => true,
            _ => false,
        }
    }

    pub(crate) fn service_live_navigation(&mut self, cx: &mut Context<Self>) {
        self.clear_stale_material_editor();
        let current = Screen::from_page(self.page);
        let editor_owner=self.live_managed_editor_owner();
        let cancel_owner=self.live_ui_context.0.as_ref()
            .filter(|s|s.navigation_enabled && (s.export_cancel_proof.borrow().is_some() || s.pending.is_some()))
            .and_then(|_|self.live_export_cancel_owner());
        let recovery_owner = self.live_ui_context.0.as_ref()
            .filter(|s|s.navigation_enabled && (s.delivery_proof.borrow().is_some() || s.pending.is_some()))
            .and_then(|_|self.remote_final_copy_owner());
        let part_owner = self.live_ui_context.0.as_ref()
            .filter(|s| s.navigation_enabled && s.pending.is_some())
            .and_then(|_|self.selectable_scene());
        let geometry = self.live_ui_context.0.as_ref()
            .filter(|s| s.navigation_enabled && (s.geometry.borrow().is_some() || s.pending.is_some()))
            .and_then(|_| self.remote_module_geometry());
        let can_leave = self.remote_can_leave_screen(cx);
        let Some(state) = self.live_ui_context.0.as_mut() else { return; };
        if current!=Some(Screen::Characters) {
            state.delivery_wait.borrow_mut().take();
            state.delivery_issue_wait.borrow_mut().take();
            state.export_cancel_wait.borrow_mut().take();
        }
        if state.export_cancel_proof.borrow().as_ref().is_some_and(|t|
            !cancel_owner.as_ref().is_some_and(|o|t.matches_owner(o)))
        {
            state.export_cancel_proof.borrow_mut().take();
        }
        if state.delivery_proof.borrow().as_ref().is_some_and(|t|
            !recovery_owner.as_ref().is_some_and(|(project,card,generation)|
                t.project_id==*project && t.character_id==*card && t.card_generation==*generation))
        {
            state.delivery_proof.borrow_mut().take();
        }
        if state.observed_screen != current {
            state.observed_screen = current;
            state.nav.borrow_mut().take();
        }
        if state.geometry.borrow().as_ref().is_some_and(|g| {
            !geometry.as_ref().is_some_and(|(job,rev)| g.job_id == *job && g.revision == *rev)
        }) {
            state.geometry.borrow_mut().take();
        }
        if state.editor_open_proof.borrow().as_ref().is_some_and(|t|
            !editor_owner.as_ref().is_some_and(|o|t.matches_owner(o)))
        {
            state.editor_open_proof.borrow_mut().take();
            state.editor_open_wait.borrow_mut().take();
        }
        if !state.pending.as_ref().is_some_and(|q| q.navigation.is_some()) { return; }
        let mut query = state.pending.take().unwrap();
        let next = query.navigation.take();
        if let Some(Navigation::MaterialEditor(command))=next {
            let from=state.geometry.borrow_mut().take();
            if Instant::now()>=query.expires || !state.navigation_enabled
                || !command.allowed(from.as_ref()) || command.geometry.project_id!=state.project
                || command.geometry.window_instance!=state.instance
                || !geometry.as_ref().is_some_and(|(job,revision)| command.geometry.job_id==*job && command.geometry.revision==*revision)
                || !self.project.as_ref().is_some_and(|p|p.info.id==state.project && self.catalog_root.as_ref()==Some(&p.root))
            {return;}
            let Some(panel)=self.open_remote_material_editor(command.material.clone(),cx) else {return;};
            let Some(state)=self.live_ui_context.0.as_mut() else {return;};
            *state.material_editor_awaiting.borrow_mut()=Some(AwaitingMaterialEditor{query,command,panel});
            return;
        }
        if let Some(Navigation::Module(command)) = next {
            let from = state.geometry.borrow_mut().take();
            if Instant::now() >= query.expires || !state.navigation_enabled
                || !command.allowed(from.as_ref())
                || from.as_ref().map(|g| g.project_id.as_str()) != Some(state.project.as_str())
                || !geometry.as_ref().is_some_and(|(job, revision)| command.geometry.job_id == *job
                    && command.geometry.revision == *revision)
                || !self.project.as_ref().is_some_and(|p| p.info.id == state.project && self.catalog_root.as_ref() == Some(&p.root))
            {
                return;
            }
            let Some(panel) = self.open_remote_module_panel(command.item_id, &command.artifact_id, command.managed.clone(), cx) else { return; };
            let Some(state) = self.live_ui_context.0.as_mut() else { return; };
            *state.module_awaiting.borrow_mut() = Some(AwaitingModule { query, command, panel });
            return;
        }
        if let Some(Navigation::Part(cmd))=next {
            let proof=state.scene_proof.borrow_mut().take();
            let Some(proof)=proof else {return;};
            if Instant::now()>=query.expires || !state.navigation_enabled
                || cmd.scene.window_instance!=state.instance || cmd.scene.project_id!=state.project
                || !cmd.exact(Some(&proof.target)) || part_owner.as_ref()!=Some(&proof.owner)
            {
                return;
            }
            if !self.choose_remote_scene_node(&proof.owner,cmd.node_index,cx) {return;}
            let state=self.live_ui_context.0.as_mut().unwrap();
            *state.scene_awaiting.borrow_mut()=Some(scene_part::Awaiting { query,cmd,owner:proof.owner });
            return;
        }
        if let Some(Navigation::Delivery(cmd))=next {
            let proof=state.delivery_proof.borrow_mut().take();
            if Instant::now()>=query.expires || !state.navigation_enabled
                || cmd.target.window_instance!=state.instance || cmd.target.project_id!=state.project
                || !cmd.valid(proof.as_ref())
            {
                return;
            }
            let Ok(revision)=self.prepare_remote_final_copy(&cmd.delivery_id,cx) else {return;};
            let state=self.live_ui_context.0.as_mut().unwrap();
            *state.delivery_wait.borrow_mut()=Some(delivery::Awaiting {query,cmd,revision});
            return;
        }
        if let Some(Navigation::DeliveryIssue(cmd))=next {
            let proof=state.delivery_proof.borrow_mut().take();
            if Instant::now()>=query.expires || !state.navigation_enabled
                || cmd.target.window_instance!=state.instance || cmd.target.project_id!=state.project
                || !cmd.valid(proof.as_ref())
            {
                return;
            }
            if self.prepare_remote_final_issue(cmd.expected_revision,&cmd.final_glb_sha256,cmd.separate_format,cx).is_err() {
                return;
            }
            let state=self.live_ui_context.0.as_mut().unwrap();
            *state.delivery_issue_wait.borrow_mut()=Some(delivery::AwaitingIssue {query,cmd});
            return;
        }
        if let Some(Navigation::EditorOpen(command))=next {
            let proof=state.editor_open_proof.borrow_mut().take();
            let target=&command.editor_open_target;
            let Some(o)=editor_owner else{return;};
            if Instant::now()>=query.expires || !state.navigation_enabled || target.window_instance!=state.instance
                || target.project_id!=state.project || !command.allowed(proof.as_ref()) || !target.matches_owner(&o)
                || !self.show_remote_managed_editor(&o,&command,cx) {return;}
            let state=self.live_ui_context.0.as_mut().unwrap();
            *state.editor_open_wait.borrow_mut()=Some(editor_open::Awaiting{query,command});
            return;
        }
        if let Some(Navigation::ExportCancel(command))=next{
            let proof=state.export_cancel_proof.borrow_mut().take();
            let target=&command.export_cancel_target;
            let Some(owner)=cancel_owner else{return;};
            if Instant::now()>=query.expires || !state.navigation_enabled
                || target.window_instance!=state.instance || target.project_id!=state.project
                || !command.allowed(proof.as_ref()) || !target.matches_owner(&owner)
                || !self.show_remote_export_cancel(&owner,cx)
            {return;}
            let state=self.live_ui_context.0.as_mut().unwrap();
            *state.export_cancel_wait.borrow_mut()=Some(export_cancel::Awaiting{query,command});
            return;
        }
        let Some(Navigation::Screen(command)) = next else { return; };
        if Instant::now() >= query.expires
            || !self.project.as_ref().is_some_and(|p| p.info.id == state.project && self.catalog_root.as_ref() == Some(&p.root))
            || command.confirm_input(state.navigation_enabled, state.nav.borrow().as_ref(), can_leave).is_err()
        {
            return;
        }
        if let Some(target) = command.production.as_ref() {
            if self.mount_checked_production_step(&target.character_id, target.expected_revision, &target.step_key, cx).is_err() {
                return;
            }
            let state = self.live_ui_context.0.as_mut().unwrap();
            state.nav.borrow_mut().take();
            state.observed_screen = None;
            state.nav_acknowledgement = Some((query,command));
            return;
        }
        if let Some(target) = command.asset.as_ref() {
            if self.mount_checked_studio_job(&target.asset_job_id,target.expected_workflow_revision,target.saved_stage,cx).is_err() {
                return;
            }
            let state = self.live_ui_context.0.as_mut().unwrap();
            state.nav.borrow_mut().take();
            state.nav_acknowledgement = Some((query,command));
            return;
        }
        let new_page = command.target.page();
        let same = self.page == new_page;
        // Enter the exact active Assets catalog, not a stale roster from a
        // different viewport. Opening an already selected asset is a no-op on
        // the catalog; we never select another card on behalf of this command.
        if !same && new_page == Page::Assets {
            let Some(root) = self.catalog_root.as_ref() else { return; };
            let Ok(latest) = crate::assets_catalog::Catalog::open(root) else { return; };
            self.assets = latest;
        }
        if !same {
            state.nav.borrow_mut().take();
            self.navigate(new_page, cx);
        }
        if self.page != new_page { return; }
        let state = self.live_ui_context.0.as_mut().unwrap();
        state.observed_screen = Screen::from_page(self.page);
        state.nav_acknowledgement = Some((query,command));
    }

    pub(crate) fn live_ui_paint(&mut self, cx: &Context<Self>) -> Option<AnyElement> {
        let editor_owner=self.live_managed_editor_owner();
        let delivery_target=self.live_ui_context.0.as_ref()
            .filter(|s|s.navigation_enabled && s.pending.is_some())
            .and_then(|_|self.remote_final_copy_owner());
        let cancel_target=self.live_ui_context.0.as_ref().filter(|s|s.navigation_enabled && s.pending.is_some())
            .and_then(|_|self.live_export_cancel_owner());
        let playback_scope = self.live_ui_context.0.as_ref()
            .filter(|s| s.playback_enabled && s.pending.is_some())
            .and_then(|_| self.exact_playback_scope());
        let scene_options=self.live_ui_context.0.as_ref()
            .filter(|s|s.navigation_enabled && s.pending.is_some())
            .and_then(|_|self.selectable_scene())
            .map(|owner| {
                let rows=self.scene_page_rows(&owner);
                (owner,rows)
            });
        let safe_navigation = self.remote_can_leave_screen(cx);
        let geometry_target = self.live_ui_context.0.as_ref()
            .filter(|s| s.navigation_enabled && s.pending.is_some())
            .and_then(|_| self.remote_module_geometry());
        let state = self.live_ui_context.0.as_mut()?;
        let completed_nav = state.nav_acknowledgement.take();
        if let Some((query,command)) = completed_nav {
            if let Some(target) = command.production.as_ref() {
                let painted_project = state.project.clone();
                if self.page != Page::Production || !self.in_character_scope() { return None; }
                let card = self.catalog.selected()?;
                let production = self.production_ui.live_steps(self.workspace.as_deref());
                let receipt = ProductionReceipt {
                    character_id:card.id.clone(),
                    route_revision:production["loadedRevision"].as_u64()?,
                    visible_step_key:production["visibleStepKey"].as_str()?.into(),
                    loaded_saved_step_key:production["loadedSavedStepKey"].as_str().map(str::to_owned),
                };
                if target.confirm_receipt(&receipt).is_err() { return None; }
                let result = json!({"commandId":command.id,"projectId":painted_project,
                    "screen":"characters","mode":"production","uiLive":true,"production":receipt});
                return Some(canvas(|_,_,_| (), move |_,(),_,_| query.reply(Some(result)))
                    .absolute().top_0().left_0().w(px(1.)).h(px(1.)).into_any_element());
            }
            if let Some(target) = command.asset.as_ref() {
                let painted_project = state.project.clone();
                let (asset_job_id, saved_stage, workflow_revision) = self.painted_studio_job()?;
                let receipt = AssetReceipt { asset_job_id, saved_stage, workflow_revision };
                if target.confirm_receipt(&receipt).is_err() { return None; }
                let result = json!({"commandId":command.id,"projectId":painted_project,
                    "screen":"assets","mode":"asset-studio","uiLive":true,"assetStudio":receipt});
                return Some(canvas(|_,_,_| (), move |_,(),_,_| query.reply(Some(result)))
                    .absolute().top_0().left_0().w(px(1.)).h(px(1.)).into_any_element());
            }
            let shown = Screen::from_page(self.page)?;
            let id = state.instance;
            let project_id = state.project.clone();
            let proof = state.nav.clone();
            return Some(canvas(|_,_,_| (), move |_,(),_,_| {
                let issued = NavWitness { project_id, window_instance:id, screen:shown, screen_proof:Uuid::new_v4() };
                if command.confirm_presentation(&issued).is_ok() {
                    let result = json!({"commandId":command.id,"projectId":issued.project_id,
                        "screen":issued.screen, "uiLive":true,"navigationTarget":issued});
                    *proof.borrow_mut() = Some(issued);
                    query.reply(Some(result));
                }
            }).absolute().top_0().left_0().w(px(1.)).h(px(1.)).into_any_element());
        }
        let query = state.pending.take()?;
        let project_id = state.project.clone();
        let instance = state.instance;
        let camera_enabled = state.camera_enabled;
        let navigation_enabled = state.navigation_enabled;
        let nav_screen = (navigation_enabled && safe_navigation).then(|| Screen::from_page(self.page)).flatten();
        let nav = state.nav.clone();
        let geometry = state.geometry.clone();
        let scene_proof=state.scene_proof.clone();
        let delivery_proof=state.delivery_proof.clone();
        let export_cancel_proof=state.export_cancel_proof.clone();
        let editor_open_proof=state.editor_open_proof.clone();
        let playback_proof=state.playback_proof.clone();
        let playback_enabled=state.playback_enabled;
        let proof = state.proof.clone();
        let view_serial = self.live_ui_context.1.get();
        let camera_target = camera_enabled.then(|| self.camera_target(&project_id, instance)).flatten();
        if !self.project.as_ref().is_some_and(|p| {
            p.info.id == project_id && self.catalog_root.as_ref() == Some(&p.root)
        }) || Instant::now() >= query.expires
        {
            query.reply(None);
            return None;
        }
        let exposed_character = matches!(self.page, Page::Characters | Page::Production | Page::Review)
            && self.in_character_scope();
        let character = exposed_character.then(|| self.catalog.selected().unwrap());
        let asset = (matches!(self.page, Page::Assets | Page::Review) && self.in_asset_scope())
            .then(|| self.assets.selected().unwrap());
        let mut context = json!({
            "projectId":project_id, "workspaceInstanceId":instance,
            "screen":screen(self.page),"uiLive":true,"scope":"exact-native-window",
            "mode":match self.page {
                Page::Production=>"production", Page::Workbench=>"model-workbench",
                Page::Review=>"model-review",_=>"screen",
            },
            "characterId":character.map(|c|c.id.clone()),"assetId":asset.map(|a|a.id.clone()),
            "viewer":null, "viewerStatus":"not-verified","cameraControl":camera_enabled,"screenNavigation":navigation_enabled,
        });
        if self.page == Page::Production && exposed_character {
            context["production"] = self.production_ui.live_steps(self.workspace.as_deref());
        }
        if self.page == Page::Assets {
            context["assetStudio"] = self.asset_studio_ui.live_context();
        }
        let review = (self.page == Page::Review && self.tab == Tab::Review
            && exposed_character && !self.asset_comparison.active()
            && !self.import_busy && self.glb.is_some())
            .then(|| self.slot.zip(self.surface.clone())).flatten()
            .and_then(|(slot, surface)| self.review_state.get(slot).map(|rev| {
                (slot, surface, rev.id().to_owned())
            }));
        let motion = self.capture_page_settled.clone();
        Some(canvas(
            |_,_,_| (),
            move |_,(),window,cx| {
                // App reads are tied to the exact GPUI canvas render pass.
                if let Some((slot, surface, revision)) = review {
                    if motion.get() {
                        if let Some(frame) = surface.read(cx).capture_frame(window) {
                            let (w,h) = frame.size();
                            context["viewer"]=json!({
                                "slot":slot.label(),"revisionSha256":revision,
                                "width":w,"height":h,"yaw":frame.view().yaw,"pitch":frame.view().pitch
                            });
                            context["viewerStatus"]=json!("presented");
                            if let Some(mut target) = camera_target {
                                let surface_id = surface.entity_id();
                                let mut proof = proof.borrow_mut();
                                target.witness.presented_view_id = proof.as_ref()
                                    .filter(|old| old.stamp == frame.stamp && old.surface == surface_id
                                        && old.view_serial == view_serial && old.character_generation == target.generation
                                        && Command::is_same_source(&old.witness, &target.witness))
                                    .map(|old| old.witness.presented_view_id).unwrap_or_else(Uuid::new_v4);
                                context["viewer"]["cameraTarget"] = json!(target.witness);
                                *proof = Some(PaintProof {witness: target.witness, stamp:frame.stamp,
                                    surface:surface_id, view_serial, character_generation:target.generation});
                            }
                        }
                    }
                }
                if let Some(shown) = nav_screen {
                    let mut last = nav.borrow_mut();
                    let issued = last.as_ref().filter(|n| n.project_id == project_id
                        && n.window_instance == instance && n.screen == shown).cloned().unwrap_or_else(||
                            NavWitness { project_id:project_id.clone(), window_instance:instance, screen:shown, screen_proof:Uuid::new_v4() });
                    context["navigationTarget"] = json!(issued);
                    *last = Some(issued);
                } else {
                    nav.borrow_mut().take();
                }
                if playback_enabled {
                    let live_project=context["projectId"].as_str().unwrap_or_default().to_owned();
                    playback::paint_context(&mut context,&playback_proof,playback_scope,&live_project,instance,window,cx);
                }
                if navigation_enabled {
                    scene_part::paint_context(&mut context,&scene_proof,scene_options,instance);
                    delivery::paint_context(&mut context,&delivery_proof,delivery_target,instance);
                    export_cancel::paint_context(&mut context,&export_cancel_proof,cancel_target,instance);
                    editor_open::paint_context(&mut context,&editor_open_proof,editor_owner,instance);
                }
                if let Some((job_id, revision)) = geometry_target {
                    let issued = GeometryTarget { project_id, window_instance:instance,
                        job_id, revision, proof:Uuid::new_v4() };
                    context["moduleGeometryTarget"] = json!(issued);
                    *geometry.borrow_mut() = Some(issued);
                } else {
                    geometry.borrow_mut().take();
                }
                query.reply(Some(context));
            }
        ).absolute().top_0().left_0().w(px(1.)).h(px(1.)).into_any_element())
    }
}

fn camera_result(command: &Command, shown: &Witness, no_op: bool) -> Value {
    json!({"projectId":shown.project_id,"commandId":command.id,"preset":command.preset,
        "viewerStatus":"presented","alreadyInView":no_op,"cameraTarget":shown})
}

pub(crate) fn request_camera(cap: Option<Capability>, root: &std::path::Path, project: &str, command: Command)
    -> Result<Value, String>
{
    if command.target.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let value = cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.camera(project, scope_tag(root,project), command.clone()))
        .map_err(str::to_owned)?;
    if value["commandId"] != json!(command.id) || value["preset"] != json!(command.preset)
        || value["viewerStatus"] != "presented"
    {
        return Err(transport::NOT_LIVE.into());
    }
    let shown = serde_json::from_value::<Witness>(value["cameraTarget"].clone())
        .map_err(|_| transport::NOT_LIVE)?;
    let no_op = value["alreadyInView"].as_bool().ok_or(transport::NOT_LIVE)?;
    command.verify_ack(&shown, Some(command.preset), no_op)?;
    Ok(value)
}

pub(crate) use navigation::OpenScreen as NavigationCommand;

pub(crate) fn request_navigation(cap: Option<Capability>, root: &std::path::Path, project: &str,
                                  command: OpenScreen) -> Result<Value,String> {
    if command.from.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let value = cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.navigate(project, scope_tag(root,project),command.clone()))
        .map_err(str::to_owned)?;
    if value["commandId"] != json!(command.id) || value["uiLive"] != true || value["screen"] != json!(command.target) {
        return Err(transport::NOT_LIVE.into());
    }
    if let Some(target) = command.production.as_ref() {
        let receipt = serde_json::from_value::<ProductionReceipt>(value["production"].clone())
            .map_err(|_| transport::NOT_LIVE)?;
        target.confirm_receipt(&receipt)?;
        if value["mode"] != "production" { return Err(transport::NOT_LIVE.into()); }
        return Ok(value);
    }
    if let Some(target) = command.asset.as_ref() {
        let receipt = serde_json::from_value::<AssetReceipt>(value["assetStudio"].clone())
            .map_err(|_| transport::NOT_LIVE)?;
        target.confirm_receipt(&receipt)?;
        if value["mode"] != "asset-studio" { return Err(transport::NOT_LIVE.into()); }
        return Ok(value);
    }
    let shown = serde_json::from_value::<NavWitness>(value["navigationTarget"].clone())
        .map_err(|_| transport::NOT_LIVE)?;
    command.confirm_presentation(&shown)?;
    Ok(value)
}

pub(crate) use camera::Command as CameraCommand;

pub(crate) fn request(cap: Option<Capability>, root: &std::path::Path, project: &str) -> Result<Value, String> {
    cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.request(project, scope_tag(root,project)))
        .map_err(str::to_owned)
}

pub(crate) fn capability_from_subprocess_env() -> Option<Capability> {
    let port=std::env::var("AETHERFLOW_UI_CONTEXT_PORT").ok()?.parse().ok()?;
    let proof=std::env::var("AETHERFLOW_UI_CONTEXT_PROOF").ok()?;
    Capability::from_settings(port,&proof)
}

pub(crate) fn request_module_panel(cap: Option<Capability>, root: &std::path::Path,
    project: &str, command: ModulePanelCommand) -> Result<Value, String>
{
    if command.geometry.project_id != project || !command.allowed(Some(&command.geometry)) {
        return Err("Pass the exact authorized Geometry target and approved Module digest.".into());
    }
    let value = cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.open_module(project, scope_tag(root,project), command.clone()))
        .map_err(str::to_owned)?;
    if value != command.receipt() { return Err(transport::NOT_LIVE.into()); }
    Ok(value)
}


pub(crate) fn request_material_editor(
    cap:Option<Capability>,root:&std::path::Path,project:&str,command:MaterialEditorCommand,
)->Result<Value,String>{
    if command.geometry.project_id!=project || !command.allowed(Some(&command.geometry)){
        return Err("Pass the exact live Geometry target and saved material operation.".into());
    }
    let result=cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap|cap.open_material_editor(project,scope_tag(root,project),command.clone()))
        .map_err(str::to_owned)?;
    if result!=command.receipt() {return Err(transport::NOT_LIVE.into());}
    Ok(result)
}
