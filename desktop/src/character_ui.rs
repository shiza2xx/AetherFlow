use crate::{
    LINE, MUTED, Page, PathAction, Studio, Tab, WHITE, ansi, button,
    characters::{self, Catalog, Character, Stage},
    glb, panel, raster, small, title,
    workspace::{Review, Slot},
};
use gpui::{
    Context, Div, MouseButton, ObjectFit, PathPromptOptions, SharedString, div, img, prelude::*,
    px, relative, rgb, rgba,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
pub(crate) struct CharacterArchive {
    showing: bool,
    preview: Option<crate::characters::lifecycle::Transition>,
    note: Option<String>,
}

#[derive(Default)]
pub(crate) struct FinalCopies {
    panel: Option<Result<Vec<crate::production::FinalDelivery>, String>>,
    pending: Option<FinalCopyTarget>,
    issue: Option<FinalIssue>,
    export_control: Option<ActiveExport>,
    note: Option<String>,
}

struct ActiveExport {
    owner:crate::ui_context_live::ExportCancelOwner,
    control:crate::production::blender_job_control::ExportControl,
    remote_offer:bool,
}

impl FinalCopies {
    pub(crate) fn remote_navigation_blocked(&self) -> bool {
        self.panel.is_some() || self.pending.is_some() || self.issue.is_some()
    }
}

struct FinalIssue {
    revision:u64,
    sha256:String,
    separate_format:Option<crate::ui_context_live::FinalSeparateFormat>,
}

struct FinalCopyTarget {
    intent: uuid::Uuid,
    root: PathBuf,
    project: String,
    card: String,
    generation: u64,
    id: String,
    issue: bool,
    separate_format:Option<crate::ui_context_live::FinalSeparateFormat>,
    route: crate::production::Route,
}

impl CharacterArchive {
    pub(crate) fn remote_navigation_blocked(&self) -> bool {
        self.showing
    }
}

impl Studio {
    pub fn open_characters(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Characters;
        if let Err(error) = self.reload_character_roster() {
            self.character_archive.note = Some(error);
            cx.notify();
            return;
        }
        if let Some(ch) = self.catalog.selected().cloned()
            && !self.in_character_scope()
        {
            self.activate_character(&ch.id, cx);
        }
        self.refresh_character_final();
        cx.notify();
    }

    pub fn in_character_scope(&self) -> bool {
        match (
            self.catalog_root.as_ref(),
            self.workspace.as_ref(),
            self.catalog.selected(),
        ) {
            (Some(root), Some(workspace), Some(ch)) => ch.path(root) == *workspace,
            _ => false,
        }
    }

    pub fn create_character(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.catalog_root.as_ref() else {
            self.status = Some("No writable character catalog was configured.".into());
            cx.notify();
            return;
        };
        match self.catalog.create(root, name) {
            Ok(next) => {
                self.catalog = next;
                if let Some(id) = self.catalog.active.clone() {
                    self.activate_character(&id, cx);
                }
            }
            Err(e) => {
                self.status = Some(e);
                cx.notify();
            }
        }
    }

    pub(crate) fn activate_character(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.catalog_root.clone() else {
            return;
        };
        let Some(card) = self.catalog.get(id) else {
            return;
        };
        let next_path = card.path(&root);
        if self.workspace.as_ref() == Some(&next_path) && self.catalog.active.as_deref() == Some(id)
        {
            self.page = Page::Characters;
            cx.notify();
            return;
        }
        let state = match Review::open(&next_path) {
            Ok(r) => r,
            Err(e) => {
                self.status = Some(e);
                cx.notify();
                return;
            }
        };
        let next = match self.catalog.select(&root, id) {
            Ok(c) => c,
            Err(e) => {
                self.status = Some(e);
                cx.notify();
                return;
            }
        };
        self.catalog = next;
        self.character_archive = Default::default();
        self.reset_card_review(next_path, state);
        self.sync_catalog_summaries();
        self.refresh_character_final();
        self.page = Page::Characters;
        cx.notify();
    }

    pub fn reset_card_review(&mut self, path: PathBuf, state: Review) {
        self.workspace = Some(path);
        self.review_state = state;
        self.archive_ui = Default::default();
        self.final_copies = Default::default();
        self.viewport_capture.retire();
        self.asset_comparison.clear();
        if let Some(surface) = self.surface.take() {
            self.retired = Some(surface);
        }
        self.glb = None;
        self.cache.clear();
        self.slot = None;
        self.is_demo = true;
        self.compare_frame = None;
        self.camera = crate::Camera::Front;
        self.pan = glam::Vec2::ZERO;
        self.zoom = 1.;
        self.drag = None;
        self.tab = Tab::Review;
        self.status = None;
        self.mcp_status = None;
        self.entry = None;
        self.ref_selected = 0;
        self.workflow_open = false;
        self.chat.clear_context();
        self.look = raster::Look::Material;
        self.wire = false;
    }

    pub fn sync_catalog_summaries(&mut self) {
        if self.in_character_scope()
            && let Some(id) = &self.catalog.active
        {
            self.catalog_reviews
                .insert(id.clone(), self.review_state.clone());
        }
        if self.in_asset_scope()
            && let Some(id) = &self.assets.active
        {
            self.asset_reviews
                .insert(id.clone(), self.review_state.clone());
        }
    }

    pub fn set_character_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        if let (Some(root), Some(id)) = (&self.catalog_root, &self.catalog.active) {
            match self.catalog.stage(root, id, stage) {
                Ok(c) => {
                    self.catalog = c;
                    self.status = None;
                }
                Err(e) => self.status = Some(e),
            }
        }
        cx.notify();
    }

    fn choose_reference(&mut self, cx: &mut Context<Self>) {
        if !self.in_character_scope() || self.import_busy || self.chat.busy() {
            return;
        }
        let id = self.catalog.active.clone();
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Add PNG, JPG or WebP reference".into()),
        });
        cx.spawn(async move |this, cx| {
            let res = reply.await;
            let _ = this.update(cx, |s, cx| {
                if s.catalog.active != id || !s.in_character_scope() {
                    return;
                }
                match res {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            s.import_character_reference(path, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => s.show_path(PathAction::Reference, cx),
                }
            });
        })
        .detach();
    }

    pub fn import_character_reference(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.in_character_scope() || self.import_busy || self.chat.busy() {
            return;
        }
        let (Some(root), Some(id)) = (self.catalog_root.clone(), self.catalog.active.clone())
        else {
            return;
        };
        let catalog = self.catalog.clone();
        self.entry = None;
        self.import_busy = true;
        self.status = Some("Copying the reference…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { catalog.import_reference(&root, &id, &path) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                match res {
                    Ok(c) => {
                        s.ref_selected = c
                            .selected()
                            .map_or(0, |x| x.references.len().saturating_sub(1));
                        let source_changed = s.catalog.selected() != c.selected();
                        s.catalog = c;
                        if source_changed {
                            s.character_plan_source_changed(cx);
                        }
                        s.refresh_character_final();
                        s.status = None;
                    }
                    Err(e) => s.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn can_export_current(&self) -> bool {
        if self.in_asset_scope() {
            self.assets
                .selected()
                .is_some_and(|a| a.export_ready(&self.review_state))
        } else {
            !self.in_character_scope()
                || self
                    .catalog
                    .selected()
                    .is_some_and(|c| c.export_ready(&self.review_state))
        }
    }

    pub fn needs_scope_approval(&self) -> bool {
        if self.in_asset_scope() {
            !self.can_export_current()
        } else {
            self.in_character_scope()
                && self
                    .catalog
                    .selected()
                    .is_some_and(|c| !c.is_approved(&self.review_state))
        }
    }

    pub fn approve_current_scope(&mut self, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.slot != Some(Slot::Current)
            || self.review_state.candidate.is_some()
            || self.glb.is_none()
        {
            return;
        }
        if self.in_asset_scope() {
            self.approve_current_asset(cx);
            return;
        }
        if !self.in_character_scope() {
            return;
        }
        let (Some(root), Some(id), Some(rev)) = (
            self.catalog_root.as_ref(),
            self.catalog.active.as_ref(),
            self.review_state.current.as_ref(),
        ) else {
            return;
        };
        match self.catalog.approve(root, id, rev.id()) {
            Ok(c) => {
                self.catalog = c;
                self.status = Some("Current revision approved.".into());
            }
            Err(e) => self.status = Some(e),
        }
        cx.notify();
    }

    fn continue_character(&mut self, cx: &mut Context<Self>) {
        use crate::production_ui::CardContinue;
        if !self.in_character_scope() || self.import_busy || self.chat.busy() || self.entry.is_some() {
            return;
        }
        if self.project.is_some() {
            let observed = self.read_selected_card_continue().map(|(path,choice,_)|(path,choice));
            if observed.is_none() || observed != self.production_ui.card_continue {
                self.refresh_character_final();
                self.status = Some("The saved Character route changed. Check the current step and try again.".into());
                cx.notify();
                return;
            }
            match observed.expect("verified saved scope").1 {
                CardContinue::Standalone => (),
                CardContinue::Unavailable => {
                    self.status = Some("The saved Production route could not be verified. Open Production route to inspect it; no import was started.".into());
                    cx.notify();
                    return;
                }
                CardContinue::Production { revision, .. } => {
                    let selected = self.catalog.active.clone().expect("verified selected Character");
                    if let Err(error)=self.mount_checked_character_route(&selected,revision,None,cx) {
                        self.refresh_character_final();
                        self.status=Some(error);
                        cx.notify();
                    }
                    return;
                }
            }
        }
        if self.review_state.current.is_some() {
            self.open_card_review(cx);
        } else if self
            .catalog
            .selected()
            .is_some_and(|c| c.stage == Stage::References && c.references.is_empty())
        {
            self.choose_reference(cx);
        } else {
            self.set_character_stage(Stage::Model, cx);
            self.pick(cx);
        }
    }

    pub fn open_card_review(&mut self, cx: &mut Context<Self>) {
        if !self.in_character_scope() || self.import_busy || self.chat.busy() {
            return;
        }
        if self.review_state.current.is_none() {
            self.status = Some("Import a GLB on the Model stage first.".into());
            cx.notify();
            return;
        }
        self.set_character_stage(Stage::Review, cx);
        self.page = Page::Review;
        self.tab = Tab::Review;
        self.select(
            if self.review_state.candidate.is_some() {
                Slot::Candidate
            } else {
                Slot::Current
            },
            cx,
        );
        cx.notify();
    }

    pub fn save_card_preview(&mut self, model: Arc<glb::Scene>, cx: &mut Context<Self>) {
        let (Some(root), Some(current)) = (
            self.catalog_root.as_ref(),
            self.review_state.current.as_ref(),
        ) else {
            return;
        };
        let target = if self.in_asset_scope() {
            self.assets
                .selected()
                .map(|a| a.preview_path(root, current.id()))
        } else if self.in_character_scope() {
            self.catalog
                .selected()
                .map(|c| c.preview_path(root, current.id()))
        } else {
            None
        };
        let Some(target) = target.filter(|p| !p.is_file()) else {
            return;
        };
        let scope = self.in_character_scope().then(|| self.review_state.clone());
        let task = cx.background_executor().spawn(async move {
            let _guard = match scope {
                Some(review) => Some(review.lock(target.parent().ok_or("Missing Character folder.")?)?),
                None => None,
            };
            save_model_snapshot(&model, &target)
        });
        cx.spawn(async move |this, cx| {
            if task.await.is_ok() {
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    pub fn photo(path: Option<PathBuf>, label: impl Into<SharedString>, cover: bool) -> Div {
        let d = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x191919));
        if let Some(path) = path.filter(|p| p.is_file()) {
            d.child(
                img(path)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .grayscale(cover)
                    .object_fit(if cover {
                        ObjectFit::Cover
                    } else {
                        ObjectFit::Contain
                    }),
            )
        } else {
            d.flex()
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .text_size(px(12.))
                .child(label.into())
        }
    }

    fn card_photo(&self, ch: &Character, root: &Path, state: &Review) -> Option<PathBuf> {
        let dir = ch.path(root);
        state
            .current
            .as_ref()
            .map(|r| ch.preview_path(root, r.id()))
            .filter(|p| p.is_file())
            .or_else(|| {
                ch.references
                    .first()
                    .map(|r| r.thumb(&dir))
                    .filter(|p| p.is_file())
            })
    }

    pub(crate) fn reload_character_roster(&mut self) -> Result<(), String> {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return Ok(()); };
        let latest = Catalog::open(&root)?;
        if let Some(old) = self.catalog.selected()
            && self.workspace.as_ref() == Some(&old.path(&root))
            && latest.get(&old.id) != Some(old)
        {
            let exists = latest.get(&old.id);
            if exists.is_none() || exists.map(Character::generation) != Some(old.generation()) {
                let review = Review::open(&root)?;
                self.reset_card_review(root.clone(), review);
                self.production_ui = Default::default();
            }
        }
        self.catalog_reviews = crate::characters::summaries(&latest, &root);
        self.catalog = latest;
        Ok(())
    }

    fn show_character_archive(&mut self, cx: &mut Context<Self>) {
        let note = self.reload_character_roster().err();
        self.character_archive = CharacterArchive {
            showing: !self.character_archive.showing,
            note,
            ..Default::default()
        };
        cx.notify();
    }

    fn preview_character_archive(&mut self, id: &str, restore: bool, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(project) = &self.project else { return; };
        let result = Catalog::lifecycle_preview(&project.root, &project.info.id, id, restore);
        match result {
            Ok(preview) => {
                self.character_archive.preview = Some(preview);
                self.character_archive.note = None;
            }
            Err(error) => {
                self.character_archive.preview = None;
                self.character_archive.note = Some(error);
            }
        }
        cx.notify();
    }

    fn apply_character_archive(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let (Some(project), Some(preview)) = (&self.project, self.character_archive.preview.take()) else {
            return;
        };
        let was_open = self.workspace.as_ref() == Some(&preview.card().path(&project.root));
        let root = project.root.clone();
        let fallback = if was_open {
            match Review::open(&root) {
                Ok(review) => Some(review),
                Err(error) => {
                    self.character_archive.note = Some(error);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        match Catalog::apply_lifecycle(&root, &project.info.id, &preview) {
            Ok(saved) => {
                if let Some(review) = fallback {
                    self.reset_card_review(root.clone(), review);
                    self.production_ui = Default::default();
                }
                self.catalog_reviews = crate::characters::summaries(&saved, &root);
                self.catalog = saved;
                self.refresh_character_final();
                self.character_archive.note = Some(if preview.restoring() {
                    "Character restored. Open its card when you're ready.".into()
                } else {
                    "Character archived. Files, stages and links were kept.".into()
                });
            }
            Err(error) => self.character_archive.note = Some(error),
        }
        cx.notify();
    }

    fn character_archive_panel(&self, cx: &mut Context<Self>) -> Div {
        let mut content = div().flex().flex_col().gap_2().min_h_0().flex_1();
        if let Some(preview) = &self.character_archive.preview {
            let restoring = preview.restoring();
            return content
                .child(title(if restoring { "Restore character?" } else { "Archive character?" }))
                .child(div().child(preview.card().name.clone()))
                .child(small(preview.card().id.clone()))
                .child(small(if restoring {
                    "Returns this card to Characters without opening it."
                } else {
                    "Hides this card from active work. Its files, stages, history and links stay in the project."
                }))
                .child(div().flex().flex_wrap().gap_2()
                    .child(button("character-archive-confirm", if restoring { "Restore" } else { "Archive character" }, false, cx, |s, cx| s.apply_character_archive(cx)))
                    .child(button("character-archive-cancel", "Cancel", false, cx, |s, cx| {
                        s.character_archive.preview = None;
                        cx.notify();
                    })));
        }
        if let Some(note) = &self.character_archive.note {
            content = content.child(small(note.clone()));
        }
        if !self.character_archive.showing {
            return if self.final_copies.panel.is_some() {
                content.child(self.saved_final_copies(cx))
            } else {
                content.child(self.character_details(cx))
            };
        }
        let mut archived = div().id("archived-character-roster").flex().flex_col().gap_2()
            .min_h_0().overflow_y_scroll();
        for card in self.catalog.archived_entries() {
            let id = card.id.clone();
            archived = archived.child(div().flex().flex_wrap().gap_2().items_center()
                .child(div().w_full().truncate().child(card.name.clone()))
                .child(small(id.clone()))
                .child(button(SharedString::from(format!("restore-character-{id}")), "Restore…", false, cx,
                    move |s, cx| s.preview_character_archive(&id, true, cx))));
        }
        if self.catalog.archived_entries().next().is_none() {
            archived = archived.child(small("No archived characters in this project."));
        }
        content.child(title("Archived characters")).child(archived)
    }

    pub(crate) fn remote_final_copy_owner(&self) -> Option<(String,String,u64)> {
        if self.page!=Page::Characters || self.import_busy || self.chat.busy()
            || self.entry.is_some() || self.drag.is_some() || !self.in_character_scope()
            || self.character_archive.showing || self.character_archive.preview.is_some()
            || self.final_copies.remote_navigation_blocked()
        {
            return None;
        }
        let project=self.project.as_ref()?;
        let card=self.catalog.selected()?;
        if self.catalog_root.as_ref()!=Some(&project.root) {return None;}
        Some((project.info.id.clone(), card.id.clone(), card.generation()))
    }

    /// Open one retained receipt for the user to review. The agent never
    /// chooses a folder, populates a file entry, or starts copying here.
    pub(crate) fn prepare_remote_final_copy(&mut self, delivery_id:&str,cx:&mut Context<Self>) -> Result<u64,String> {
        let (project,card,_)=self.remote_final_copy_owner().ok_or("Open the exact active Character first.")?;
        let root=self.project.as_ref().ok_or("Project is closed.")?.root.clone();
        let receipt=crate::production::final_deliveries(&root,&project,&card)?.into_iter()
            .find(|row|row.id==delivery_id).ok_or("That saved delivery does not belong to this character.")?;
        let revision=receipt.revision;
        self.final_copies=FinalCopies {
            panel:Some(Ok(vec![receipt])),
            note:Some("Exact saved delivery selected. Choose Save copy and an existing folder to verify and copy these files.".into()),
            ..Default::default()
        };
        cx.notify();
        Ok(revision)
    }

    pub(crate) fn prepare_remote_final_issue(&mut self, expected_revision:u64, sha256:&str,
        separate_format:Option<crate::ui_context_live::FinalSeparateFormat>,cx:&mut Context<Self>) -> Result<(),String> {
        let (_,card,_)=self.remote_final_copy_owner().ok_or("Open the exact active Character first.")?;
        let root=&self.project.as_ref().ok_or("Project is closed.")?.root;
        let character=self.catalog.get(&card).ok_or("Character is closed.")?;
        let route=crate::production::Route::open(&character.path(root))?;
        let source=character.references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
        if route.revision!=expected_revision || route.completed!=16 || route.check_source(&source).is_err()
            || !route.final_candidate().is_some_and(|c|c.glb.sha256==sha256)
        {
            return Err("The exact approved final export or its route changed.".into());
        }
        self.final_copies=FinalCopies {
            panel:Some(Ok(Vec::new())),
            issue:Some(FinalIssue {revision:expected_revision,sha256:sha256.into(),separate_format}),
            note:Some(match separate_format {
                Some(format)=>format!("Choose a folder to export the approved {} package. No export has started.",format.label()),
                None=>"Choose Save approved package and a folder to verify, register and copy this exact version.".into(),
            }),
            ..Default::default()
        };
        cx.notify();
        Ok(())
    }

    fn choose_final_issue_destination(&mut self,cx:&mut Context<Self>) {
        if self.import_busy || self.chat.busy() || !self.in_character_scope() || self.entry.is_some() {return;}
        let (Some(p),Some(card),Some(issue))=(&self.project,self.catalog.selected(),&self.final_copies.issue) else {return;};
        let Ok(route)=crate::production::Route::open(&card.path(&p.root)) else {return;};
        if route.revision!=issue.revision || route.completed!=16
            || !route.final_candidate().is_some_and(|c|c.glb.sha256==issue.sha256)
        {
            self.final_copies.note=Some("The approved final version changed. Close this view and request export again.".into());
            cx.notify();
            return;
        }
        self.final_copies.pending=Some(FinalCopyTarget {
            intent:uuid::Uuid::new_v4(),root:p.root.clone(),project:p.info.id.clone(),
            card:card.id.clone(),generation:card.generation(),id:issue.sha256.clone(),issue:true,separate_format:issue.separate_format,route,
        });
        self.show_path(PathAction::RecoverFinalBundle,cx);
    }

    pub(crate) fn live_export_cancel_owner(&self)->Option<crate::ui_context_live::ExportCancelOwner>{
        let active=self.final_copies.export_control.as_ref()?;
        (self.import_busy && self.page==Page::Characters && self.in_character_scope()
            && self.final_copies.panel.is_some() && self.entry.is_none() && !active.remote_offer
            && active.control.can_offer_live_cancel()
            && self.project.as_ref().is_some_and(|p|p.info.id==active.owner.project_id)
            && self.catalog.selected().is_some_and(|c|c.id==active.owner.character_id
                && c.generation()==active.owner.card_generation)
        ).then(||active.owner.clone())
    }

    pub(crate) fn show_remote_export_cancel(&mut self,owner:&crate::ui_context_live::ExportCancelOwner,cx:&mut Context<Self>)->bool{
        if self.live_export_cancel_owner().as_ref()!=Some(owner){return false;}
        let active=self.final_copies.export_control.as_mut().unwrap();
        active.remote_offer=true;
        self.final_copies.note=Some("An agent requested cancellation. Choose Cancel export to confirm. Blender has not been asked to stop.".into());
        cx.notify();
        true
    }

    fn browse_final_copies(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() { return; }
        let (Some(project), Some(card)) = (&self.project, self.catalog.selected()) else { return; };
        if !self.in_character_scope() { return; }
        self.final_copies = FinalCopies {
            panel: Some(crate::production::final_deliveries(&project.root, &project.info.id, &card.id)),
            ..Default::default()
        };
        cx.notify();
    }

    fn choose_saved_final_copy(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || !self.in_character_scope() { return; }
        let (Some(project), Some(card), Some(Ok(rows))) = (
            &self.project, self.catalog.selected(), &self.final_copies.panel
        ) else { return; };
        if !rows.iter().any(|r| r.id == id) { return; }
        let route = match crate::production::Route::open(&card.path(&project.root)) {
            Ok(route) => route,
            Err(error) => {
                self.final_copies.note = Some(error);
                cx.notify();
                return;
            }
        };
        self.final_copies.pending = Some(FinalCopyTarget {
            intent: uuid::Uuid::new_v4(),
            root: project.root.clone(), project: project.info.id.clone(), card: card.id.clone(),
            generation: card.generation(), id: id.into(), issue:false, separate_format:None, route,
        });
        self.show_path(PathAction::RecoverFinalBundle, cx);
    }

    pub(crate) fn browse_final_copy_destination(&mut self, cx: &mut Context<Self>) {
        let Some(pin) = &self.final_copies.pending else { return; };
        let exact = pin.intent;
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: false, directories: true, multiple: false,
            prompt: Some("Choose an existing folder for the saved delivery".into()),
        });
        cx.spawn(async move |entity, cx| {
            let reply = reply.await;
            let _ = entity.update(cx, |s, cx| {
                if s.final_copies.pending.as_ref().map(|p| p.intent) != Some(exact) { return; }
                let Some(entry) = s.entry.as_mut().filter(|e| e.action == PathAction::RecoverFinalBundle) else { return; };
                if let Ok(Ok(Some(paths))) = reply && let Some(path) = paths.first() {
                    entry.value = path.to_string_lossy().into_owned();
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(crate) fn clear_final_copy_intent(&mut self) {
        self.final_copies.pending = None;
    }

    pub(crate) fn save_final_bundle_copy(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || self.page != Page::Characters || !self.in_character_scope() {
            return;
        }
        let Some(pin) = self.final_copies.pending.take() else { return; };
        if !self.project.as_ref().is_some_and(|p| p.root == pin.root && p.info.id == pin.project)
            || !self.catalog.selected().is_some_and(|c| c.id == pin.card && c.generation() == pin.generation)
        {
            self.final_copies.note = Some("The character changed. Choose the saved delivery again.".into());
            cx.notify();
            return;
        }
        use crate::production::blender_job_control::{ExportControl,CANCEL_ERROR};
        let control=(pin.issue && pin.separate_format.is_some()).then(ExportControl::default);
        self.final_copies.export_control=control.clone().map(|control|ActiveExport{
            owner:crate::ui_context_live::ExportCancelOwner{project_id:pin.project.clone(),
                character_id:pin.card.clone(),card_generation:pin.generation,revision:pin.route.revision,job_id:pin.intent},
            control,remote_offer:false,
        });
        self.import_busy = true;
        self.final_copies.note = Some(if control.is_some(){
            "Preparing the approved Blender export…".into()
        }else{
            "Verifying and copying this exact delivery…".into()
        });
        cx.notify();
        let is_blender_export=control.is_some();
        let worker=move || {
            if let Some(control)=&control {control.start()?;}
            if pin.issue {
                let catalog=characters::Catalog::open(&pin.root)?;
                let current=catalog.get(&pin.card).filter(|card|card.generation()==pin.generation)
                    .ok_or("The approved character changed. Request export again.")?;
                let source=current.references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
                if pin.route.check_source(&source).is_err()
                    || !pin.route.final_candidate().is_some_and(|candidate|candidate.glb.sha256==pin.id) {
                    return Err("The pinned final GLB or its source changed. Request export again.".into());
                }
                if let Some(format)=pin.separate_format {
                    let (_,info)=crate::projects::inspect_project(&pin.root)?;
                    if info.id!=pin.project {return Err("The export project changed.".into());}
                    if !path.is_absolute() {return Err("Choose an absolute export folder outside the project or backup.".into());}
                    let destination=path.canonicalize().map_err(|e|e.to_string())?;
                    if destination.starts_with(&pin.root) || crate::projects::reserved_storage(&destination) {
                        return Err("Choose an existing export folder outside the project or backup.".into());
                    }
                    let dir=current.path(&pin.root);
                    use crate::{production::blender_jobs::{Journal,Format},
                        ui_context_live::FinalSeparateFormat as Requested};
                    let mut job=Journal::native(&pin.root,&pin.project)?
                        .plan_with_id(pin.intent,&pin.card,pin.generation,pin.route.revision,&pin.id,
                            match format {Requested::Fbx=>Format::Fbx,Requested::Obj=>Format::Obj})?;
                    let mut observe=||{
                        job.spawned()?;
                        if let Some(control)=&control{control.observed_real_child();}
                        Ok(())
                    };
                    let result=match format {
                        Requested::Fbx=>pin.route.export_final_fbx_controlled(&dir,&destination,Some(&mut observe),control.as_ref()),
                        Requested::Obj=>pin.route.export_final_obj_controlled(&dir,&destination,Some(&mut observe),control.as_ref()),
                    };
                    let cancelled=control.as_ref().is_some_and(ExportControl::finish)
                        && result.as_ref().err().is_some_and(|error|error==CANCEL_ERROR);
                    let history_incomplete=job.finalize_reaped(&result,cancelled).is_err();
                    result.map(|saved|(saved,history_incomplete))
                } else {
                    pin.route.issue_final_delivery(&pin.root,&pin.project,&pin.card,&path)
                        .map(|saved|(saved,false))
                }
            } else {
                pin.route.recover_final_delivery(&pin.root, &pin.project, &pin.card, &pin.id, &path)
                    .map(|saved|(saved,false))
            }
        };
        // Blender is a blocking child process. Leave the app executor free
        // to process the user's click while this one owned job waits on it.
        let task=if is_blender_export{
            let (sender,receiver)=async_channel::bounded(1);
            let launch=std::thread::Builder::new().name("aetherflow-character-export".into())
                .spawn(move||{let _=sender.send_blocking(worker());});
            cx.background_executor().spawn(async move{
                if launch.is_err(){return Err("The local Blender export worker could not be started.".into());}
                receiver.recv().await.unwrap_or_else(|_|Err("The local Blender export worker closed without a result.".into()))
            })
        }else{
            cx.background_executor().spawn(async move{worker()})
        };
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if let Some(active)=s.final_copies.export_control.take(){active.control.finish();}
                s.final_copies.note = Some(match result {
                    Ok((path,true)) => format!("Saved the exact delivery: {}. The local Blender job history could not record the outcome.", path.display()),
                    Ok((path,false)) => format!("Saved the exact delivery: {}", path.display()),
                    Err(error) => error,
                });
                cx.notify();
            });
        }).detach();
    }

    fn saved_final_copies(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = div().flex().flex_col().gap_2().min_h_0().flex_1()
            .child(title(if self.final_copies.issue.is_some() {"Approved delivery"} else {"Saved deliveries"}))
            .child(small(match self.final_copies.issue.as_ref().and_then(|i|i.separate_format) {
                Some(crate::ui_context_live::FinalSeparateFormat::Fbx)=>"Export the approved version as FBX using local Blender after you choose a folder.",
                Some(crate::ui_context_live::FinalSeparateFormat::Obj)=>"Export the approved model as an OBJ package after you choose a folder.",
                None=>"Copy the same GLB, editable BLEND and validation report. No model is rebuilt.",
            }))
            .child(button("close-saved-final-deliveries","Back to character",false,cx,|s,cx| {
                if !s.import_busy {
                    s.final_copies = Default::default();
                    s.live_ui_context.retire_delivery();
                    s.entry = None;
                    cx.notify();
                }
            }));
        if let Some(note) = &self.final_copies.note { panel = panel.child(small(note.clone())); }
        if let Some(issue)=&self.final_copies.issue {
            return panel.child(div().relative().flex().flex_col().gap_2()
                .child(small(format!("Approved revision {} · GLB {}",issue.revision,&issue.sha256[..10])))
                .children(self.catalog.selected().and_then(|card|
                    self.live_ui_context.final_issue_paint(issue.revision,&issue.sha256,&card.id,card.generation(),issue.separate_format)))
                .children(self.final_copies.export_control.as_ref().filter(|active|active.remote_offer && active.control.can_request())
                    .and_then(|active|self.live_ui_context.export_cancel_paint(&active.owner,active.control.clone())))
                .children(self.final_copies.export_control.as_ref().map(|active|active.control.clone()).filter(|control|control.can_request()).map(|control|
                    button("cancel-current-native-blender-export","Cancel export",false,cx,move|s,cx|{
                        use crate::production::blender_job_control::CancelRequest;
                        if s.import_busy && s.final_copies.export_control.as_ref().is_some_and(|active|active.control.same(&control))
                            && control.request_cancel()==CancelRequest::Requested
                        {
                            s.final_copies.note=Some("Cancellation requested. Waiting for Blender to stop…".into());
                            cx.notify();
                        }
                    })
                ))
                .children((!self.import_busy).then(||button("save-current-final-package",match issue.separate_format {
                    Some(crate::ui_context_live::FinalSeparateFormat::Fbx)=>"Export FBX package…",
                    Some(crate::ui_context_live::FinalSeparateFormat::Obj)=>"Export OBJ package…",
                    None=>"Save approved package…",
                },true,cx,
                    |s,cx|s.choose_final_issue_destination(cx)))));
        }
        let mut rows = div().id("recorded-final-delivery-list").flex().flex_col().gap_2().min_h_0().overflow_y_scroll();
        match self.final_copies.panel.as_ref() {
            Some(Ok(deliveries)) if deliveries.is_empty() => {
                rows = rows.child(small("No registered final deliveries for this character."));
            }
            Some(Ok(deliveries)) => {
                for row in deliveries {
                    let id = row.id.clone();
                    rows = rows.child(div().relative().flex().flex_wrap().gap_2().items_center()
                        .child(small(format!("Revision {} · GLB {}", row.revision, &row.glb().sha256[..10])))
                        .children(self.catalog.selected().and_then(|card| self.live_ui_context.final_delivery_paint(row,&card.id,card.generation())))
                        .child(button(SharedString::from(format!("save-final-copy-{id}")), "Save copy…", false, cx,
                            move |s,cx| s.choose_saved_final_copy(&id,cx))));
                }
            }
            Some(Err(error)) => rows = rows.child(small(error.clone())),
            None => (),
        }
        panel.child(rows)
    }

    pub fn characters_page(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let header = panel()
            .relative()
            .h(px(155.))
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .child(ansi::cathedral())
            .child(div().text_size(px(32.)).child(t("Characters", "Персонажи")))
            .child(small(t("CHARACTER WORKSPACE", "РАБОТА НАД ПЕРСОНАЖАМИ")))
            .child(div().flex().gap_2().mt_2().child(button(
                "new-character",
                t("[+] New character", "[+] Новый персонаж"),
                false,
                cx,
                |s, cx| s.show_path(PathAction::NewCharacter, cx),
            )).children(self.project.as_ref().map(|_| button(
                "archived-characters",
                if self.character_archive.showing { t("Back to active", "К активным") } else { t("Archived characters", "Архив персонажей") },
                false,
                cx,
                |s, cx| s.show_character_archive(cx),
            ))));
        let search = self.char_search.clone();
        let needle = search.to_lowercase();
        let shown: Vec<_> = self
            .catalog
            .active_entries()
            .filter(|c| c.name.to_lowercase().contains(&needle))
            .collect();
        let count = if search.is_empty() {
            if self.language == crate::locale::Language::Ru {
                format!("Персонажей: {}", shown.len())
            } else if shown.len() == 1 {
                "1 character".to_owned()
            } else {
                format!("{} characters", shown.len())
            }
        } else {
            format!("{} / {}", shown.len(), self.catalog.active_entries().count())
        };
        let finder = div()
            .flex()
            .items_center()
            .gap_2()
            .justify_between()
            .child(
                div()
                    .id("character-search")
                    .track_focus(&self.char_search_focus)
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(0x111111))
                    .py_1()
                    .px_2()
                    .w(relative(0.65))
                    .text_size(px(12.))
                    .text_color(rgb(if search.is_empty() { MUTED } else { WHITE }))
                    .overflow_hidden()
                    .child(if search.is_empty() {
                        t("[?] Search characters", "[?] Поиск персонажей").into()
                    } else {
                        search
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, _| w.focus(&s.char_search_focus)),
                    )
                    .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, _, cx| {
                        let k = &e.keystroke;
                        if matches!(k.key.as_str(), "escape" | "delete") {
                            s.char_search.clear();
                        } else if k.key == "backspace" {
                            s.char_search.pop();
                        } else if (k.modifiers.control || k.modifiers.platform) && k.key == "v" {
                            if let Some(v) = cx.read_from_clipboard().and_then(|i| i.text()) {
                                s.char_search =
                                    v.chars().filter(|c| !c.is_control()).take(64).collect();
                            }
                        } else if !k.modifiers.control
                            && !k.modifiers.platform
                            && !k.modifiers.alt
                            && s.char_search.chars().count() < 64
                        {
                            if let Some(t) = &k.key_char {
                                s.char_search.push_str(t);
                            } else if k.key == "space" {
                                s.char_search.push(' ');
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(small(count));
        let mut rows = div()
            .id("character-roster")
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .overflow_y_scroll();
        if let Some(root) = &self.catalog_root {
            for pair in shown.chunks(2) {
                let mut row = div().flex().gap_2().flex_shrink_0();
                for ch in pair {
                    let empty = Review::default();
                    let state = self.catalog_reviews.get(&ch.id).unwrap_or(&empty);
                    let selected = self.catalog.active.as_deref() == Some(&ch.id);
                    let id = ch.id.clone();
                    let label =
                        if state.candidate.is_some() {
                            t("IN REVIEW", "НА ПРОВЕРКЕ").to_owned()
                        } else if state.current.as_ref().is_some_and(|r| {
                            ch.exported.as_ref().is_some_and(|e| e.revision == r.id())
                        }) {
                            t("EXPORTED", "ЭКСПОРТИРОВАН").into()
                        } else if state.current.is_some() {
                            t("MODEL READY", "МОДЕЛЬ ГОТОВА").into()
                        } else if ch.references.is_empty() {
                            t("NO REFERENCES", "НЕТ РЕФЕРЕНСОВ").into()
                        } else {
                            t("REFERENCES READY", "РЕФЕРЕНСЫ ГОТОВЫ").into()
                        };
                    let photo = self.card_photo(ch, root, state);
                    row = row.child(
                        div()
                            .id(SharedString::from(ch.id.clone()))
                            .flex()
                            .items_center()
                            .gap_3()
                            .flex_1()
                            .min_w_0()
                            .h(px(112.))
                            .border_1()
                            .border_color(rgb(if selected { 0xdfdfdf } else { LINE }))
                            .bg(rgba(if selected { 0x1d1d1de3 } else { 0x111111b9 }))
                            .overflow_hidden()
                            .hover(|s| s.border_color(rgb(0xa3a3a3)))
                            .child(
                                div()
                                    .w(px(100.))
                                    .h_full()
                                    .flex_shrink_0()
                                    .child(Self::photo(photo, t("[ MODEL ]", "[ МОДЕЛЬ ]"), true)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .min_w_0()
                                    .pr_2()
                                    .child(
                                        div().text_size(px(16.)).truncate().child(ch.name.clone()),
                                    )
                                    .child(small(label)),
                            )
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.activate_character(&id, cx)),
                            ),
                    );
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1().min_w_0());
                }
                rows = rows.child(row);
            }
        }
        if shown.is_empty() {
            rows = rows.child(div().p_4().child(small(if self.catalog.active_entries().next().is_none() {
                t("Create a character to add references and a model.", "Создай персонажа, чтобы добавить референсы и модель.")
            } else {
                t("No characters match this search.", "По этому запросу ничего не найдено.")
            })));
        }
        let roster = panel()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgba(0x11111194))
            .p_2()
            .gap_2()
            .child(finder)
            .child(rows);
        let detail = panel()
            .w(relative(0.36))
            .min_w(px(280.))
            .max_w(px(460.))
            .flex_shrink_0()
            .min_h_0()
            .bg(rgba(0x111111e6))
            .p_2()
            .gap_2()
            .child(self.character_archive_panel(cx));
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .child(header)
            .child(
                div()
                    .flex()
                    .gap_3()
                    .flex_1()
                    .min_h_0()
                    .child(roster)
                    .child(detail),
            )
    }

    fn character_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = |en, ru| self.language.text(en, ru);
        let outer = div().flex().flex_col().flex_1().min_h_0().gap_2();
        let (Some(ch), Some(root)) = (self.catalog.selected(), self.catalog_root.as_ref()) else {
            return outer.child(title(t("No character selected", "Персонаж не выбран"))).child(small(
                t("Open a card to view its references, stages and versions.", "Открой карточку, чтобы увидеть референсы, этапы и версии."),
            ));
        };
        let empty = Review::default();
        let state = self.catalog_reviews.get(&ch.id).unwrap_or(&empty);
        let stage = if ch.stage == Stage::Export {
            Stage::Review
        } else {
            ch.stage
        };
        let dir = ch.path(root);
        let final_ready = self.production_ui.card_final.as_ref() == Some(&dir);
        let reference = ch
            .references
            .get(self.ref_selected)
            .or_else(|| ch.references.first());
        let approved = state
            .current
            .as_ref()
            .map(|r| ch.preview_path(root, r.id()))
            .filter(|p| p.is_file());
        let photo = if stage == Stage::References && self.workflow_open {
            reference.map(|r| r.thumb(&dir))
        } else {
            approved.or_else(|| reference.map(|r| r.thumb(&dir)))
        };
        let completed = [
            !ch.references.is_empty(),
            state.current.is_some(),
            ch.is_approved(state),
        ];
        let count = completed.into_iter().filter(|done| *done).count();
        let exported = state
            .current
            .as_ref()
            .is_some_and(|r| ch.exported.as_ref().is_some_and(|e| e.revision == r.id()));
        let mut detail = div()
            .id(SharedString::from(format!("character-detail-{}", ch.id)))
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(22.))
                            .child(ch.name.clone()),
                    )
                    .child(small(if final_ready {
                        t("FINAL APPROVED", "ФИНАЛ ОДОБРЕН")
                    } else if state.candidate.is_some() {
                        t("IN REVIEW", "НА ПРОВЕРКЕ")
                    } else if exported {
                        t("EXPORTED", "ЭКСПОРТИРОВАН")
                    } else if ch.export_ready(state) {
                        t("APPROVED", "ОДОБРЕНО")
                    } else if state.current.is_some() {
                        t("LOCAL MODEL", "ЛОКАЛЬНАЯ МОДЕЛЬ")
                    } else {
                        t("DRAFT", "ЧЕРНОВИК")
                    })),
            )
            .children(ch.description.as_ref().filter(|x| !x.trim().is_empty()).map(|description| {
                div()
                    .id("character-description")
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(description.clone())
            }))
            .children(self.project.as_ref().map(|_| {
                let id = ch.id.clone();
                button("archive-character", t("Archive…", "В архив…"), false, cx, move |s, cx| {
                    s.preview_character_archive(&id, false, cx)
                })
            }))
            .child(
                div()
                    .h(relative(0.47))
                    .min_h(px(138.))
                    .max_h(px(315.))
                    .flex_shrink_0()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(Self::photo(photo, t("No preview available", "Нет предпросмотра"), false)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "open-production-route",
                        t("Production route  →", "Этапы работы  →"),
                        false,
                        cx,
                        |s, cx| s.open_production(cx),
                    ))
                    .children(self.project.as_ref().map(|_| button(
                        "saved-final-deliveries", t("Saved deliveries…", "Сохранённые экспортные пакеты…"), false, cx,
                        |s,cx| s.browse_final_copies(cx),
                    )))
                    .children(
                        (self.production_ui.card_final.as_ref() == Some(&dir)).then(|| {
                            button(
                                "export-approved-finals-from-card",
                                t("Export final package", "Экспортировать финальный пакет"),
                                false,
                                cx,
                                |s, cx| s.show_path(PathAction::ProductionFinalExport, cx),
                            )
                        }),
                    ),
            )
            .child(
                div()
                    .id("toggle-workflow")
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .h(px(30.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x202020)))
                    .child(div().text_size(px(12.)).child(if self.workflow_open {
                        "⌄  Workflow"
                    } else {
                        "›  Workflow"
                    }))
                    .child(small(format!("{count} completed")))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.workflow_open = !s.workflow_open;
                        cx.notify();
                    })),
            );
        if self.workflow_open {
            let mut workflow = div().flex().flex_col().gap_1().flex_shrink_0();
            for (st, done) in Stage::WORKFLOW.into_iter().zip(completed) {
                let label = format!(
                    "{} {} {}",
                    if stage == st { "›" } else { " " },
                    if done { "[✓]" } else { "[ ]" },
                    st.label()
                );
                workflow = workflow.child(button(st.label(), label, false, cx, move |s, cx| {
                    s.set_character_stage(st, cx)
                }));
            }
            match stage {
                Stage::References => {
                    workflow = workflow.child(
                        div()
                            .flex()
                            .gap_1()
                            .child(button(
                                "add-reference",
                                t("[+] Add reference", "[+] Добавить референс"),
                                false,
                                cx,
                                |s, cx| s.choose_reference(cx),
                            ))
                            .child(button(
                                "reference-path",
                                t("Add via path", "Добавить по пути"),
                                false,
                                cx,
                                |s, cx| s.show_path(PathAction::Reference, cx),
                            )),
                    );
                    for (n, item) in ch.references.iter().enumerate() {
                        workflow = workflow.child(button(
                            ("read-reference", n),
                            item.name.clone(),
                            false,
                            cx,
                            move |s, cx| {
                                s.ref_selected = n;
                                cx.notify();
                            },
                        ));
                    }
                }
                Stage::Model => {
                    if state.candidate.is_none() {
                        workflow = workflow.child(
                            div()
                                .flex()
                                .gap_1()
                                .child(button(
                                    "import-model-card",
                                    if state.current.is_some() {
                                        t("[+] Open candidate", "[+] Открыть версию на проверку")
                                    } else {
                                        t("[+] Import GLB", "[+] Импортировать GLB")
                                    },
                                    false,
                                    cx,
                                    |s, cx| s.pick(cx),
                                ))
                                .child(button(
                                    "model-path-card",
                                    t("Open path", "Открыть по пути"),
                                    false,
                                    cx,
                                    |s, cx| s.show_path(PathAction::Open, cx),
                                )),
                        );
                    } else {
                        workflow = workflow.child(small(
                            t("Review the pending candidate before importing another.", "Перед новым импортом проверь текущую предложенную версию."),
                        ));
                    }
                }
                Stage::Review | Stage::Export => {}
            }
            detail = detail.child(workflow);
        }
        let mut models = div().flex().flex_col().gap_1().flex_shrink_0().pt_1();
        if let Some(current) = &state.current {
            models = models.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(MUTED))
                            .text_size(px(11.))
                            .child(format!("{}    {}", t("Current", "Текущая"), current.name)),
                    )
                    .children(ch.export_ready(state).then(|| {
                        div()
                            .id("export-character-link")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.text_color(rgb(WHITE)))
                            .child(t("Export current GLB ↗", "Экспорт текущего GLB ↗"))
                            .on_click(cx.listener(|s, _, _, cx| s.export_current(cx)))
                    })),
            );
        }
        if let Some(candidate) = &state.candidate {
            models = models.child(small(format!("{}  {}", t("Candidate", "На проверке"), candidate.name)));
        }
        detail = detail.child(models);
        let resume = self.production_ui.card_continue.as_ref()
            .filter(|(path,_)|path==&dir).map(|(_,choice)|choice);
        let guided = resume.is_some_and(|choice|choice.uses_production());
        let caption = resume.and_then(|choice|choice.action_detail()).unwrap_or_else(|| {
            if state.candidate.is_some() { t("Reviews pending candidate", "Откроет версию на проверку") }
            else if state.current.is_some() { t("Opens Model Review", "Откроет просмотр модели") }
            else if stage==Stage::References && ch.references.is_empty() { t("Add references", "Добавить референсы") }
            else { t("Import a model", "Импортировать модель") }.into()
        });
        let footer = div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .pt_2()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(small(caption))
            .child(div().flex().flex_wrap().gap_2()
                .child(button(
                    "continue-character",
                    if guided || state.current.is_some() {t("Continue work  →", "Продолжить работу  →")} else {t("Continue setup  →", "Продолжить подготовку  →")},
                    true, cx, |s,cx|s.continue_character(cx),
                ))
                .children((guided && state.current.is_some()).then(||button(
                    "standalone-character-review",t("Model Review", "Просмотр модели"),false,cx,|s,cx|s.open_card_review(cx),
                ))));
        outer.child(detail).child(footer)
    }
}

pub fn save_model_snapshot(model: &glb::Scene, path: &Path) -> Result<(), String> {
    let view = raster::View {
        yaw: 0.20,
        pitch: 0.03,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    };
    let mut img = raster::render(model, view, 600, 440);
    for px in img.pixels_mut() {
        let v = ((u16::from(px.0[2]) * 54 + u16::from(px.0[1]) * 183 + u16::from(px.0[0]) * 19)
            >> 8) as u8;
        px.0 = [v, v, v, 255];
    }
    characters::save_preview(path, &img)
}
