//! Native Stage 14 only: save an editable packet, explicitly open it, then
//! independently audit and human-review the exact returned correction.
use super::*;
use crate::production::{CharacterCorrectionReview, CharacterWorkingCopy, EditorOpen};
use gpui::EntityId;

const STAGE: usize = 13;
const CHANGED: &str =
    "The selected character or Workbench revision changed. Reopen Texture repair.";

#[derive(Default)]
pub(super) struct State {
    copy: Option<CharacterWorkingCopy>,
    opening: Option<Arc<()>>,
    managed_offer: Option<(crate::ui_context_live::EditorOpenCommand,std::time::Instant)>,
    shown: Option<Shown>,
    #[cfg(test)]
    capture: Option<Arc<std::sync::Mutex<Vec<production::TestEditorRequest>>>>,
}

struct Shown {
    key: CharacterCorrectionReview,
    entity: EntityId,
    _observe: Subscription,
}

#[derive(Clone, Eq, PartialEq)]
struct Scope {
    project: PathBuf,
    project_id: String,
    card: String,
    owner_folder: PathBuf,
    references: Vec<String>,
    revision: u64,
}

enum Work {
    Save(PathBuf),
    PrepareInspection(String),
    Submit(PathBuf),
    Preview(CharacterCorrectionReview),
    Decide(CharacterCorrectionReview, bool),
}

enum Done {
    Saved(CharacterWorkingCopy),
    Inspection(Route, String),
    Preview(CharacterCorrectionReview, Box<glb::Scene>),
    Route(Route, &'static str),
}

impl ProductionUi {
    pub(crate) fn cancel_character_editor_open(&mut self) {
        self.character_workbench.opening = None;
        self.character_workbench.managed_offer=None;
    }

    pub(crate) fn clear_character_workbench(&mut self) {
        self.character_workbench.copy = None;
        self.character_workbench.opening = None;
        self.character_workbench.managed_offer=None;
        self.character_workbench.shown = None;
    }
}

impl Studio {
    pub(crate) fn live_managed_editor_owner(&self)->Option<crate::ui_context_live::EditorOpenOwner>{
        if self.import_busy || self.chat.busy() || self.entry.is_some()
            || self.production_ui.character_workbench.opening.is_some()
            || self.production_ui.route.pending_character_correction().is_some(){
            return None;
        }
        let scope=self.character_workbench_scope()?;
        let card=self.catalog.selected()?;
        Some(crate::ui_context_live::EditorOpenOwner{project_id:scope.project_id,character_id:scope.card,
            card_generation:card.generation(),revision:scope.revision,
            source_sha256:self.production_ui.route.character_workbench_source_id()?.into()})
    }

    pub(crate) fn show_remote_managed_editor(&mut self,owner:&crate::ui_context_live::EditorOpenOwner,
        cmd:&crate::ui_context_live::EditorOpenCommand,cx:&mut Context<Self>)->bool{
        if self.live_managed_editor_owner().as_ref()!=Some(owner) {return false;}
        if cmd.inspect_only && self.fresh_character_copy().is_some() {return false;}
        let slot=&mut self.production_ui.character_workbench.managed_offer;
        let now=std::time::Instant::now();
        if slot.as_ref().is_some_and(|(_,until)|now<*until){return false;}
        *slot=Some((cmd.clone(),now+std::time::Duration::from_secs(45)));
        cx.notify();
        true
    }

