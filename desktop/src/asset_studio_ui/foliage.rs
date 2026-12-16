//! The existing Geometry page can build and inspect an exact local foliage
//! pair. A preview never grants a workflow decision.
use super::*;
use asset_studio_jobs::catalog::image_roles::foliage as backend;
use gpui::{ObjectFit, rgb};
use std::path::Path;
use uuid::Uuid;

pub(super) struct AtlasUi {
    operation: Uuid,
    image: Arc<RenderImage>,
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
            || !self
                .asset_studio_ui
                .foliage_rows
                .iter()
                .any(|r| r.current.as_ref() == Some(&key))
        {
            return;
        }
        self.import_busy = true;
        self.asset_studio_ui.foliage_atlas = None;
        self.asset_studio_ui.module_preview = None;
        self.status = Some("Verifying this exact foliage atlas…".into());
        cx.notify();
        let scope = (root.clone(), pid.clone(), shown.clone());
        let operation = key.operation_id;
        let task = cx.background_executor().spawn(async move {
            let mut pixels = backend::preview_atlas(&root, &pid, &shown, &key)?;
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Ok::<_, String>(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if current(s, &scope.0, &scope.1, &scope.2) {
                    match result {
                        Ok(image) => {
                            s.asset_studio_ui.foliage_atlas = Some(AtlasUi { operation, image })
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
                let operation = key.operation_id;
                let (atlas, cards) = (key.clone(), key.clone());
                card = card
                    .child(small(format!(
                        "Package {} · Atlas and card model pending",
                        &operation.to_string()[..8]
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(button(
                                SharedString::from(format!(
                                    "studio-view-foliage-atlas-{operation}"
                                )),
                                "View pending atlas",
                                false,
                                cx,
                                move |s, cx| s.open_foliage_atlas(atlas.clone(), cx),
                            ))
                            .child(button(
                                SharedString::from(format!(
                                    "studio-view-foliage-cards-{operation}"
                                )),
                                "View pending cards",
                                false,
                                cx,
                                move |s, cx| s.open_foliage_card_preview(cards.clone(), cx),
                            )),
                    );
                if let Some(open) = self
                    .asset_studio_ui
                    .foliage_atlas
                    .as_ref()
                    .filter(|a| a.operation == operation)
                {
                    card = card.child(
                        div()
                            .id("foliage-atlas-preview")
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(small(
                                "Pending atlas · 2048 × 2048 · Front / Back / Side / Top",
                            ))
                            .child(button(
                                "foliage-atlas-close",
                                "Close atlas",
                                false,
                                cx,
                                |s, cx| {
                                    s.asset_studio_ui.foliage_atlas = None;
                                    cx.notify();
                                },
                            ))
                            .child(
                                div().w(px(340.)).h(px(340.)).bg(rgb(0x303237)).child(
                                    img(open.image.clone())
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Contain),
                                ),
                            ),
                    );
                }
            } else if let Some(why) = &row.issue {
                card = card.child(small(why.clone()));
            } else {
                card = card.child(button(
                    SharedString::from(format!("studio-build-foliage-{item}")),
                    "Build local foliage cards",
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
