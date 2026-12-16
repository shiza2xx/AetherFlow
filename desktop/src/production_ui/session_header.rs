//! Existing Production header control, not a Review chat or model editor.
use super::*;
use crate::{
    codex_bridge::production_metadata::{Adapter, Idle},
    production::production_session::{Intent, Owner, Saved, Store},
};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct State {
    owner: Option<Owner>,
    saved: bool,
    available: bool,
    label: Option<String>,
    detail: Option<String>,
    job: Option<Job>,
}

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
                state.saved = matches!(status, Saved::Present);
                state.available = adapter.as_ref().is_some_and(|a| {
                    if state.saved {
                        a.can_check()
                    } else {
                        a.can_create()
                    }
                });
                state.label = Some(
                    if state.saved {
                        "Saved · not checked"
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
            || state.saved != (intent == Intent::Check)
        {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let work = cancel.clone();
        state.job = Some(Job(cancel.clone()));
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
                        state.label = Some("Cannot reopen".into());
                        state.detail = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn production_session_header(&self, cx: &mut Context<Self>) -> Option<Div> {
        let owner = self.session_owner()?;
        let state = &self.production_ui.session_header;
        if state.owner.as_ref() != Some(&owner) {
            return Some(div().child(small(
                "Production chat · Reopen the route to check its saved session.",
            )));
        }
        let action = if state.available && state.job.is_none() {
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
            }))
        } else {
            None
        };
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
                    .children(state.detail.as_ref().map(|detail| small(detail.clone()))),
            ),
        )
    }
}
