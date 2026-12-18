//! Existing Production header control, not a Review chat or model editor.
use super::*;
use crate::{
    codex_bridge::production_metadata::{Adapter, Idle},
    production::{production_session::{DraftKey, FirstSend, Intent, Owner, Saved, Store}},
};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct State {
    owner: Option<Owner>,
    saved: bool,
    first_pending: bool,
    hold_first_draft: bool,
    available: bool,
    label: Option<String>,
    detail: Option<String>,
    job: Option<Job>,
    note_checked: bool,
    note_draft: Option<Entity<Editor>>,
    note_reply: Option<String>,
    saved_plans: Vec<DraftKey>,
}

#[derive(Clone,Copy,PartialEq,Eq)]
enum NoteKind { Plain, Source, DraftPlan, Color(Slot), Depth(Slot), Texture(Slot) }

struct Job(Arc<AtomicBool>);

impl Drop for Job {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Studio {
    #[cfg(test)]
    pub(crate) fn use_production_session_fixture(
        &mut self,
        executable: PathBuf,
        app_data: PathBuf,
    ) {
        self.production_session_fixture =
            Some((Store::fixture(app_data), Adapter::fixture(executable)));
    }

    fn session_options(&self) -> (Option<Store>, Option<Adapter>) {
        #[cfg(test)]
        if let Some((store, adapter)) = &self.production_session_fixture {
            return (Some(store.clone()), Some(adapter.clone()));
        }
        (Store::native(), self.chat.production_metadata_adapter())
    }

    fn session_owner(&self) -> Option<Owner> {
        let project = self.project.as_ref()?;
        let card = self.catalog.selected()?;
        let route = &self.production_ui.route;
        if self.page != Page::Production
            || self.production_ui.root.as_ref() != Some(&card.path(&project.root))
        {
            return None;
        }
        Some(Owner {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: card.id.clone(),
            revision: route.revision,
            sources: card
                .references
                .iter()
                .map(|r| r.digest().to_owned())
                .collect(),
        })
    }

    pub(super) fn refresh_session_header(&mut self) {
        let Some(owner) = self.session_owner() else {
            return;
        };
        let (store, adapter) = self.session_options();
        let checked = store
            .as_ref()
            .ok_or("No private AetherFlow data location is configured.".to_owned())
            .and_then(|store| store.saved(&owner));
        let mut state = State {
            owner: Some(owner),
            ..Default::default()
        };
        match checked {
            Ok(status) => {
                state.first_pending = matches!(status, Saved::FirstSendPending);
                state.saved = matches!(status, Saved::Present);
                state.available = adapter.as_ref().is_some_and(Adapter::supported_platform);
                state.label = Some(
                    if state.saved {
                        "Saved · not checked"
                    } else if state.first_pending {
                        "First send · binding not verified"
                    } else {
                        "No saved session"
                    }
                    .into(),
                );
                if !state.available {
                    state.detail = Some("Production session access is not verified for this Codex profile. You can still use manual prompts.".into());
                }
            }
            Err(error) => {
                state.label = Some("Cannot reopen".into());
                state.detail = Some(error);
            }
        }
        self.production_ui.session_header = state;
    }

