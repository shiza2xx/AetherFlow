//! Deliberately reload the current Character's Source view after a saved change.
use super::*;
use crate::{
    characters::{self, Catalog, Character},
    projects::{self, DeliveryReads},
    viewer_inspect::same_object,
};
use std::{fs::Metadata, path::Path};

const UNAVAILABLE: &str = "Could not refresh this character's saved references. Nothing was changed.";
const SELECTION_CHANGED: &str = "The saved character selection changed. Open the intended character before refreshing.";
const PRODUCTION_CHANGED: &str = "The saved stage changed. Reopen the production route before refreshing references.";
const RETRY: &str = "The saved references changed during refresh. Click Refresh source references again.";

#[derive(Default)]
pub(super) struct State {
    pending: Option<Arc<()>>,
    note: Option<String>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

struct Scope {
    root: PathBuf,
    project: String,
    card: Character,
    route: Route,
}

struct CheckedSource {
    catalog: Catalog,
    reads: DeliveryReads,
    // An initial Source stage can have no production index. Pin its ordinary
    // directory and absence independently of the files the reader opened.
    absent_route_parent: Option<Metadata>,
}

impl Scope {
    fn still_visible(&self, studio: &Studio) -> bool {
        studio.on_current_source()
            && studio
                .project
                .as_ref()
                .is_some_and(|p| p.root == self.root && p.info.id == self.project)
            && studio.catalog.selected() == Some(&self.card)
            && studio.production_ui.route == self.route
    }

    fn folder(&self) -> PathBuf {
        Path::new("characters").join(&self.card.id)
    }

    fn read(&self) -> Result<CheckedSource, String> {
        let ((catalog, absent_route_parent), reads) =
            projects::capture_project_reads(&self.root, || {
                let (root, info) = projects::inspect_project(&self.root).map_err(|_| UNAVAILABLE)?;
                if root != self.root || info.id != self.project {
                    return Err(UNAVAILABLE.into());
                }
                let fresh = characters::check_link_target(&root, &self.card.id)
                    .map_err(|_| UNAVAILABLE)?;
                if fresh.active.as_deref() != Some(self.card.id.as_str()) {
                    return Err(SELECTION_CHANGED.into());
                }
                let folder = self.folder();
                let absent_route_parent =
                    if projects::checked(&root, &folder.join(production::INDEX))
                        .map_err(|_| UNAVAILABLE)?
                        .is_none()
                    {
                        Some(
                            projects::checked(&root, &folder)
                                .map_err(|_| UNAVAILABLE)?
                                .filter(|m| m.is_dir())
                                .ok_or(UNAVAILABLE)?,
                        )
                    } else {
                        None
                    };
                let route = Route::open_character_source(&root, &self.card.id)
                    .map_err(|_| PRODUCTION_CHANGED)?;
                if route != self.route {
                    return Err(PRODUCTION_CHANGED.into());
                }
                Ok((fresh, absent_route_parent))
            })
            .map_err(|reason| match reason.as_str() {
                UNAVAILABLE | SELECTION_CHANGED | PRODUCTION_CHANGED => reason,
                _ => RETRY.into(),
            })?;
        Ok(CheckedSource {
            catalog,
            reads,
            absent_route_parent,
        })
    }
}

impl CheckedSource {
    fn recheck(&self, scope: &Scope) -> Result<(), String> {
        self.reads.recheck(&scope.root).map_err(|_| RETRY)?;
        if let Some(before) = &self.absent_route_parent {
            let folder = scope.folder();
            let after = projects::checked(&scope.root, &folder)
                .map_err(|_| RETRY)?
                .filter(|m| m.is_dir())
                .ok_or(RETRY)?;
            if !same_object(before, &after)
                || projects::checked(&scope.root, &folder.join(production::INDEX))
                    .map_err(|_| RETRY)?
                    .is_some()
            {
                return Err(RETRY.into());
            }
        }
        Ok(())
    }
}

impl Studio {
    fn on_current_source(&self) -> bool {
        self.page == Page::Production
            && self.production_ui.chosen == 0
            && self.production_ui.route.completed == 0
            && self.production_ui.root.as_ref() == self.workspace.as_ref()
            && self.in_character_scope()
            && !self.import_busy
            && !self.chat.busy()
    }

    fn refresh_source_references(&mut self, cx: &mut Context<Self>) {
        if !self.on_current_source() || self.production_ui.source_refresh.busy() {
            return;
        }
        let Some((project, card)) = self.project.as_ref().zip(self.catalog.selected()) else {
            return;
        };
        let scope = Arc::new(Scope {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: card.clone(),
            route: self.production_ui.route.clone(),
        });
        let ticket = Arc::new(());
        self.production_ui.source_refresh.pending = Some(ticket.clone());
        self.production_ui.source_refresh.note = None;
        cx.notify();

        let work = scope.clone();
        let task = cx.background_executor().spawn(async move { work.read() });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |studio, cx| {
                let state = &mut studio.production_ui.source_refresh;
                if state
                    .pending
                    .as_ref()
                    .is_none_or(|pending| !Arc::ptr_eq(pending, &ticket))
                {
                    return;
                }
                state.pending = None;
                if !scope.still_visible(studio) {
                    cx.notify();
                    return;
                }
                let note = match result.and_then(|read| {
                    read.recheck(&scope)?;
                    let current = read.catalog.selected().ok_or(UNAVAILABLE)?;
                    let references_changed = current.references != scope.card.references;
                    let changed = current.name != scope.card.name
                        || references_changed
                        || current.planner_origin != scope.card.planner_origin;
                    let count = current.references.len();
                    // Keep the same selection in both native panels. The
                    // exact Artwork button remains the deliberate preview.
                    if references_changed {
                        studio.ref_selected = scope
                            .card
                            .references
                            .get(studio.ref_selected)
                            .and_then(|prior| current.references.iter().position(|r| r == prior))
                            .unwrap_or(0);
                    }
                    Ok((read.catalog, changed, count))
                }) {
                    Err(reason) => reason,
                    Ok((catalog, changed, count)) => {
                        studio.catalog = catalog;
                        if changed {
                            if studio.production_ui.note.as_deref()
                                == Some(production::character_reference_plan::SOURCE_REFRESH_STALE)
                            {
                                studio.production_ui.note = None;
                            }
                            studio.character_plan_source_changed(cx);
                            format!("Refreshed source references: {count}. Stage unchanged.")
                        } else {
                            "Source references are up to date.".into()
                        }
                    }
                };
                studio.production_ui.source_refresh.note = Some(note);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn source_refresh_controls(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let state = &self.production_ui.source_refresh;
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(button(
                "guided-add-source",
                "+ Add source reference",
                false,
                cx,
                |s, cx| s.show_path(PathAction::Reference, cx),
            ))
            .children((active && self.on_current_source() && !state.busy()).then(|| {
                button(
                    "guided-refresh-source",
                    "Refresh source references",
                    false,
                    cx,
                    |s, cx| s.refresh_source_references(cx),
                )
            }));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_shrink_0()
            .child(actions)
            .children(active.then(|| {
                state
                    .busy()
                    .then_some("Checking saved source references…")
                    .or(state.note.as_deref())
                    .map(|note| {
                        small(note.to_owned()).id("guided-source-refresh-status")
                    })
            }).flatten())
    }
}
