use super::*;
use asset_studio_jobs::catalog::{
    Decision,
    image_roles::review_queue::{self as review, Inspection, Key, Lane, Snapshot, Ticket, Visual},
};
use gpui::ObjectFit;

#[derive(Clone)]
struct ContextKey {
    root: PathBuf,
    project: String,
    job: String,
    lane: Lane,
}

pub(super) struct Queue {
    context: ContextKey,
    session: Arc<()>,
    snapshot: Option<Snapshot>,
    slot: usize,
    preview: Option<Shown>,
    action: Option<Arc<()>>,
    note: Option<String>,
}

impl Queue {
    fn row(&self) -> Option<&review::Row> {
        self.snapshot.as_ref()?.rows.get(self.slot)
    }

    fn select_after_load(&mut self, snapshot: Snapshot, former: Option<&Key>) {
        self.slot = former
            .and_then(|key| snapshot.rows.iter().position(|row| row.pending.key == *key))
            .or_else(|| {
                former.and_then(|key| {
                    snapshot.rows.iter().position(|row| {
                        row.pending.key.item == key.item && row.pending.key.role == key.role
                    })
                })
            })
            .unwrap_or_else(|| self.slot.min(snapshot.rows.len().saturating_sub(1)));
        self.snapshot = Some(snapshot);
        self.preview = None;
    }
}

struct Picture {
    id: uuid::Uuid,
    name: String,
    dimensions: (u32, u32),
    image: Arc<RenderImage>,
}

impl From<Visual> for Picture {
    fn from(mut source: Visual) -> Self {
        for pixel in source.pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Self {
            id: source.id,
            name: source.name,
            dimensions: source.dimensions,
            image: Arc::new(RenderImage::new([image::Frame::new(source.pixels)])),
        }
    }
}

impl Picture {
    fn render(&self, id: &'static str, label: &'static str) -> impl IntoElement {
        div()
            .id(id)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(small(label))
            .child(
                img(self.image.clone())
                    .w_full()
                    .h(px(206.))
                    .object_fit(ObjectFit::Contain),
            )
            .child(small(format!(
                "{} · {} × {}",
                self.name, self.dimensions.0, self.dimensions.1
            )))
            .child(small(self.id.to_string()))
    }
}

struct Shown {
    pending: Picture,
    comparison: Option<Picture>,
    prior_depth: Option<Picture>,
    comparison_issue: Option<&'static str>,
    proof: Arc<Ticket>,
}

impl From<Inspection> for Shown {
    fn from(value: Inspection) -> Self {
        Self {
            pending: value.image.into(),
            comparison: value.comparison.map(Into::into),
            prior_depth: value.prior_depth.map(Into::into),
            comparison_issue: value.comparison_issue,
            proof: Arc::new(value.ticket),
        }
    }
}

