use crate::{
    Page, Studio, Tab, button, small, title,
    workspace::{Review, Slot},
};
use gpui::{
    Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Ui {
    pub(crate) open: bool,
    choice: Option<Choice>,
}

struct Choice {
    digest: String,
    project_id: String,
    card_id: String,
    state: Review,
}

impl Studio {
    fn archive_card_id(&self) -> Option<&str> {
        if self.in_asset_scope() {
            self.assets.active.as_deref()
        } else if self.in_character_scope() {
            self.catalog.active.as_deref()
        } else {
            None
        }
    }

    pub(crate) fn archive_button(&self, cx: &mut Context<Self>) -> Option<impl gpui::IntoElement> {
        let count = self.review_state.archived().len();
        (count > 0 && self.project.is_some() && self.archive_card_id().is_some()).then(|| {
            button(
                "review-archive",
                format!("Archive ({count})"),
                self.archive_ui.open,
                cx,
                |s, cx| {
                    if s.import_busy || s.chat.busy() {
                        return;
                    }
                    s.viewport_capture.retire();
                    if s.tab == Tab::Review && s.archive_ui.open {
                        s.archive_ui = Ui::default();
                    } else {
                        s.archive_ui = Ui {
                            open: true,
                            choice: None,
                        };
                        s.tab = Tab::Review;
                    }
                    cx.notify();
                },
            )
        })
    }

    fn choose_archived(&mut self, digest: &str, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || self.review_state.candidate.is_some() {
            return;
        }
        let (Some(project), Some(card)) = (&self.project, self.archive_card_id()) else {
            return;
        };
        if !self
            .review_state
            .archived()
            .iter()
            .any(|r| r.id() == digest)
        {
            return;
        }
        self.archive_ui.choice = Some(Choice {
            digest: digest.to_owned(),
            project_id: project.info.id.clone(),
            card_id: card.to_owned(),
            state: self.review_state.clone(),
        });
        cx.notify();
    }

    fn confirm_archived(&mut self, cx: &mut Context<Self>) {
        if self.import_busy
            || self.chat.busy()
            || self.page != Page::Review
            || self.tab != Tab::Review
            || !self.archive_ui.open
            || self.review_state.candidate.is_some()
        {
            return;
        }
        let (Some(choice), Some(project), Some(folder)) = (
            self.archive_ui.choice.take(),
            self.project.clone(),
            self.workspace.clone(),
        ) else {
            return;
        };
        if self.archive_card_id() != Some(&choice.card_id)
            || project.info.id != choice.project_id
            || self.review_state != choice.state
        {
            self.status = Some("Review changed. Choose the archived version again.".into());
            cx.notify();
            return;
        }
        self.import_busy = true;
        self.status = Some("Verifying archived model…".into());
        cx.notify();
        let target = folder.clone();
        let task = cx.background_executor().spawn(async move {
            choice
                .state
                .stage_archived(&project, &choice.card_id, &target, &choice.digest)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, move |s, cx| {
                s.import_busy = false;
                if s.workspace.as_ref() != Some(&folder) {
                    return;
                }
                match result {
                    Ok((next, model)) => {
                        // An older model can be much larger or at a different
                        // origin. Frame both versions before entering Review
                        // so switching slots compares them without clipping.
                        let current = next
                            .current
                            .as_ref()
                            .and_then(|r| {
                                s.cache
                                    .iter()
                                    .find(|(id, _)| id == r.id())
                                    .map(|(_, m)| (m.min, m.max))
                            })
                            .or(s.compare_frame);
                        s.compare_frame =
                            Some(current.map_or((model.min, model.max), |(min, max)| {
                                (min.min(model.min), max.max(model.max))
                            }));
                        s.zoom = 1.;
                        s.pan = glam::Vec2::ZERO;
                        s.review_state = next;
                        s.archive_ui = Ui::default();
                        s.show_revision(Slot::Candidate, Arc::new(model), cx);
                    }
                    Err(e) => {
                        s.status = Some(e);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn archive_panel(&self, cx: &mut Context<Self>) -> Div {
        let can_choose =
            !self.import_busy && !self.chat.busy() && self.review_state.candidate.is_none();
        let name = self.archive_ui.choice.as_ref().and_then(|c| {
            self.review_state
                .archived()
                .iter()
                .find(|r| r.id() == c.digest)
        });
        let mut rows = div()
            .id("review-archive-rows")
            .flex()
            .flex_col()
            .gap_1()
            .min_h_0()
            .max_h(px(250.))
            .overflow_y_scroll();
        for (row, r) in self.review_state.archived().iter().enumerate() {
            let digest = r.id().to_owned();
            let caption = format!(
                "{} · {}",
                r.display_name().chars().take(24).collect::<String>(),
                &digest[..10]
            );
            rows = if can_choose {
                rows.child(button(
                    ("archive-revision", row),
                    caption,
                    name.is_some_and(|p| p.id() == digest),
                    cx,
                    move |s, cx| s.choose_archived(&digest, cx),
                ))
            } else {
                rows.child(small(caption))
            };
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .p_2()
            .gap_2()
            .child(title("Accepted archive"))
            .child(small("Saved versions for this card. Newest first."))
            .child(button(
                "close-review-archive",
                "Close archive",
                false,
                cx,
                |s, cx| {
                    if !s.import_busy {
                        s.archive_ui = Ui::default();
                        cx.notify();
                    }
                },
            ));
        // Keep the staging button above the list and clear of the later
        // Accept button, even when the status banner changes the dock's y.
        if can_choose && let Some(rev) = name {
            panel = panel
                .child(small(format!(
                    "Use {} as a candidate? Current will stay unchanged.",
                    rev.display_name().chars().take(24).collect::<String>()
                )))
                .child(button(
                    "stage-archive-candidate",
                    "Use as candidate",
                    true,
                    cx,
                    |s, cx| s.confirm_archived(cx),
                ))
                .child(button(
                    "cancel-archive-candidate",
                    "Cancel",
                    false,
                    cx,
                    |s, cx| {
                        s.archive_ui.choice = None;
                        cx.notify();
                    },
                ));
        }
        panel = panel.child(rows);
        if self.review_state.candidate.is_some() {
            panel = panel
                .child(small("Resolve the pending candidate first."))
                .children(self.decision_controls(cx));
        } else if can_choose && name.is_none() {
            panel = panel.child(small("Choose a version to review it as a new candidate."));
        }
        panel
    }
}