    fn confirm_managed_editor(&mut self,cx:&mut Context<Self>){
        let Some((cmd,until))=self.production_ui.character_workbench.managed_offer.take() else{return;};
        let owner=self.live_managed_editor_owner();
        if std::time::Instant::now()>=until || !self.live_ui_context.editor_open_enabled()
            || owner.as_ref().is_none_or(|o|!cmd.editor_open_target.matches_owner(o)){
            self.production_ui.note=Some("The managed editor request expired or the selected model changed.".into());
            cx.notify();
            return;
        }
        let Some(scope)=self.character_workbench_scope() else{return;};
        if cmd.inspect_only {
            self.open_pinned_character_inspection(cmd.operation_id,cx);
            return;
        }
        let root=scope.project.clone();
        let key=cmd.key();
        let hash=cmd.working_sha256;
        let ticket=Arc::new(());
        self.production_ui.character_workbench.opening=Some(ticket.clone());
        self.production_ui.note=Some("Checking the managed copy and Blender 5.3…".into());
        cx.notify();
        let task=cx.background_executor().spawn(async move{production::ManagedEditor::check(&root,&key,&hash)});
        cx.spawn(async move|entity,cx|{
            let result=task.await;
            let _=entity.update(cx,|s,cx|{
                if !s.production_ui.character_workbench.opening.as_ref().is_some_and(|t|Arc::ptr_eq(t,&ticket)){return;}
                s.production_ui.character_workbench.opening=None;
                if std::time::Instant::now()<until && s.live_ui_context.editor_open_enabled()
                    && s.live_managed_editor_owner()==owner && s.character_workbench_scope().as_ref()==Some(&scope) {
                    let opened=result.and_then(|checked|{
                        #[cfg(test)]
                        if let Some(capture)=&s.production_ui.character_workbench.capture {
                            capture.lock().map_err(|_|"Cannot capture the checked editor request.")?.push(checked.test_handoff()?);
                            return Ok(EditorOpen::Started);
                        }
                        checked.launch()
                    });
                    s.production_ui.note=Some(match opened{
                        Ok(EditorOpen::Started)=>"Blender started for the confirmed managed working.blend.".into(),
                        Ok(EditorOpen::AlreadyRunning)=>"Blender is already running for this managed working copy.".into(),
                        Err(why)=>why,
                    });
                }else{s.production_ui.note=Some("The managed editor request expired or the selected model changed.".into());}
                cx.notify();
            });
        }).detach();
    }

    fn character_workbench_scope(&self) -> Option<Scope> {
        let ui = &self.production_ui;
        if self.page != Page::Production || ui.chosen != STAGE || ui.route.completed != STAGE {
            return None;
        }
        let project = self.project.as_ref()?;
        let card = self.catalog.selected()?;
        let (owner_folder, _, references) = self.production_scope()?;
        if ui.root.as_ref() != Some(&owner_folder) {
            return None;
        }
        Some(Scope {
            project: project.root.clone(),
            project_id: project.info.id.clone(),
            card: card.id.clone(),
            owner_folder,
            references,
            revision: ui.route.revision,
        })
    }

    fn fresh_character_copy(&self) -> Option<&CharacterWorkingCopy> {
        let current = self.character_workbench_scope()?;
        self.production_ui
            .character_workbench
            .copy
            .as_ref()
            .filter(|c| {
                c.current_for(
                    &current.project,
                    &current.project_id,
                    &current.card,
                    current.revision,
                ) && self
                    .production_ui
                    .route
                    .pending_character_correction()
                    .is_none()
            })
    }

    fn shown_correction(&self) -> Option<(&Shown, &Entity<ModelSurface>)> {
        let _ = self.character_workbench_scope()?;
        let ui = &self.production_ui;
        let shown = ui.character_workbench.shown.as_ref()?;
        let surface = ui.preview.as_ref()?;
        if shown.entity == surface.entity_id()
            && ui.route.character_correction_review().as_ref() == Some(&shown.key)
        {
            return Some((shown, surface));
        }
        None
    }

    pub(super) fn showing_character_correction(&self) -> bool {
        self.shown_correction().is_some()
    }

    pub(super) fn close_character_correction_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.production_ui.character_workbench.shown.take() {
            if self
                .production_ui
                .preview
                .as_ref()
                .is_some_and(|s| s.entity_id() == old.entity)
            {
                self.retired = self.production_ui.preview.take();
            }
            cx.notify();
        }
    }

    fn workbench_folder_entry(&mut self, submit: bool, cx: &mut Context<Self>) {
        if self.character_workbench_scope().is_none()
            || self.import_busy
            || self.chat.busy()
            || self
                .production_ui
                .route
                .pending_character_correction()
                .is_some()
        {
            return;
        }
        let selected = submit
            .then(|| self.fresh_character_copy())
            .flatten()
            .and_then(|copy| copy.directory.to_str().map(str::to_owned));
        let action = if submit {
            PathAction::CharacterWorkbenchSubmit
        } else {
            PathAction::CharacterWorkbenchCopy
        };
        self.show_path(action, cx);
        if let (Some(path), Some(entry)) = (selected, self.entry.as_mut()) {
            entry.value = path;
        }
    }

    pub(crate) fn character_correction_folder(
        &mut self,
        submit: bool,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.character_workbench_job(
            if submit {
                Work::Submit(path)
            } else {
                Work::Save(path)
            },
            cx,
        );
    }