impl Studio {
    fn queue_scope_matches(&self, context: &ContextKey) -> bool {
        self.page == Page::Assets
            && self.asset_studio_ui.open
            && self.asset_studio_ui.new_job.is_none()
            && self.entry.is_none()
            && self.asset_studio_ui.image_request_preview.is_none()
            && self.asset_studio_ui.depth_request_preview.is_none()
            && self.asset_studio_ui.image_prompt_editor.is_none()
            && self.catalog_root.as_ref() == Some(&context.root)
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == context.root && p.info.id == context.project)
            && self.asset_studio_ui.selected.as_ref().is_some_and(|d| {
                d.id == context.job
                    && d.stage == Stage::Images
                    && d.image_generation_mode == ImageMode::Manual
            })
    }

    fn queue_for(&self, session: &Arc<()>) -> Option<&Queue> {
        self.asset_studio_ui
            .image_review_queue
            .as_ref()
            .filter(|queue| {
                Arc::ptr_eq(&queue.session, session) && self.queue_scope_matches(&queue.context)
            })
    }

    fn start_queue_action(
        &mut self,
        session: &Arc<()>,
        cx: &mut Context<Self>,
    ) -> Option<(ContextKey, Arc<()>)> {
        let queue = self.queue_for(session)?;
        if queue.action.is_some()
            || self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
        {
            return None;
        }
        let (context, action) = (queue.context.clone(), Arc::new(()));
        let queue = self.asset_studio_ui.image_review_queue.as_mut()?;
        queue.action = Some(action.clone());
        queue.preview = None;
        queue.note = None;
        cx.notify();
        Some((context, action))
    }

    fn finish_queue_action(
        &mut self,
        session: &Arc<()>,
        action: &Arc<()>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(queue) = self
            .asset_studio_ui
            .image_review_queue
            .as_ref()
            .filter(|q| {
                Arc::ptr_eq(&q.session, session)
                    && q.action.as_ref().is_some_and(|a| Arc::ptr_eq(a, action))
            })
        else {
            return false;
        };
        if !self.queue_scope_matches(&queue.context) {
            self.asset_studio_ui.image_review_queue = None;
            cx.notify();
            return false;
        }
        if let Some(queue) = self.asset_studio_ui.image_review_queue.as_mut() {
            queue.action = None;
        }
        true
    }

    fn update_queue_draft(&mut self, draft: &Draft) {
        if let Some(row) = self
            .asset_studio_ui
            .rows
            .iter_mut()
            .find(|r| r.id == draft.id)
        {
            *row = draft.clone();
        }
        if self.asset_studio_ui.selected.as_ref() != Some(draft) {
            self.asset_studio_ui.selected = Some(draft.clone());
            self.asset_studio_ui.image_readiness = None;
            self.asset_studio_ui.shared_sheet = None;
        }
    }

    fn open_image_queue(&mut self, shown: &Draft, lane: Lane, cx: &mut Context<Self>) {
        let Some(p) = &self.project else { return };
        let context = ContextKey {
            root: p.root.clone(),
            project: p.info.id.clone(),
            job: shown.id.clone(),
            lane,
        };
        if !self.queue_scope_matches(&context)
            || self.asset_studio_ui.selected.as_ref() != Some(shown)
            || self.asset_studio_ui.image_review_queue.is_some()
            || self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
        {
            return;
        }
        let session = Arc::new(());
        self.asset_studio_ui.image_review_queue = Some(Queue {
            context,
            session: session.clone(),
            snapshot: None,
            slot: 0,
            preview: None,
            action: None,
            note: None,
        });
        self.load_image_queue(session, true, cx);
    }

    fn load_image_queue(&mut self, session: Arc<()>, first: bool, cx: &mut Context<Self>) {
        let former = self
            .queue_for(&session)
            .and_then(Queue::row)
            .map(|row| row.pending.key.clone());
        let Some((context, action)) = self.start_queue_action(&session, cx) else {
            return;
        };
        let task = cx.background_executor().spawn(async move {
            review::list(&context.root, &context.project, &context.job, context.lane)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.finish_queue_action(&session, &action, cx) {
                    return;
                }
                if let Ok(snapshot) = &result {
                    s.update_queue_draft(&snapshot.draft);
                }
                if let Some(queue) = s.asset_studio_ui.image_review_queue.as_mut() {
                    match result {
                        Ok(snapshot) => queue.select_after_load(snapshot, former.as_ref()),
                        Err(error) => {
                            queue.snapshot = None;
                            queue.note = Some(error);
                        }
                    }
                }
                if first {
                    s.preview_image_queue(session, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preview_image_queue(&mut self, session: Arc<()>, cx: &mut Context<Self>) {
        let Some(queue) = self.queue_for(&session) else {
            return;
        };
        let (Some(row), Some(snapshot)) =
            (queue.row().filter(|r| r.issue.is_none()), &queue.snapshot)
        else {
            return;
        };
        let key = row.pending.key.clone();
        let expected = snapshot.draft.clone();
        let Some((context, action)) = self.start_queue_action(&session, cx) else {
            return;
        };
        let verify = context.clone();
        let selected = key.clone();
        let task = cx.background_executor().spawn(async move {
            review::inspect(
                &verify.root,
                &verify.project,
                &expected,
                verify.lane,
                &selected,
            )
            .map(Shown::from)
        });
        cx.spawn(async move |entity, cx| {
            let checked = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.finish_queue_action(&session, &action, cx) {
                    return;
                }
                let Some(queue) = s.asset_studio_ui.image_review_queue.as_mut() else {
                    return;
                };
                if queue.row().is_none_or(|row| row.pending.key != key) {
                    return;
                }
                match checked.and_then(|shown| {
                    shown.proof.still_shown(&context.root, &context.project)?;
                    Ok(shown)
                }) {
                    Ok(shown) => queue.preview = Some(shown),
                    Err(error) => queue.note = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn step_image_queue(&mut self, session: Arc<()>, by: isize, cx: &mut Context<Self>) {
        let Some(q) = self.queue_for(&session).filter(|q| q.action.is_none()) else {
            return;
        };
        let Some(slot) = q
            .slot
            .checked_add_signed(by)
            .filter(|n| q.snapshot.as_ref().is_some_and(|s| *n < s.rows.len()))
        else {
            return;
        };
        let Some(q) = self.asset_studio_ui.image_review_queue.as_mut() else {
            return;
        };
        q.slot = slot;
        q.preview = None;
        q.note = None;
        self.preview_image_queue(session, cx);
        cx.notify();
    }

    fn decide_image_queue(
        &mut self,
        session: Arc<()>,
        proof: Arc<Ticket>,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        let Some(queue) = self.queue_for(&session) else {
            return;
        };
        if !queue
            .preview
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(&proof, &shown.proof))
            || queue.row().is_none_or(|row| row.pending.key != proof.key)
            || (matches!(decision, Decision::Accept) && !proof.accepts)
        {
            return;
        }
        let Some((context, action)) = self.start_queue_action(&session, cx) else {
            return;
        };
        let old_key = proof.key.clone();
        let worker = cx.background_executor().spawn(async move {
            let saved = review::decide(&context.root, &context.project, &proof, decision)?;
            let snapshot =
                review::list(&context.root, &context.project, &context.job, context.lane);
            Ok::<_, String>((saved, snapshot))
        });
        cx.spawn(async move |entity, cx| {
            let result = worker.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.finish_queue_action(&session, &action, cx) {
                    return;
                }
                if let Ok((saved, snapshot)) = &result {
                    s.update_queue_draft(snapshot.as_ref().map_or(saved, |new| &new.draft));
                }
                let Some(q) = s.asset_studio_ui.image_review_queue.as_mut() else {
                    return;
                };
                match result {
                    Ok((_, snapshot)) => {
                        let label = if matches!(decision, Decision::Accept) {
                            "Accepted"
                        } else {
                            "Rejected"
                        };
                        let note = format!("{label} only the shown {} candidate.", old_key.role);
                        match snapshot {
                            Ok(snapshot) => {
                                q.select_after_load(snapshot, Some(&old_key));
                                q.note = Some(note);
                            }
                            Err(error) => {
                                q.snapshot = None;
                                q.note = Some(format!("{note} {error}"));
                            }
                        }
                        // The next target (including a surviving rival) cannot
                        // reuse the old frame. A fresh explicit preview is needed.
                    }
                    Err(error) => q.note = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_image_queue_buttons(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let color = draft.clone();
        let depth = draft.clone();
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(button(
                "studio-review-colors",
                "Review color images one by one",
                false,
                cx,
                move |s, cx| s.open_image_queue(&color, Lane::Color, cx),
            ))
            .child(button(
                "studio-review-depths",
                "Review depth images one by one",
                false,
                cx,
                move |s, cx| s.open_image_queue(&depth, Lane::Depth, cx),
            ))
    }

    pub(super) fn studio_image_queue(&self, q: &Queue, cx: &mut Context<Self>) -> Div {
        let session = q.session.clone();
        let reload = q.session.clone();
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(match q.context.lane {
                Lane::Color => "Color image review",
                Lane::Depth => "Depth image review",
            }))
            .child(small("03  IMAGES · ONE CANDIDATE AT A TIME"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "studio-image-queue-close",
                        "Back to Images",
                        false,
                        cx,
                        move |s, cx| {
                            if s.queue_for(&session).is_some() {
                                s.asset_studio_ui.image_review_queue = None;
                                s.refresh_studio_manual_images(cx);
                                cx.notify();
                            }
                        },
                    ))
                    .children(q.action.is_none().then(|| {
                        button(
                            "studio-image-queue-refresh",
                            "Refresh queue",
                            false,
                            cx,
                            move |s, cx| s.load_image_queue(reload.clone(), false, cx),
                        )
                    })),
            )
            .children(q.note.as_ref().map(|text| small(text.clone())));
        if q.action.is_some() {
            return page.child(small("Checking the saved images…"));
        }
        let Some(snapshot) = &q.snapshot else {
            return page;
        };
        let Some(row) = q.row() else {
            return page.child(small(
                "No pending candidates in this queue. You are still in Images.",
            ));
        };
        let pending = &row.pending;
        let before = q.session.clone();
        let after = q.session.clone();
        page = page
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children((q.slot > 0).then(|| {
                        button(
                            "studio-image-queue-prev",
                            "Previous",
                            false,
                            cx,
                            move |s, cx| {
                                s.step_image_queue(before.clone(), -1, cx);
                            },
                        )
                    }))
                    .child(small(format!("{} / {}", q.slot + 1, snapshot.rows.len())))
                    .children((q.slot + 1 < snapshot.rows.len()).then(|| {
                        button(
                            "studio-image-queue-next",
                            "Next",
                            false,
                            cx,
                            move |s, cx| {
                                s.step_image_queue(after.clone(), 1, cx);
                            },
                        )
                    })),
            )
            .child(title(format!("{} · {}", row.item_name, pending.key.role)))
            .child(small(format!("Master {}", pending.key.item)))
            .child(small(format!(
                "Pending {} · {} × {} · {}",
                pending.name, pending.dimensions.0, pending.dimensions.1, pending.key.id
            )));
        if let Some(issue) = row.issue {
            return page.child(small(issue));
        }
        let Some(shown) = &q.preview else {
            let session = q.session.clone();
            return page.child(button(
                "studio-image-queue-preview",
                "Preview this candidate",
                true,
                cx,
                move |s, cx| s.preview_image_queue(session.clone(), cx),
            ));
        };
        let id = shown.proof.key.id;
        let compare_label = if q.context.lane == Lane::Color {
            "Current accepted color"
        } else {
            "Paired accepted color"
        };
        page = page
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        shown
                            .pending
                            .render("studio-image-queue-image", "Pending candidate"),
                    )
                    .children(
                        shown
                            .comparison
                            .as_ref()
                            .map(|v| v.render("studio-image-queue-comparison", compare_label)),
                    )
                    .children(shown.prior_depth.as_ref().map(|v| {
                        v.render("studio-image-queue-approved", "Current accepted depth")
                    })),
            )
            .children(shown.comparison_issue.map(small));
        let reject = (q.session.clone(), shown.proof.clone());
        let accept = (q.session.clone(), shown.proof.clone());
        if !shown.proof.accepts {
            page = page.child(small(review::AMBIGUOUS));
        }
        page.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(shown.proof.accepts.then(|| {
                    button(
                        SharedString::from(format!("studio-image-queue-accept-{id}")),
                        "Accept candidate",
                        true,
                        cx,
                        move |s, cx| {
                            s.decide_image_queue(
                                accept.0.clone(),
                                accept.1.clone(),
                                Decision::Accept,
                                cx,
                            )
                        },
                    )
                }))
                .child(button(
                    SharedString::from(format!("studio-image-queue-reject-{id}")),
                    "Reject candidate",
                    false,
                    cx,
                    move |s, cx| {
                        s.decide_image_queue(
                            reject.0.clone(),
                            reject.1.clone(),
                            Decision::Reject,
                            cx,
                        )
                    },
                )),
        )
    }
}
