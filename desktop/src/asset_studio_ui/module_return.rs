use super::*;
use crate::{model_surface::ModelSurface, raster};
use asset_studio_jobs::{
    Stage,
    catalog::{
        Decision,
        image_roles::module_return::{self, Binding, ReviewKey},
    },
};
use gpui::{
    Entity, ExternalPaths, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollDelta,
    ScrollWheelEvent, Subscription, rgb,
};
use std::path::Path;

pub(super) struct ModulePreviewUi {
    name: String,
    model_name: String,
    surface: Entity<ModelSurface>,
    key: ReviewKey,
    _frame_observer: Subscription,
    view: raster::View,
    drag: Option<Point<Pixels>>,
}

impl Studio {
    fn scope_matches(&self, root: &Path, pid: &str, draft: &Draft) -> bool {
        self.page == Page::Assets
            && draft.stage == Stage::Geometry
            && self
                .project
                .as_ref()
                .is_some_and(|p| p.root == root && p.info.id == pid)
            && self.asset_studio_ui.selected.as_ref() == Some(draft)
    }

    fn pick_module_glb(&mut self, shown: Binding, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.scope_matches(&root, &pid, &expected)
        {
            return;
        }
        let ticket = Arc::new(());
        self.asset_studio_ui.picker = Some(ticket.clone());
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose one module GLB".into()),
        });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let paths = picker.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .asset_studio_ui
                    .picker
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &ticket))
                {
                    return;
                }
                s.asset_studio_ui.picker = None;
                if !s.scope_matches(&root, &pid, &expected) {
                    cx.notify();
                    return;
                }
                match paths {
                    Ok(Ok(Some(mut items))) if items.len() == 1 => {
                        s.import_module_glb(root, pid, expected, shown, items.remove(0), cx);
                    }
                    Ok(Ok(None)) => (),
                    Ok(Ok(Some(_))) => s.status = Some("Choose exactly one module GLB.".into()),
                    _ => s.status = Some("Cannot open the local module GLB chooser.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_module_glb(
        &mut self,
        root: &Path,
        pid: &str,
        draft: &Draft,
        shown: &Binding,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.asset_studio_ui.open
            || !self.scope_matches(root, pid, draft)
            || !self
                .asset_studio_ui
                .module_rows
                .iter()
                .any(|r| r.binding.as_ref() == Some(shown))
        {
            return;
        }
        let [path] = paths.paths() else {
            self.status = Some("Drop exactly one GLB into this module.".into());
            cx.notify();
            return;
        };
        self.import_module_glb(
            root.to_path_buf(),
            pid.into(),
            draft.clone(),
            shown.clone(),
            path.clone(),
            cx,
        );
    }

    fn import_module_glb(
        &mut self,
        root: PathBuf,
        pid: String,
        expected: Draft,
        binding: Binding,
        source: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.import_busy = true;
        self.status = Some("Verifying the module and its accepted references…".into());
        cx.notify();
        let target = (root.clone(), pid.clone(), expected.clone());
        let task = cx.background_executor().spawn(async move {
            let (saved, added) = module_return::import(&root, &pid, &expected, &binding, &source)?;
            let rows = module_return::rows(&root, &pid, &saved).unwrap_or_default();
            Ok::<_, String>((saved, added, rows))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.scope_matches(&target.0, &target.1, &target.2) {
                    match result {
                        Ok((saved, added, rows)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.module_rows = rows;
                            s.status = Some(
                                if added {
                                    "Module GLB saved as pending. Nothing approved."
                                } else {
                                    "This exact module GLB is already registered for these references."
                                }
                                .into(),
                            );
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_module_preview(&mut self, shown: ReviewKey, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, &self.asset_studio_ui.selected) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.scope_matches(&root, &pid, &expected)
        {
            return;
        }
        self.asset_studio_ui.module_preview = None;
        self.import_busy = true;
        self.status = Some("Verifying the pending module for 3D review…".into());
        cx.notify();
        let target = (root.clone(), pid.clone(), expected.clone());
        let key = shown.clone();
        let task = cx
            .background_executor()
            .spawn(async move { module_return::preview(&root, &pid, &expected, &shown) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.asset_studio_ui.open && s.scope_matches(&target.0, &target.1, &target.2) {
                    match result {
                        Ok(loaded) => {
                            let model_name = loaded.model.name.clone();
                            let surface_model = Arc::new(loaded.model);
                            let view = module_view(0., 0.);
                            let surface = cx.new(|_| ModelSurface::new_review(surface_model, view));
                            let observed_key = key.clone();
                            let mut reported = false;
                            let frame_observer = cx.observe(&surface, move |s, rendered, cx| {
                                if !reported
                                    && rendered.read(cx).review_frame_ready()
                                    && s.asset_studio_ui.module_preview.as_ref().is_some_and(|p| {
                                        p.key == observed_key
                                            && p.surface.entity_id() == rendered.entity_id()
                                    })
                                {
                                    reported = true;
                                    cx.notify();
                                }
                            });
                            s.asset_studio_ui.module_preview = Some(ModulePreviewUi {
                                name: loaded.name,
                                model_name,
                                surface,
                                key,
                                _frame_observer: frame_observer,
                                view,
                                drag: None,
                            });
                        }
                        Err(why) => {
                            s.status = Some(format!("Pending module preview unavailable: {why}"))
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn decide_module(
        &mut self,
        key: ReviewKey,
        surface: gpui::EntityId,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(draft), Some(preview)) = (
            &self.project,
            &self.asset_studio_ui.selected,
            &self.asset_studio_ui.module_preview,
        ) else {
            return;
        };
        let (root, pid, expected) = (project.root.clone(), project.info.id.clone(), draft.clone());
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !self.asset_studio_ui.open
            || !self.scope_matches(&root, &pid, &expected)
            || preview.key != key
            || preview.surface.entity_id() != surface
            || (matches!(decision, Decision::Accept)
                && !preview.surface.read(cx).review_frame_ready())
        {
            return;
        }
        self.import_busy = true;
        self.status = Some("Verifying this module before saving the decision…".into());
        cx.notify();
        let target = (root.clone(), pid.clone(), expected.clone());
        let task = cx.background_executor().spawn(async move {
            let saved = module_return::review_pending(&root, &pid, &expected, &key, decision)?;
            let rows = module_return::rows(&root, &pid, &saved).unwrap_or_default();
            Ok::<_, String>((saved, rows))
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.asset_studio_ui.open && s.scope_matches(&target.0, &target.1, &target.2) {
                    s.asset_studio_ui.module_preview = None;
                    match result {
                        Ok((saved, rows)) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.module_rows = rows;
                            s.status = Some(match decision {
                                Decision::Accept => "Module candidate accepted.",
                                Decision::Reject => "Module candidate rejected. Existing accepted models were not changed.",
                            }.into());
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn set_module_view(
        &mut self,
        change: impl FnOnce(&mut ModulePreviewUi),
        cx: &mut Context<Self>,
    ) {
        if let Some(preview) = &mut self.asset_studio_ui.module_preview {
            change(preview);
            preview.surface.update(cx, |s, cx| {
                s.set_view(preview.view, preview.drag.is_some(), cx)
            });
            cx.notify();
        }
    }

    fn studio_module_preview(&self, preview: &ModulePreviewUi, cx: &mut Context<Self>) -> Div {
        use std::f32::consts::{FRAC_PI_2, PI};
        let mut controls = div().flex().flex_wrap().gap_1();
        for (i, (label, yaw)) in [("Front", 0.), ("Side", FRAC_PI_2), ("Back", PI)]
            .into_iter()
            .enumerate()
        {
            controls = controls.child(button(
                ("module-view", i),
                label,
                preview.view.yaw == yaw && preview.view.pitch == 0.,
                cx,
                move |s, cx| {
                    s.set_module_view(
                        |p| {
                            p.drag = None;
                            p.view = module_view(yaw, 0.);
                        },
                        cx,
                    )
                },
            ));
        }
        controls = controls.child(button(
            "module-preview-close",
            "Close preview",
            false,
            cx,
            |s, cx| {
                s.asset_studio_ui.module_preview = None;
                cx.notify();
            },
        ));
        let surface_id = preview.surface.entity_id();
        let seen = preview.surface.read(cx).review_frame_ready();
        let mut decisions = div().flex().flex_wrap().gap_1();
        if self.import_busy || self.chat.busy() {
            decisions = decisions.child(small("Saving decision…"));
        } else {
            if seen {
                let key = preview.key.clone();
                decisions = decisions.child(button(
                    "module-review-accept",
                    "Accept candidate",
                    true,
                    cx,
                    move |s, cx| s.decide_module(key.clone(), surface_id, Decision::Accept, cx),
                ));
            } else {
                decisions = decisions.child(
                    div()
                        .px_2()
                        .py_1()
                        .border_1()
                        .border_color(rgb(0x3c3c3c))
                        .text_size(px(12.))
                        .text_color(rgb(0x818181))
                        .child("Accept candidate"),
                );
            }
            let key = preview.key.clone();
            decisions = decisions.child(button(
                "module-review-reject",
                "Reject",
                false,
                cx,
                move |s, cx| s.decide_module(key.clone(), surface_id, Decision::Reject, cx),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(format!("Model review · {}", preview.name)))
            .child(small(format!(
                "{} · Pending review{}",
                preview.model_name,
                if seen {
                    ""
                } else {
                    " · Bring the model into view to accept"
                }
            )))
            .child(controls)
            .child(decisions)
            .child(
                div()
                    .id("module-review-surface")
                    .h(px(396.))
                    .w_full()
                    .overflow_hidden()
                    .bg(rgb(0x171717))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, event: &MouseDownEvent, _, cx| {
                            s.set_module_view(|p| p.drag = Some(event.position), cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| s.set_module_view(|p| p.drag = None, cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| s.set_module_view(|p| p.drag = None, cx)),
                    )
                    .on_mouse_move(cx.listener(|s, event: &MouseMoveEvent, _, cx| {
                        if !s
                            .asset_studio_ui
                            .module_preview
                            .as_ref()
                            .is_some_and(|p| p.drag.is_some())
                        {
                            return;
                        }
                        s.set_module_view(
                            |p| {
                                if !event.dragging() {
                                    p.drag = None;
                                    return;
                                }
                                let Some(last) = p.drag.replace(event.position) else {
                                    return;
                                };
                                let d = event.position - last;
                                if event.modifiers.shift {
                                    p.view.pan = (p.view.pan
                                        + glam::Vec2::new(f32::from(d.x), f32::from(d.y)) * 0.002)
                                        .clamp(glam::Vec2::splat(-3.), glam::Vec2::splat(3.));
                                } else {
                                    p.view.yaw = (p.view.yaw - f32::from(d.x) * 0.01)
                                        .rem_euclid(std::f32::consts::TAU);
                                    p.view.pitch =
                                        (p.view.pitch + f32::from(d.y) * 0.009).clamp(-1.45, 1.45);
                                }
                            },
                            cx,
                        );
                    }))
                    .on_scroll_wheel(cx.listener(move |s, event: &ScrollWheelEvent, _, cx| {
                        let delta = match event.delta {
                            ScrollDelta::Pixels(p) => f32::from(p.y) * 0.006,
                            ScrollDelta::Lines(p) => p.y * 0.16,
                        };
                        let Some(preview) = &s.asset_studio_ui.module_preview else {
                            return;
                        };
                        if delta == 0.
                            || !delta.is_finite()
                            || preview.surface.entity_id() != surface_id
                            || !preview.surface.read(cx).review_zoom_enabled()
                        {
                            return;
                        }
                        // Also consume at the zoom limits; never move the page
                        // underneath a user who is examining a visible model.
                        cx.stop_propagation();
                        let zoom = (preview.view.zoom * delta.clamp(-2., 2.).exp()).clamp(0.35, 7.);
                        if preview.view.zoom == zoom {
                            return;
                        }
                        s.set_module_view(|p| p.view.zoom = zoom, cx);
                    }))
                    .child(preview.surface.clone()),
            )
            .child(small("Drag to orbit. Shift + drag to pan. Scroll to zoom."))
    }

    pub(super) fn studio_module_returns(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = div().flex().flex_col().gap_2();
        let rows = &self.asset_studio_ui.module_rows;
        if rows.is_empty() {
            return panel;
        }
        panel = panel.child(title("Individual geometry"));
        let target = self
            .project
            .as_ref()
            .zip(self.asset_studio_ui.selected.as_ref());
        for (index, row) in rows.iter().enumerate() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(small(row.name.clone()));
            if let Some(name) = &row.pending_name {
                section = section.child(small(if row.damaged {
                    format!("Saved pending GLB failed verification: {name}")
                } else {
                    format!("Pending review: {name}")
                }));
            } else if let Some(shown) = &row.binding {
                let shown = shown.clone();
                section = section
                    .child(small("Drop one GLB here or choose a file."))
                    .child(div().flex().child(button(
                        ("studio-return-module", index),
                        "Choose module GLB",
                        false,
                        cx,
                        move |s, cx| s.pick_module_glb(shown.clone(), cx),
                    )));
            } else if row.accepted_name.is_none() {
                section = section.child(small(
                    "Accept the matching Front and export current photos to import this module.",
                ));
            }
            if let Some(name) = &row.accepted_name {
                section = section.child(small(if row.accepted_damaged {
                    format!("Saved accepted GLB failed verification: {name}")
                } else {
                    format!("Accepted: {name}")
                }));
            }
            if row.rejected > 0 {
                section = section.child(small(format!(
                    "{} rejected model(s) kept in history",
                    row.rejected
                )));
            }
            if let Some(shown) = &row.review {
                let shown = shown.clone();
                section = section.child(div().flex().child(button(
                    ("studio-review-module", index),
                    "Review model",
                    false,
                    cx,
                    move |s, cx| s.open_module_preview(shown.clone(), cx),
                )));
            }
            if row.earlier > 0 {
                section = section.child(small(format!(
                    "{} earlier model(s) kept in history",
                    row.earlier
                )));
            }
            if let (Some(shown), Some((project, draft))) = (&row.binding, target) {
                let (root, pid, draft, shown) = (
                    project.root.clone(),
                    project.info.id.clone(),
                    draft.clone(),
                    shown.clone(),
                );
                panel = panel.child(section.id(("studio-module-drop", index)).on_drop(
                    cx.listener(move |s, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        s.drop_module_glb(&root, &pid, &draft, &shown, paths, cx);
                    }),
                ));
            } else {
                panel = panel.child(section);
            }
        }
        if let Some(preview) = &self.asset_studio_ui.module_preview {
            panel = panel.child(self.studio_module_preview(preview, cx));
        }
        panel
    }
}

fn module_view(yaw: f32, pitch: f32) -> raster::View {
    raster::View {
        yaw,
        pitch,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