    fn check_production_session(&mut self, intent: Intent, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(owner) = self.session_owner() else {
            return;
        };
        let (Some(store), Some(adapter)) = self.session_options() else {
            return;
        };
        let state = &mut self.production_ui.session_header;
        if state.owner.as_ref() != Some(&owner)
            || !state.available
            || state.job.is_some()
            || state.first_pending || state.saved != (intent == Intent::Check)
        {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let work = cancel.clone();
        state.job = Some(Job(cancel.clone()));
        state.note_checked=false;
        state.label = Some("Checking exact session…".into());
        state.detail = None;
        cx.notify();
        let expected = owner.clone();
        let task = cx
            .background_executor()
            .spawn(async move { store.verify(&expected, &adapter, intent, &work) });
        cx.spawn(async move |entity, cx| {
            let checked = task.await;
            let _ = entity.update(cx, |s, cx| {
                let current =
                    s.session_owner().as_ref() == Some(&owner) && !s.import_busy && !s.chat.busy();
                let state = &mut s.production_ui.session_header;
                if !state
                    .job
                    .as_ref()
                    .is_some_and(|job| Arc::ptr_eq(&cancel, &job.0))
                {
                    return;
                }
                if !current || cancel.load(Ordering::Acquire) {
                    *state = State::default();
                    cx.notify();
                    return;
                }
                let result = checked.and_then(|checked| checked.dispatch());
                state.job = None;
                match result {
                    Ok(idle) => {
                        state.saved = true;
                        state.note_checked=true;
                        state.label = Some(
                            match idle {
                                Idle::Verified => "Verified idle",
                                Idle::Unconfirmed => "Identity verified · idle unconfirmed",
                            }
                            .into(),
                        );
                        state.detail = Some("Metadata only. No message sent.".into());
                    }
                    Err(error) => {
                        state.label = Some(if intent==Intent::Start {"Session not started"} else {"Cannot reopen"}.into());
                        state.detail = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_production_note(&mut self,cx:&mut Context<Self>) {
        let Some(owner)=self.session_owner() else{return};
        let state=&mut self.production_ui.session_header;
        if self.import_busy || self.chat.busy() || state.owner.as_ref()!=Some(&owner)
            || !(state.note_checked || Self::can_compose_first(state))
            || state.job.is_some() || state.note_draft.is_some() {
            return;
        }
        state.note_draft=Some(cx.new(|cx|Editor::plain_field(String::new(),8192,false,cx)));
        state.note_reply=None;
        cx.notify();
    }

    fn can_compose_first(state: &State) -> bool {
        state.available && !state.saved && !state.first_pending
    }

    fn send_first_production_note(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() { return; }
        let Some(owner) = self.session_owner() else { return; };
        let (Some(store), Some(adapter)) = self.session_options() else { return; };
        let state = &mut self.production_ui.session_header;
        if state.owner.as_ref() != Some(&owner) || !Self::can_compose_first(state)
            || state.job.is_some() { return; }
        let Some(editor) = state.note_draft.as_ref() else { return; };
        let editor = editor.read(cx);
        if editor.is_composing() || editor.text.trim().is_empty() { return; }
        let text = editor.text.to_string();
        let sent_text = text.clone();
        let live = Arc::new(AtomicBool::new(false));
        let worker = live.clone();
        let expected = owner.clone();
        state.job = Some(Job(live.clone()));
        state.label = Some("Starting and sending first note…".into());
        state.detail = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = store.send_first_note(&expected, &adapter, &text, &worker);
            let observed = store.saved(&expected);
            (result, observed)
        });
        cx.spawn(async move |entity, cx| {
            let (result, observed) = task.await;
            let _ = entity.update(cx, |s, cx| {
                let current = s.session_owner().as_ref() == Some(&owner);
                let state = &mut s.production_ui.session_header;
                if !current || !state.job.as_ref().is_some_and(|job| Arc::ptr_eq(&job.0, &live)) {
                    return;
                }
                state.job = None;
                state.saved = matches!(observed, Ok(Saved::Present));
                state.first_pending = !state.saved && !matches!(observed, Ok(Saved::Missing));
                state.hold_first_draft = state.first_pending;
                match result {
                    Ok(FirstSend::Bound(reply)) if state.saved => {
                        state.note_reply = Some(reply.reply);
                        if state.note_draft.as_ref().is_some_and(|draft| draft.read(cx).text.as_ref() == sent_text.as_str()) {
                            state.note_draft = None;
                        }
                        state.note_checked = true;
                        state.label = Some("Saved · ready for another message".into());
                        state.detail = Some("First reply received and exact session verified.".into());
                    }
                    Ok(FirstSend::Bound(reply)) | Ok(FirstSend::Unlinked(Some(reply))) => {
                        state.note_reply = Some(reply.reply);
                        state.note_checked = false;
                        state.first_pending = true;
                        state.hold_first_draft = true;
                        state.label = Some("Reply received · binding not verified".into());
                        state.detail = Some("Draft kept. Verify the exact session without resending.".into());
                    }
                    Ok(FirstSend::Unlinked(None)) => {
                        state.note_checked = false;
                        state.first_pending = true;
                        state.hold_first_draft = true;
                        state.label = Some("Delivery not confirmed".into());
                        state.detail = Some("Draft kept. There will be no automatic resend.".into());
                    }
                    Err(error) => {
                        state.note_checked = false;
                        state.label = Some(if state.first_pending {"First send · binding not verified"} else {"Not sent"}.into());
                        state.detail = Some(error);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn recover_first_production_note(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() { return; }
        let Some(owner) = self.session_owner() else { return; };
        let (Some(store), Some(adapter)) = self.session_options() else { return; };
        let state = &mut self.production_ui.session_header;
        if state.owner.as_ref() != Some(&owner) || !state.available || state.saved
            || !state.first_pending || state.job.is_some() { return; }
        let live = Arc::new(AtomicBool::new(false));
        let worker = live.clone();
        let expected = owner.clone();
        state.job = Some(Job(live.clone()));
        state.label = Some("Checking first-send session…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            store.recover_first_note(&expected, &adapter, &worker)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                let current = s.session_owner().as_ref() == Some(&owner);
                let state = &mut s.production_ui.session_header;
                if !current || !state.job.as_ref().is_some_and(|job| Arc::ptr_eq(&job.0, &live)) {
                    return;
                }
                state.job = None;
                // Keep the draft and do not turn it into a sendable retry.
                // Reopen or separately check the saved session to write a new note.
                state.note_checked = false;
                match result {
                    Ok(_) => {
                        state.first_pending = false;
                        state.saved = true;
                        state.label = Some("Exact session recovered".into());
                        state.detail = Some("No message was resent. Recovery does not confirm delivery of the earlier note.".into());
                    }
                    Err(error) => {
                        state.label = Some("First send · binding not verified".into());
                        state.detail = Some(error);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn send_production_note(&mut self,kind:NoteKind,cx:&mut Context<Self>) {
        let Some(owner)=self.session_owner() else{return};
        let ui=&self.production_ui;
        let texture_group = match kind {
            NoteKind::Texture(slot) => self.texture_codex_scope(slot).and_then(|scope| scope.texture_group),
            _ => None,
        };
        let allowed=match kind {
            NoteKind::Plain=>true,
            NoteKind::Source|NoteKind::DraftPlan=>ui.chosen==0 && ui.route.completed==0,
            NoteKind::Color(slot)=>ui.chosen==1 && ui.route.completed==1
                && matches!(slot,Slot::View(..,false)) && ui.route.get(slot).is_none()
                && ui.view_prompt_draft.is_none() && ui.color_correction.is_none(),
            NoteKind::Depth(slot)=>self.depth_codex_available(slot),
            NoteKind::Texture(_)=>texture_group.is_some(),
        };
        if !allowed || self.import_busy || self.chat.busy() {return;}
        let plan_scope=if kind==NoteKind::DraftPlan {
            if !self.production_ui.route.character_plan_enabled() {return;}
            let Some(scope)=self.character_plan_scope() else{return};
            Some(scope)
        } else {None};
        let (Some(store),Some(adapter))=self.session_options() else{return};
        let offline=adapter.is_fixture();
        let state=&mut self.production_ui.session_header;
        if state.owner.as_ref()!=Some(&owner) || !state.note_checked || state.hold_first_draft || state.job.is_some() {
            return;
        }
        let text=if matches!(kind,NoteKind::DraftPlan|NoteKind::Color(_)|NoteKind::Depth(_)|NoteKind::Texture(_)) {
            if state.note_draft.is_some() {return;}
            String::new()
        } else {
            let Some(editor)=state.note_draft.as_ref() else{return};
            let editor=editor.read(cx);
            if editor.is_composing() || editor.text.trim().is_empty() {return;}
            editor.text.to_string()
        };
        let live=Arc::new(AtomicBool::new(false));
        let worker=live.clone();
        state.job=Some(Job(live.clone()));
        state.note_checked=false;
        state.label=Some("Resuming exact session…".into());
        state.detail=Some(if offline {"Sending one note to the offline fixture…"} else {"Opening only the saved Codex conversation…"}.into());
        cx.notify();
        let expected=owner.clone();
        let task=cx.background_executor().spawn(async move{
            let mut attempted=false;
            store.verify(&expected,&adapter,Intent::Check,&worker)
                .map_err(|e|(false,e))
                .and_then(|checked|{
                    let mark=||attempted=true;
                    let result=match kind {
                        NoteKind::Source => checked.send_source_note(&text,&worker,mark)
                            .map(|r|(r.text,Some(r.acknowledged),r.reference_plan)),
                        NoteKind::DraftPlan => checked.draft_reference_plan(&worker,mark)
                            .map(|r|(r.text,Some(r.acknowledged),r.reference_plan)),
                        NoteKind::Color(slot) => checked.suggest_color_prompt(slot,&worker,mark).map(|text|(text,None,None)),
                        NoteKind::Depth(slot) => checked.suggest_depth_prompt(slot,&worker,mark).map(|text|(text,None,None)),
                        NoteKind::Texture(slot) => checked.suggest_texture_prompt(slot,texture_group.as_deref().expect("checked texture group"),&worker,mark)
                            .map(|text|(text,None,None)),
                        NoteKind::Plain => checked.send_note(&text,&worker,mark).map(|text|(text,None,None)),
                    };
                    result.map_err(|e|(attempted,e))
                })
        });
        cx.spawn(async move |entity,cx|{
            let outcome=task.await;
            let _=entity.update(cx,|s,cx|{
                let matches=s.session_owner().as_ref()==Some(&owner);
                let current_plan=s.character_plan_scope();
                let state=&mut s.production_ui.session_header;
                if !matches || !state.job.as_ref().is_some_and(|q|Arc::ptr_eq(&q.0,&live)) {
                    return;
                }
                state.job=None;
                state.label=Some("Saved · check again".into());
                match outcome {
                    Ok((reply,Some(false),_))=>{
                        state.note_reply=Some(reply);
                        state.detail=Some("Reply received, but Source context was not acknowledged. Draft kept.".into());
                    }
                    Ok((reply,ack,returned))=>{
                        state.note_checked=true;
                        state.label=Some("Saved · ready for another message".into());
                        state.note_reply=Some(reply);
                        state.note_draft=None;
                        state.detail=Some(match returned {
                            Some(Ok(plan)) if plan_scope.is_some() && current_plan==plan_scope => {
                                if !state.saved_plans.contains(&plan) {state.saved_plans.push(plan);}
                                state.note_reply=None;
                                "Draft retained for review. No plan version or stage changed.".into()
                            }
                            Some(Ok(_)) => "The active Source editor changed. No draft was opened.".into(),
                            Some(Err(error)) => format!("Codex returned an invalid reference plan. Nothing was saved. {error}"),
                            None if ack==Some(true) => "Source context acknowledged for this request. No stage changed.".into(),
                            None if matches!(kind,NoteKind::Color(_)|NoteKind::Depth(_)|NoteKind::Texture(_)) => {
                                let (NoteKind::Color(slot)|NoteKind::Depth(slot)|NoteKind::Texture(slot))=kind else{unreachable!()};
                                format!("Codex suggestion for {}. No prompt or image was saved.",slot.key())
                            }
                            None if offline => "Offline reply received. No asset or route changed.".into(),
                            None => "Codex replied in the saved conversation.".into(),
                        });
                    }
                    Err((false,error))=>{
                        state.detail=Some(format!("Not sent. {error}"));
                    }
                    Err((true,_))=>{
                        state.detail=Some("Delivery not confirmed. Draft kept; check the session before an explicit retry.".into());
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn color_codex_button(&self,slot:Slot,cx:&mut Context<Self>)->Option<impl IntoElement>{
        let ui=&self.production_ui;
        let state=&ui.session_header;
        (ui.chosen==1 && ui.route.completed==1 && matches!(slot,Slot::View(..,false))
            && ui.route.get(slot).is_none() && ui.view_prompt_draft.is_none()
            && ui.color_correction.is_none() && state.job.is_none() && state.note_checked
            && state.note_draft.is_none() && state.owner.as_ref()==self.session_owner().as_ref())
            .then(||button(SharedString::from(format!("guided-codex-color-{}",slot.key())),
            "Ask Codex for prompt",false,cx,move|s,cx|s.send_production_note(NoteKind::Color(slot),cx)))
    }

    fn depth_codex_available(&self, slot: Slot) -> bool {
        let ui = &self.production_ui;
        self.active_view_prompt_scope().is_some() && ui.chosen==1 && ui.route.completed==1
            && ui.route.get(slot).is_none() && ui.view_prompt_draft.is_none()
            && ui.color_correction.is_none()
            && production::has_depth_prompt_parent(&ui.route,slot)
    }

    pub(super) fn depth_codex_button(&self, slot: Slot, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let state = &self.production_ui.session_header;
        (self.depth_codex_available(slot) && state.job.is_none() && state.note_checked
            && state.note_draft.is_none() && state.owner.as_ref()==self.session_owner().as_ref())
            .then(||button(SharedString::from(format!("guided-codex-depth-{}",slot.key())),
            "Ask Codex for prompt",false,cx,move|s,cx|s.send_production_note(NoteKind::Depth(slot),cx)))
    }

    fn texture_codex_scope(&self, slot: Slot) -> Option<ViewPromptScope> {
        let Slot::Texture(index, production::Face::Front | production::Face::Back) = slot else {
            return None;
        };
        let ui = &self.production_ui;
        if ui.chosen!=8 || ui.route.completed!=8 || ui.route.get(slot).is_some()
            || ui.view_prompt_draft.is_some() || ui.color_correction.is_some() {
            return None;
        }
        let scope = self.active_view_prompt_scope()?;
        let group = ui.route.group_run()?.groups.get(index as usize)?;
        (scope.texture_group.as_deref()==Some(group.id.as_str())).then_some(scope)
    }

    pub(super) fn texture_codex_button(&self, slot: Slot, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let scope = self.texture_codex_scope(slot)?;
        let state = &self.production_ui.session_header;
        (state.job.is_none() && state.note_checked && state.note_draft.is_none()
            && state.owner.as_ref()==self.session_owner().as_ref())
            .then(|| button(SharedString::from(format!("guided-codex-texture-{}",slot.key())),
            "Ask Codex for prompt",false,cx,move|s,cx|{
                if s.texture_codex_scope(slot).as_ref()==Some(&scope) {
                    s.send_production_note(NoteKind::Texture(slot),cx);
                }
            }))
    }

    fn production_note_controls(&self,cx:&mut Context<Self>)->Option<Div> {
        let (_,adapter)=self.session_options();
        let offline=adapter?.is_fixture();
        let state=&self.production_ui.session_header;
        let mut row=div();
        if let Some(reply)=&state.note_reply {
            row=row.child(small(reply.clone()).id("guided-fixture-note-reply"));
        }
        if let Some(draft)=&state.note_draft {
            let focus=draft.read(cx).focus.clone();
            let draft_ready=state.job.is_none() && !draft.read(cx).is_composing()
                && !draft.read(cx).text.trim().is_empty();
            let can_send=state.note_checked && !state.hold_first_draft && draft_ready;
            let can_send_first=Self::can_compose_first(state) && draft_ready;
            row=row.child(div().id("guided-fixture-note-input").w_full().h(px(34.))
                .overflow_hidden().border_1().border_color(rgb(LINE))
                .on_mouse_down(gpui::MouseButton::Left,move |_,w,_|w.focus(&focus))
                .child(draft.clone()))
                .children((state.hold_first_draft && state.saved && state.job.is_none()).then(||button(
                    "guided-first-note-clear","Discard retained draft",false,cx,
                    |s,cx|{
                        let state=&mut s.production_ui.session_header;
                        if state.hold_first_draft && state.saved && state.job.is_none() {
                            state.hold_first_draft=false;
                            state.note_draft=None;
                            cx.notify();
                        }
                    })))
                .children(can_send_first.then(||button("guided-first-note-send","Send first note",true,cx,
                    |s,cx|s.send_first_production_note(cx))))
                .children(can_send.then(||button("guided-fixture-note-send",if offline {"Send test note"} else {"Send to saved Codex chat"},true,cx,
                    |s,cx|s.send_production_note(NoteKind::Plain,cx))))
                .children((can_send && self.production_ui.chosen==0 && self.production_ui.route.completed==0)
                    .then(||button("guided-production-note-with-source","Send with Source context",false,cx,
                        |s,cx|s.send_production_note(NoteKind::Source,cx))));
        } else if Self::can_compose_first(state) && state.job.is_none() {
            row=row.child(button("guided-first-note-open","Write first note",false,cx,
                |s,cx|s.open_production_note(cx)));
        } else if state.note_checked && state.job.is_none() {
            row=row.child(button("guided-fixture-note-open",if offline {"Write test note"} else {"Continue saved Codex chat"},false,cx,
                |s,cx|s.open_production_note(cx)));
        }
        if state.note_draft.is_none() && state.job.is_none() && state.note_checked
            && self.production_ui.chosen==0 && self.production_ui.route.completed==0
            && self.production_ui.route.character_plan_enabled()
            && self.catalog.selected().is_some_and(|c|!c.references.is_empty())
        {
            row=row.child(button("guided-production-draft-reference-plan","Draft reference plan with Codex",false,cx,
                |s,cx|s.send_production_note(NoteKind::DraftPlan,cx)));
        }
        Some(row)
    }

    fn find_saved_source_plans(&mut self,cx:&mut Context<Self>) {
        if self.import_busy || self.chat.busy() || !self.can_review_source_plans(){return;}
        let (Some(owner),Some(scope))=(self.session_owner(),self.character_plan_scope()) else{return;};
        let (Some(store),_)=self.session_options() else{return;};
        let state=&mut self.production_ui.session_header;
        if state.owner.as_ref()!=Some(&owner) || state.job.is_some(){return;}
        let cancel=Arc::new(AtomicBool::new(false));
        state.job=Some(Job(cancel.clone()));
        let target=owner.clone();
        let task=cx.background_executor().spawn(async move{store.list_source_drafts(&target)});
        cx.notify();
        cx.spawn(async move|entity,cx|{
            let outcome=task.await;
            let _=entity.update(cx,|s,cx|{
                let live=s.session_owner().as_ref()==Some(&owner)
                    && s.character_plan_scope().as_ref()==Some(&scope);
                let state=&mut s.production_ui.session_header;
                if !state.job.as_ref().is_some_and(|job|Arc::ptr_eq(&job.0,&cancel)){return;}
                state.job=None;
                if !live {state.saved_plans.clear();cx.notify();return;}
                match outcome {
                    Ok(keys)=>{
                        state.saved_plans=keys;
                        state.detail=Some(if state.saved_plans.is_empty()
                            {"No saved Codex draft matches this version of Source."}
                            else {"Select one saved Codex draft to open for review. No message sent."}.into());
                    }
                    Err(error)=>{state.saved_plans.clear();state.detail=Some(error);}
                }
                cx.notify();
            });
        }).detach();
    }

    fn can_review_source_plans(&self)->bool {
        self.production_ui.chosen==0 && self.production_ui.route.completed==0
            && self.production_ui.route.character_plan_enabled()
    }

    fn review_saved_source_plan(&mut self,key:DraftKey,cx:&mut Context<Self>) {
        if !self.can_review_source_plans()
            || !self.production_ui.session_header.saved_plans.contains(&key) {return;}
        let (Some(owner),(Some(store),_))=(self.session_owner(),self.session_options()) else{return;};
        self.character_plan_job(super::character_reference_plan::Job::Returned(store,owner,key),cx);
    }

    fn saved_source_plan_controls(&self,cx:&mut Context<Self>)->Option<Div> {
        let state=&self.production_ui.session_header;
        if !self.can_review_source_plans() || !state.saved || state.job.is_some(){return None;}
        let mut row=div().flex().flex_col().gap_1().child(button(
            "guided-production-find-saved-source-plans","Find returned reference plans",false,cx,
            |s,cx|s.find_saved_source_plans(cx)));
        if !state.saved_plans.is_empty() {
            let mut list=div().id("guided-production-saved-source-list").max_h(px(138.)).overflow_y_scroll();
            for key in &state.saved_plans {
                let key=key.clone();
                let id=key.attempt.to_string();
                list=list.child(div().child(button(SharedString::from(format!("guided-source-draft-{id}")),
                    format!("Review draft · {}",&id[..8]),false,cx,move|s,cx|s.review_saved_source_plan(key.clone(),cx))));
            }
            row=row.child(list);
        }
        Some(row)
    }

    pub(super) fn production_session_header(&self, cx: &mut Context<Self>) -> Option<Div> {
        let owner = self.session_owner()?;
        let state = &self.production_ui.session_header;
        if state.owner.as_ref() != Some(&owner) {
            return Some(div().child(small(
                "Production chat · Reopen the route to check its saved session.",
            )));
        }
        let action = if state.available && state.first_pending && !state.saved && state.job.is_none() {
            Some(button("guided-production-session-recover","Verify without resending",false,cx,
                |s,cx|s.recover_first_production_note(cx)).into_any_element())
        } else if state.available && state.job.is_none()
            && (state.saved || self.session_options().1.is_some_and(|adapter| adapter.is_fixture())) {
            let (id, label, intent) = if state.saved {
                (
                    "guided-production-session-check",
                    "Check saved session",
                    Intent::Check,
                )
            } else {
                (
                    "guided-production-session-start",
                    "Start metadata-only session",
                    Intent::Start,
                )
            };
            Some(button(id, label, false, cx, move |s, cx| {
                s.check_production_session(intent, cx)
            }).into_any_element())
        } else {
            None
        };
        let notes=self.production_note_controls(cx);
        let plans=self.saved_source_plan_controls(cx);
        Some(
            div().child(
                div()
                    .id("guided-production-session")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                small(format!(
                                    "Production chat · {}",
                                    state.label.as_deref().unwrap_or("Not checked")
                                ))
                                .id("guided-production-session-state"),
                            )
                            .children(action),
                    )
                    .children(state.detail.as_ref().map(|detail| small(detail.clone())))
                    .children(notes)
                    .children(plans),
            ),
        )
    }
}