    fn character_workbench_job(&mut self, work: Work, cx: &mut Context<Self>) {
        let Some(scope) = self.character_workbench_scope() else {
            return;
        };
        if self.import_busy || self.chat.busy() || self.entry.is_some() {
            return;
        }
        let route = self.production_ui.route.clone();
        match &work {
            Work::Save(_) | Work::Submit(_) | Work::PrepareInspection(_) if route.pending_character_correction().is_some() => {
                return;
            }
            Work::PrepareInspection(artifact)
                if route.character_workbench_source_id() != Some(artifact.as_str())
                    || self.fresh_character_copy().is_some() => return,
            Work::Preview(key) | Work::Decide(key, _)
                if route.character_correction_review().as_ref() != Some(key) =>
            {
                return;
            }
            Work::Decide(key, true)
                if !self.shown_correction().is_some_and(|(shown, surface)| {
                    &shown.key == key && surface.read(cx).review_frame_ready()
                }) =>
            {
                return;
            }
            _ => (),
        }
        self.production_ui.cancel_character_editor_open();
        self.close_character_correction_preview(cx);
        self.import_busy = true;
        self.status = Some(
            match &work {
                Work::Save(_) => "Saving a verified editable Workbench copy…",
                Work::PrepareInspection(_) => "Checking the exact model and Color references…",
                Work::Submit(_) => "Auditing the saved Workbench edit with Blender…",
                Work::Preview(_) => "Loading this exact Workbench correction…",
                Work::Decide(_, _) => "Checking this exact Workbench decision…",
            }
            .into(),
        );
        self.production_ui.note = None;
        cx.notify();
        let target = scope.clone();
        let task = cx.background_executor().spawn(async move {
            route.check_source(&target.references)?;
            let dir = &target.owner_folder;
            Ok::<_, String>(match work {
                Work::Save(destination) => Done::Saved(route.prepare_character_correction(dir, &destination)?),
                Work::PrepareInspection(artifact) => {
                    let (next, file) = production::save_character_inspection_request(
                        &target.project, &target.project_id, &target.card, target.revision, &artifact,
                    )?;
                    Done::Inspection(next, file)
                }
                Work::Submit(folder) => Done::Route(
                    route.submit_character_correction(dir, &folder)?,
                    "Workbench edit audited. Preview and review the correction separately.",
                ),
                Work::Preview(key) => {
                    let scene = route.preview_character_correction(dir, &key)?;
                    Done::Preview(key, Box::new(scene))
                }
                Work::Decide(key, accept) => Done::Route(
                    route.decide_character_correction(dir, &key, accept)?,
                    if accept {
                        "Workbench correction accepted. Texture repair still needs its own audit and approval."
                    } else {
                        "Correction returned for changes. The previous model and earlier decisions were kept."
                    },
                ),
            })
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.character_workbench_scope().as_ref() == Some(&scope) {
                    match result {
                        Ok(Done::Inspection(next, file)) => {
                            s.production_ui.route = next;
                            s.production_ui.note = Some(format!(
                                "Inspection request saved in the project: {file}. Nothing sent."
                            ));
                        }
                        Ok(Done::Saved(copy)) => {
                            s.production_ui.note = Some(format!(
                                "Editable working.blend saved in {}. Open it in Blender, save your edit, then submit the same folder.",
                                copy.directory.display()
                            ));
                            s.production_ui.character_workbench.copy = Some(copy);
                        }
                        Ok(Done::Preview(key, scene)) if s.production_ui.route.character_correction_review().as_ref() == Some(&key) => {
                            if let Some(surface) = s.production_ui.preview.take() {
                                s.retired = Some(surface);
                            }
                            let scene = Arc::from(scene);
                            // guide_view only renders Material in this review.
                            let surface = cx.new(|_| ModelSurface::new_review(scene, guide_view(0.)));
                            let id = surface.entity_id();
                            let observed = key.clone();
                            let mut reported = false;
                            let subscription = cx.observe(&surface, move |s, surface, cx| {
                                if !reported && s.shown_correction().is_some_and(|(shown, live)| {
                                    shown.key == observed && live.entity_id() == surface.entity_id()
                                }) && surface.read(cx).review_frame_ready() {
                                    reported = true;
                                    cx.notify();
                                }
                            });
                            s.production_ui.preview = Some(surface);
                            s.production_ui.texture_view = None;
                            s.production_ui.character_workbench.shown = Some(Shown {
                                key, entity: id, _observe: subscription,
                            });
                        }
                        Ok(Done::Preview(..)) => s.production_ui.note = Some(CHANGED.into()),
                        Ok(Done::Route(next, note)) => {
                            s.production_ui.clear_character_workbench();
                            s.production_ui.route = next;
                            if let Some(surface) = s.production_ui.preview.take() {
                                s.retired = Some(surface);
                            }
                            s.production_ui.texture_view = None;
                            s.production_ui.note = Some(note.into());
                        }
                        Err(why) => s.production_ui.note = Some(why),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn open_character_editor(&mut self, cx: &mut Context<Self>) {
        let (Some(scope), Some(copy)) = (
            self.character_workbench_scope(),
            self.fresh_character_copy().cloned(),
        ) else {
            return;
        };
        if self.import_busy
            || self.chat.busy()
            || self.entry.is_some()
            || self.production_ui.character_workbench.opening.is_some()
        {
            return;
        }
        let ticket = Arc::new(());
        self.production_ui.character_workbench.opening = Some(ticket.clone());
        self.production_ui.note = None;
        cx.notify();
        let current_folder = copy.directory.clone();
        let route = self.production_ui.route.clone();
        let task = cx
            .background_executor()
            .spawn(async move { copy.check_editor(&route) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.production_ui.character_workbench.opening.as_ref().is_some_and(|active| Arc::ptr_eq(active, &ticket)) {
                    return;
                }
                s.production_ui.character_workbench.opening = None;
                if !s.import_busy && !s.chat.busy() && s.entry.is_none()
                    && s.character_workbench_scope().as_ref() == Some(&scope)
                    && s.fresh_character_copy().is_some_and(|copy| copy.directory == current_folder)
                {
                    let opened = result.and_then(|checked| {
                        #[cfg(test)]
                        if let Some(capture) = &s.production_ui.character_workbench.capture {
                            capture.lock().map_err(|_| "Cannot capture the checked editor request.")?.push(checked.test_handoff()?);
                            return Ok(EditorOpen::Started);
                        }
                        checked.launch()
                    });
                    s.production_ui.note = Some(match opened {
                        Ok(EditorOpen::Started) => "Blender started for working.blend. Save your edit, then submit this folder.".into(),
                        Ok(EditorOpen::AlreadyRunning) => "Blender is already running for this Workbench copy.".into(),
                        Err(why) => why,
                    });
                }
                cx.notify();
            });
        }).detach();
    }

    fn open_pinned_character_inspection(&mut self, artifact: String, cx: &mut Context<Self>) {
        let Some(scope) = self.character_workbench_scope() else { return; };
        if self.import_busy || self.chat.busy() || self.entry.is_some()
            || self.fresh_character_copy().is_some()
            || self.production_ui.route.pending_character_correction().is_some()
            || self.production_ui.route.character_workbench_source_id() != Some(artifact.as_str())
        {
            return;
        }
        self.import_busy = true;
        self.status = Some("Inspecting the exact Character BLEND with local Blender…".into());
        self.production_ui.note = None;
        cx.notify();
        let target = scope.clone();
        let expected = artifact.clone();
        let task = cx.background_executor().spawn(async move {
            production::inspect_character_workbench(
                &target.project, &target.project_id, &target.card, target.revision, &expected,
            )
        });
        cx.spawn(async move |entity,cx| {
            let result = task.await;
            let _ = entity.update(cx, |s,cx| {
                s.import_busy = false;
                s.status = None;
                if s.character_workbench_scope().as_ref() == Some(&scope)
                    && s.production_ui.route.character_workbench_source_id() == Some(artifact.as_str())
                {
                    match result {
                        Ok(opened) => {
                            let label = s.catalog.selected().map(|c|c.name.clone()).unwrap_or_else(||"Character".into());
                            s.show_character_workbench_inspection(opened,crate::workbench_ui::CharacterMapOrigin {
                                root:scope.project, project:scope.project_id, card:scope.card,
                                revision:scope.revision, artifact,
                            },label,cx);
                        }
                        Err(why) => s.production_ui.note = Some(why),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn character_workbench_controls(&self, cx: &mut Context<Self>) -> Div {
        let mut actions = div().flex().flex_wrap().gap_2();
        let mut hint = None;
        let ui = &self.production_ui;
        if !self.import_busy && !self.chat.busy() && self.entry.is_none() {
            if let Some(key) = ui.route.character_correction_review() {
                let shown = self.shown_correction();
                let ready = shown.is_some_and(|(_, surface)| surface.read(cx).review_frame_ready());
                let peek = key.clone();
                actions = actions.child(button(
                    "preview-wb-textures",
                    "Preview correction",
                    shown.is_some(),
                    cx,
                    move |s, cx| s.character_workbench_job(Work::Preview(peek.clone()), cx),
                ));
                if let Some((preview, _)) = shown {
                    let entity = preview.entity;
                    actions = actions.child(button(
                        "close-wb-textures-preview",
                        "Close preview",
                        false,
                        cx,
                        move |s, cx| {
                            if s.shown_correction()
                                .is_some_and(|(active, _)| active.entity == entity)
                            {
                                s.close_character_correction_preview(cx);
                            }
                        },
                    ));
                    if ready {
                        let keep = key.clone();
                        actions = actions.child(button(
                            "accept-wb-textures",
                            "Accept Workbench correction",
                            true,
                            cx,
                            move |s, cx| {
                                if s.shown_correction()
                                    .is_some_and(|(active, _)| active.entity == entity)
                                {
                                    s.character_workbench_job(Work::Decide(keep.clone(), true), cx)
                                }
                            },
                        ));
                    } else {
                        hint = Some(
                            "Bring the model into view in Material before accepting this correction.",
                        );
                    }
                } else {
                    hint = Some("Preview the audited correction before accepting it.");
                }
                actions = actions.child(button(
                    "reject-wb-textures",
                    "Return correction for changes",
                    false,
                    cx,
                    move |s, cx| s.character_workbench_job(Work::Decide(key.clone(), false), cx),
                ));
            } else {
                actions = actions
                    .child(button(
                        "copy-wb-textures",
                        "Save Workbench copy",
                        false,
                        cx,
                        |s, cx| s.workbench_folder_entry(false, cx),
                    ))
                    .child(button(
                        "submit-wb-textures",
                        "Submit edited copy",
                        false,
                        cx,
                        |s, cx| s.workbench_folder_entry(true, cx),
                    ));
                if self.fresh_character_copy().is_none() {
                    if let Some(artifact) = ui.route.character_workbench_source_id() {
                        let artifact = artifact.to_owned();
                        let inspection = artifact.clone();
                        actions = actions.child(button(
                            "open-wb-character-inspection",
                            "Inspect model and maps",
                            false,
                            cx,
                            move |s,cx| s.open_pinned_character_inspection(inspection.clone(),cx),
                        ));
                        actions = actions.child(button(
                            "prepare-wb-inspection",
                            "Save inspection request",
                            false,
                            cx,
                            move |s, cx| s.character_workbench_job(
                                Work::PrepareInspection(artifact.clone()), cx
                            ),
                        ));
                    }
                }
                if self.fresh_character_copy().is_some() {
                    if ui.character_workbench.opening.is_some() {
                        hint = Some("Checking the saved copy and Blender 5.3…");
                    } else {
                        actions = actions.child(button(
                            "open-wb-textures-in-blender",
                            "Open working copy in Blender",
                            true,
                            cx,
                            |s, cx| s.open_character_editor(cx),
                        ));
                    }
                }
            }
        }
        panel()
            .p_2()
            .flex_col()
            .gap_2()
            .child(small(
                "Character Workbench · packed Base Color and Normal maps",
            ))
            .children(ui.character_workbench.managed_offer.as_ref().filter(|(cmd,until)|
                std::time::Instant::now()<*until && self.live_ui_context.editor_open_enabled()
                    && self.live_managed_editor_owner().as_ref().is_some_and(|o|cmd.editor_open_target.matches_owner(o))
            ).map(|(cmd,_)|panel().p_2().gap_2()
                .child(small(if cmd.inspect_only {
                    format!("Open exact Character in read-only Workbench · SHA-256 {}",&cmd.operation_id[..12])
                } else {
                    format!("Open verified working.blend · operation {} · SHA-256 {}",
                        &cmd.operation_id[..12],&cmd.working_sha256[..12])
                }))
                .child(div().flex().flex_wrap().gap_2()
                    .child(button("confirm-managed-editor",if cmd.inspect_only {"Confirm inspection"} else {"Open managed copy in Blender"},!cmd.inspect_only,cx,|s,cx|s.confirm_managed_editor(cx)))
                    .child(button("decline-managed-editor","Decline",false,cx,|s,cx|{
                        s.production_ui.character_workbench.managed_offer=None;cx.notify();
                    })))
                .children(self.live_ui_context.editor_open_paint(cmd))))
            .child(actions)
            .children(hint.map(small))
    }

    #[cfg(test)]
    pub(crate) fn capture_character_editor_requests(
        &mut self,
    ) -> Arc<std::sync::Mutex<Vec<production::TestEditorRequest>>> {
        let capture = Arc::new(std::sync::Mutex::new(Vec::new()));
        self.production_ui.character_workbench.capture = Some(capture.clone());
        capture
    }
}
