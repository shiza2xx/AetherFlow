//! Native independent atlas review for an exact local foliage pair.
use super::*;
use crate::{model_surface::review_clip, raster};
use asset_studio_jobs::catalog::{Decision, image_roles::foliage as backend};
use backend::{ReviewRole, Status};
use gpui::{canvas, rgb};
use std::path::Path;
use uuid::Uuid;

pub(super) struct AtlasUi {
    key: backend::Key,
    token: Arc<()>,
    image: Arc<RenderImage>,
    coverage: Arc<raster::Coverage>,
    seen: bool,
}

fn current(s: &Studio, root: &Path, project: &str, expected: &Draft) -> bool {
    s.asset_studio_ui.open
        && s.asset_studio_ui.new_job.is_none()
        && s.asset_studio_ui.picker.is_none()
        && s.scope_matches(root, project, expected)
}

impl Studio {
    fn build_foliage_cards(&mut self, item: Uuid, cx: &mut Context<Self>) {
        let (Some(project), Some(shown)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, shown) = (project.root.clone(), project.info.id.clone(), shown.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.handoff_action.is_some()
            || !current(self, &root, &pid, &shown)
            || !self
                .asset_studio_ui
                .foliage_rows
                .iter()
                .any(|r| r.item_id == item && r.issue.is_none() && r.current.is_none())
        {
            return;
        }
        self.import_busy = true;
        self.asset_studio_ui.foliage_atlas = None;
        self.asset_studio_ui.module_preview = None;
        self.status = Some(
            "Checking four original views and building foliage cards in local Blender…".into(),
        );
        cx.notify();
        let scope = (root.clone(), pid.clone(), shown.clone());
        let task = cx.background_executor().spawn(async move {
            let (saved, created) = backend::desktop_build(&root, &pid, &shown, item)?;
            let views = backend::views(&root, &pid, &saved);
            Ok::<_, String>((saved, created, views))
        });
        cx.spawn(async move |entity,cx| {
            let result=task.await;
            let _=entity.update(cx,|s,cx| {
                s.import_busy=false;
                s.status=None;
                if current(s,&scope.0,&scope.1,&scope.2) {
                    match result {
                        Ok((saved,created,views))=>{
                            if let Some(row)=s.asset_studio_ui.rows.iter_mut().find(|d|d.id==saved.id) {
                                *row=saved.clone();
                            }
                            s.asset_studio_ui.selected=Some(saved);
                            match views {
                                Ok(rows)=>{
                                    s.asset_studio_ui.foliage_rows=rows;
                                    s.status=Some(if created {
                                        "Foliage atlas and cards are saved as pending. Open either preview to inspect them."
                                    } else {
                                        "The exact foliage pair is already saved as pending."
                                    }.into());
                                }
                                Err(why)=>{
                                    s.asset_studio_ui.foliage_rows.clear();
                                    s.status=Some(format!("Foliage was saved. Reopen Geometry to see the new pair: {why}"));
                                }
                            }
                        }
                        Err(why)=>s.status=Some(why),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn open_foliage_atlas(&mut self, key: backend::Key, cx: &mut Context<Self>) {
        let (Some(project), Some(shown)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, shown) = (project.root.clone(), project.info.id.clone(), shown.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.handoff_action.is_some()
            || !current(self, &root, &pid, &shown)
            || !self.asset_studio_ui.foliage_rows.iter().any(|r| {
                [r.current.as_ref(), r.accepted.as_ref(), r.closed.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|k| k == &key)
            })
        {
            return;
        }
        self.import_busy = true;
        self.asset_studio_ui.foliage_atlas = None;
        self.asset_studio_ui.module_preview = None;
        self.status = Some("Verifying this exact foliage atlas…".into());
        cx.notify();
        let scope = (root.clone(), pid.clone(), shown.clone());
        let shown_key = key.clone();
        let task = cx.background_executor().spawn(async move {
            let mut pixels = backend::preview_atlas(&root, &pid, &shown, &key)?;
            let coverage = Arc::new(raster::Coverage::atlas_cutout(&pixels));
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Ok::<_, String>((
                Arc::new(RenderImage::new([image::Frame::new(pixels)])),
                coverage,
            ))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if current(s, &scope.0, &scope.1, &scope.2) {
                    match result {
                        Ok((image, coverage)) => {
                            s.asset_studio_ui.foliage_atlas = Some(AtlasUi {
                                key: shown_key,
                                token: Arc::new(()),
                                image,
                                coverage,
                                seen: false,
                            })
                        }
                        Err(why) => {
                            s.status = Some(format!("Foliage atlas preview unavailable: {why}"))
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn decide_foliage_atlas(
        &mut self,
        key: backend::Key,
        token: Arc<()>,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(shown), Some(open)) = (
            &self.project,
            &self.asset_studio_ui.selected,
            &self.asset_studio_ui.foliage_atlas,
        ) else {
            return;
        };
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.handoff_action.is_some()
            || !current(self, &project.root, &project.info.id, shown)
            || open.key != key
            || !Arc::ptr_eq(&open.token, &token)
            || !key.can_decide(ReviewRole::Atlas)
            || (matches!(decision, Decision::Accept) && !open.seen)
        {
            return;
        }
        self.apply_foliage_decision(
            project.root.clone(),
            project.info.id.clone(),
            shown.clone(),
            key,
            ReviewRole::Atlas,
            decision,
            cx,
        );
    }

    pub(super) fn apply_foliage_decision(
        &mut self,
        root: PathBuf,
        pid: String,
        shown: Draft,
        key: backend::Key,
        role: ReviewRole,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.handoff_action.is_some()
            || !current(self, &root, &pid, &shown)
            || !key.can_decide(role)
        {
            return;
        }
        self.import_busy = true;
        self.status = Some("Verifying the exact foliage pair before saving your decision…".into());
        cx.notify();
        let scope = (root.clone(), pid.clone(), shown.clone());
        let (operation, was_accepted) = (key.operation_id, matches!(decision, Decision::Accept));
        let activates = was_accepted
            && key.status(match role {
                ReviewRole::Atlas => ReviewRole::Cards,
                ReviewRole::Cards => ReviewRole::Atlas,
            }) == Status::Accepted;
        let task = cx.background_executor().spawn(async move {
            let saved = backend::review(&root, &pid, &shown, &key, role, decision)?;
            let views = backend::views(&root, &pid, &saved);
            Ok::<_, String>((saved, views))
        });
        cx.spawn(async move |entity,cx|{
            let result=task.await;
            let _=entity.update(cx,|s,cx|{
                s.import_busy=false;
                s.status=None;
                if current(s,&scope.0,&scope.1,&scope.2) {
                    match result {
                        Ok((saved,views))=>{
                            if let Some(row)=s.asset_studio_ui.rows.iter_mut().find(|r|r.id==saved.id) {
                                *row=saved.clone();
                            }
                            s.asset_studio_ui.selected=Some(saved);
                            s.asset_studio_ui.foliage_atlas=None;
                            s.asset_studio_ui.module_preview=None;
                            match views {
                                Ok(rows)=>{
                                    let verified_active=rows.iter().any(|r|r.accepted.as_ref().is_some_and(|k|k.operation_id==operation));
                                    s.asset_studio_ui.foliage_rows=rows;
                                    s.status=Some(match (was_accepted,activates,verified_active,role) {
                                        (true,true,true,_)=>"Atlas and cards accepted. This exact pair is now active.",
                                        (true,true,false,_)=>"Both decisions were saved. Reopen Geometry to verify the active pair.",
                                        (true,false,_,ReviewRole::Atlas)=>"Atlas accepted. Review the cards separately.",
                                        (true,false,_,ReviewRole::Cards)=>"Cards accepted. Review the atlas separately.",
                                        (false,_,_,ReviewRole::Atlas)=>"Atlas rejected. This pair is closed; other decisions and the previous active pair are unchanged.",
                                        (false,_,_,ReviewRole::Cards)=>"Cards rejected. This pair is closed; other decisions and the previous active pair are unchanged.",
                                    }.into());
                                }
                                Err(why)=>{
                                    s.asset_studio_ui.foliage_rows.clear();
                                    s.status=Some(format!("Review saved. Reopen Geometry to refresh: {why}"));
                                }
                            }
                        }
                        Err(why)=>s.status=Some(why),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn foliage_atlas_panel(&self, open: &AtlasUi, cx: &mut Context<Self>) -> Div {
        let mut controls = div().flex().flex_wrap().gap_1().child(button(
            "foliage-atlas-close",
            "Close atlas",
            false,
            cx,
            |s, cx| {
                s.asset_studio_ui.foliage_atlas = None;
                cx.notify();
            },
        ));
        let reviewing = open.key.can_decide(ReviewRole::Atlas);
        if reviewing && !self.import_busy && !self.chat.busy() {
            if open.seen {
                let (key, token) = (open.key.clone(), open.token.clone());
                controls = controls.child(button(
                    "foliage-atlas-accept",
                    "Accept atlas",
                    true,
                    cx,
                    move |s, cx| {
                        s.decide_foliage_atlas(key.clone(), token.clone(), Decision::Accept, cx);
                    },
                ));
            }
            let (key, token) = (open.key.clone(), open.token.clone());
            controls = controls.child(button(
                "foliage-atlas-reject",
                "Reject atlas",
                false,
                cx,
                move |s, cx| {
                    s.decide_foliage_atlas(key.clone(), token.clone(), Decision::Reject, cx);
                },
            ));
        }
        let image = open.image.clone();
        let coverage = open.coverage.clone();
        let (seen, key, token) = (open.seen, open.key.clone(), open.token.clone());
        let entity = cx.weak_entity();
        let painted = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let drawn = window
                    .paint_image(bounds, Default::default(), image.clone(), 0, false)
                    .is_ok();
                if drawn
                    && reviewing
                    && !seen
                    && review_clip(bounds, window.content_mask().bounds)
                        .is_some_and(|rect| coverage.half_visible(rect))
                {
                    window.on_next_frame(move |_, cx| {
                        let _ = entity.update(cx, |s, cx| {
                            if s.page == Page::Assets
                                && s.asset_studio_ui.open
                                && s.asset_studio_ui.new_job.is_none()
                                && s.asset_studio_ui
                                    .selected
                                    .as_ref()
                                    .is_some_and(|row| row.stage == Stage::Geometry)
                                && let Some(current) = s.asset_studio_ui.foliage_atlas.as_mut()
                                && current.key == key
                                && Arc::ptr_eq(&current.token, &token)
                                && !current.seen
                            {
                                current.seen = true;
                                cx.notify();
                            }
                        });
                    });
                }
            },
        )
        .size_full();
        let mut panel = div()
            .id("foliage-atlas-preview")
            .flex()
            .flex_col()
            .gap_1()
            .child(small(format!(
                "Atlas: {} · 2048 × 2048 · Front / Back / Side / Top{}",
                visible_status(&open.key, ReviewRole::Atlas),
                if reviewing { "" } else { " · View only" }
            )))
            .child(controls);
        if reviewing {
            panel=panel.child(small(if open.seen {
                "Inspect the transparent edges and all four views. Rejecting the atlas closes this pair."
            } else {
                "Bring the real atlas into view to accept."
            }));
        }
        div().child(
            panel.child(
                div()
                    .id("foliage-atlas-surface")
                    .w(px(340.))
                    .h(px(340.))
                    .overflow_hidden()
                    .bg(rgb(0x303237))
                    .child(painted),
            ),
        )
    }

    fn foliage_pair_controls(
        &self,
        key: &backend::Key,
        label: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let operation = key.operation_id;
        let (atlas, cards) = (key.clone(), key.clone());
        let mut pair = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(small(format!(
                "{label} {} · Atlas: {} · Cards: {}",
                &operation.to_string()[..8],
                visible_status(key, ReviewRole::Atlas),
                visible_status(key, ReviewRole::Cards)
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(button(
                        SharedString::from(format!("studio-view-foliage-atlas-{operation}")),
                        if key.can_decide(ReviewRole::Atlas) {
                            "Review atlas"
                        } else {
                            "View atlas"
                        },
                        false,
                        cx,
                        move |s, cx| s.open_foliage_atlas(atlas.clone(), cx),
                    ))
                    .child(button(
                        SharedString::from(format!("studio-view-foliage-cards-{operation}")),
                        if key.can_decide(ReviewRole::Cards) {
                            "Review cards"
                        } else {
                            "View cards"
                        },
                        false,
                        cx,
                        move |s, cx| s.open_foliage_card_preview(cards.clone(), cx),
                    )),
            );
        if let Some(open) = self
            .asset_studio_ui
            .foliage_atlas
            .as_ref()
            .filter(|a| a.key == *key)
        {
            pair = pair.child(self.foliage_atlas_panel(open, cx));
        }
        pair
    }

    pub(super) fn studio_foliage(&self, cx: &mut Context<Self>) -> Div {
        let mut body=div().id("studio-foliage").flex().flex_col().gap_2()
            .child(title("Local foliage cards"))
            .child(small("Build from the accepted Front, Back, Side and Top alpha images. No Tripo or external service."));
        for row in &self.asset_studio_ui.foliage_rows {
            let item = row.item_id;
            let mut card = div()
                .id(SharedString::from(format!("studio-foliage-row-{item}")))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().child(row.name.clone()));
            if let Some(key) = &row.current {
                card=card.child(self.foliage_pair_controls(key,"Pair awaiting review",cx))
                    .child(small("Review the atlas and cards separately. Both must be accepted to activate this pair."));
            }
            if let Some(key) = &row.accepted {
                card = card.child(self.foliage_pair_controls(key, "Active verified pair", cx));
            }
            if let Some(key) = &row.closed {
                card = card.child(self.foliage_pair_controls(key, "Closed pair", cx));
            }
            if let Some(why) = &row.active_issue {
                card = card.child(small(why.clone()));
            }
            if let Some(why) = &row.issue {
                card = card.child(small(why.clone()));
            } else if row.current.is_none() {
                card = card.child(button(
                    SharedString::from(format!("studio-build-foliage-{item}")),
                    if row.accepted.is_some() || row.closed.is_some() || row.earlier > 0 {
                        "Build another pair"
                    } else {
                        "Build local foliage cards"
                    },
                    true,
                    cx,
                    move |s, cx| s.build_foliage_cards(item, cx),
                ));
            }
            if row.earlier > 0 {
                card = card.child(small(format!("{} earlier package(s) kept.", row.earlier)));
            }
            body = body.child(card);
        }
        if let Some(view) = self.studio_foliage_card_surface(cx) {
            body = body.child(view);
        }
        div().child(body)
    }
}

pub(super) fn visible_status(key: &backend::Key, role: ReviewRole) -> &'static str {
    let status = key.status(role);
    if status == Status::Pending && !key.can_decide(role) {
        "Not reviewed"
    } else {
        status.label()
    }
}
