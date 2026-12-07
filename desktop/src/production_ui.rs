use crate::{
    LINE, Page, PathAction, Studio, button, glb,
    model_surface::ModelSurface,
    panel,
    production::{self, Route, Slot},
    raster, small, title,
};
use gpui::{Context, Div, Entity, PathPromptOptions, SharedString, div, prelude::*, px, rgb};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct ProductionUi {
    root: Option<PathBuf>,
    route: Route,
    chosen: usize,
    review: Option<Slot>,
    preview: Option<Entity<ModelSurface>>,
    confirm: bool,
    note: Option<String>,
}

enum Job {
    Ingest(Slot, PathBuf),
    Handoff(PathBuf),
    Advance,
    Reopen(usize),
    Preview(Slot),
}
enum Output {
    State(Route, String),
    Preview(Slot, Box<glb::Scene>),
}

impl Studio {
    fn production_scope(&self) -> Option<(PathBuf, String, Vec<String>)> {
        let root = &self.project.as_ref()?.root;
        let ch = self.catalog.selected()?;
        let source = ch
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect();
        Some((ch.path(root), ch.name.clone(), source))
    }

    pub fn open_production(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        self.page = Page::Production;
        self.entry = None;
        self.status = None;
        self.refresh_production(cx);
    }

    fn refresh_production(&mut self, cx: &mut Context<Self>) {
        if let Some((root, _, _)) = self.production_scope() {
            if let Some(surface) = self.production_ui.preview.take() {
                self.retired = Some(surface);
            }
            if self.production_ui.root.as_ref() != Some(&root) {
                self.production_ui = ProductionUi {
                    root: Some(root.clone()),
                    ..Default::default()
                };
            }
            match Route::open(&root) {
                Ok(route) => {
                    self.production_ui.chosen = route.completed;
                    self.production_ui.route = route;
                }
                Err(e) => self.production_ui.note = Some(e),
            }
        }
        cx.notify();
    }

    fn production_job(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.page != Page::Production || self.import_busy || self.chat.busy() {
            return;
        }
        let Some((scope, _, source)) = self.production_scope() else {
            return;
        };
        let root = scope.clone();
        let initial = self.production_ui.route.clone();
        self.entry = None;
        self.production_ui.confirm = false;
        self.status = Some("Working on the selected production files…".into());
        self.import_busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if !matches!(job, Job::Reopen(_)) {
                initial.check_source(&source)?;
            }
            match job {
                Job::Ingest(slot, path) => initial.ingest(&root, slot, &path).map(|s| {
                    Output::State(s, format!("Saved {} as an immutable version.", slot.key()))
                }),
                Job::Handoff(path) => initial.handoff(&root, &path).map(|(s, p)| {
                    Output::State(s, format!("Tripo handoff saved: {}", p.display()))
                }),
                Job::Advance => initial
                    .advance(&root, &source)
                    .map(|s| Output::State(s, "Stage approved.".into())),
                Job::Reopen(phase) => initial.reopen(&root, phase).map(|s| {
                    Output::State(
                        s,
                        "Stage reopened. Later revisions are preserved but need fresh input."
                            .into(),
                    )
                }),
                Job::Preview(slot) => {
                    let a = initial.get(slot).ok_or("That slot is empty.")?;
                    let scene = glb::load_reusing(&a.path(&root), None)?;
                    if !a.matches(&scene.bytes) {
                        return Err("Saved model digest mismatch.".into());
                    }
                    Ok(Output::Preview(slot, Box::new(scene)))
                }
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if s.production_scope().map(|x| x.0).as_ref() != Some(&scope) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Output::State(r, note)) => {
                        if r.completed != s.production_ui.route.completed {
                            s.production_ui.chosen = r.completed;
                        }
                        if r.revision != s.production_ui.route.revision {
                            s.production_ui.review = None;
                            if let Some(surface) = s.production_ui.preview.take() {
                                s.retired = Some(surface);
                            }
                        }
                        s.production_ui.route = r;
                        s.production_ui.note = Some(note);
                    }
                    Ok(Output::Preview(slot, scene)) => {
                        if let Some(surface) = s.production_ui.preview.take() {
                            s.retired = Some(surface);
                        }
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.production_ui.review = Some(slot);
                        s.production_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, guide_view(0.))));
                    }
                    Err(e) => s.production_ui.note = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn production_input(&mut self, slot: Slot, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::Ingest(slot, path), cx);
    }
    pub fn production_handoff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.production_job(Job::Handoff(path), cx);
    }

    fn production_picker(&mut self, slot: Option<Slot>, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let before = self.production_ui.root.clone();
        let phase = self.production_ui.chosen;
        let resp = cx.prompt_for_paths(PathPromptOptions {
            files: slot.is_some(),
            directories: slot.is_none(),
            multiple: false,
            prompt: Some(
                if slot.is_some() {
                    "Select production input"
                } else {
                    "Select a handoff destination folder"
                }
                .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let response = resp.await;
            let _ = entity.update(cx, |s, cx| {
                if s.page != Page::Production
                    || s.production_ui.root != before
                    || s.production_ui.chosen != phase
                {
                    return;
                }
                match response {
                    Ok(Ok(Some(mut p))) if p.len() == 1 => {
                        let path = p.remove(0);
                        if let Some(slot) = slot {
                            s.production_input(slot, path, cx)
                        } else {
                            s.production_handoff(path, cx)
                        }
                    }
                    Ok(Ok(_)) => (),
                    _ => s.show_path(
                        slot.map_or(PathAction::ProductionHandoff, PathAction::ProductionInput),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    fn select_production_stage(&mut self, phase: usize, cx: &mut Context<Self>) {
        if self.import_busy {
            return;
        }
        if let Some(surface) = self.production_ui.preview.take() {
            self.retired = Some(surface);
        }
        self.production_ui.review = None;
        self.production_ui.chosen = phase;
        self.production_ui.confirm = false;
        self.entry = None;
        cx.notify();
    }

    pub fn production_page(&self, cx: &mut Context<Self>) -> Div {
        let Some((root, name, source)) = self.production_scope() else {
            return panel()
                .size_full()
                .p_4()
                .child(title("Production route"))
                .child(small("Open a character inside a managed project first."))
                .child(button(
                    "production-back",
                    "← Characters",
                    true,
                    cx,
                    |s, cx| s.navigate(Page::Characters, cx),
                ));
        };
        let ui = &self.production_ui;
        let phase = ui.chosen.min(production::STEPS.len() - 1);
        let stage = production::STEPS[phase];
        let earlier = phase < ui.route.completed;
        let active = phase == ui.route.completed && phase < production::IMPLEMENTED;
        let mut steps = div()
            .id("production-stages")
            .flex()
            .flex_col()
            .gap_1()
            .min_h_0()
            .overflow_y_scroll();
        for (i, (_, label, owner)) in production::STEPS.iter().enumerate() {
            let status = if i < ui.route.completed {
                "✓"
            } else if i == ui.route.completed {
                "›"
            } else {
                "·"
            };
            steps = steps.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .flex_shrink_0()
                    .bg(rgb(if i == phase { 0x242424 } else { 0x111111 }))
                    .child(button(
                        ("guided-step", i),
                        format!("{status} {:02} {label}", i + 1),
                        i == phase,
                        cx,
                        move |s, cx| s.select_production_stage(i, cx),
                    ))
                    .child(small(if i >= production::IMPLEMENTED {
                        "Pending port"
                    } else {
                        *owner
                    })),
            );
        }
        let mut stage_view = div()
            .id("production-stage-content")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_y_scroll()
            .child(title(stage.1))
            .child(small(format!("{} / {}", stage.2, stage.0)))
            .children(
                ui.note
                    .as_ref()
                    .map(|n| panel().p_2().flex_shrink_0().child(small(n.clone()))),
            );
        if phase >= production::IMPLEMENTED {
            stage_view=stage_view.child(small("This later step is listed for orientation; its production operations are not ported yet."));
        } else if phase == 0 {
            stage_view = stage_view
                .child(small(format!(
                    "{} source references on the character card.",
                    source.len()
                )))
                .child(button(
                    "guided-add-source",
                    "+ Add source reference",
                    false,
                    cx,
                    |s, cx| s.show_path(PathAction::Reference, cx),
                ));
        } else if matches!(phase, 3 | 5) {
            stage_view=stage_view.child(small(if phase==3{
                "The handoff keeps the approved head and body color/depth views separate. Upload them manually in Tripo Studio."
            }else{
                "The handoff contains separate head and body GLB copies. Perform segmentation manually and return both files."
            }))
            .children(active.then(|| div().flex().gap_2()
                .child(button("guided-handoff","Create Tripo handoff",true,cx,|s,cx|s.production_picker(None,cx)))
                .child(button("guided-handoff-path","Choose folder by path",false,cx,|s,cx|s.show_path(PathAction::ProductionHandoff,cx)))));
        } else {
            if matches!(phase, 4 | 6) {
                stage_view=stage_view.child(small("Import one self-contained GLB per slot. If Tripo returns ZIP, unpack it first. Preview files never replace the character's Current model."));
            }
            for slot in production::slots(phase) {
                let file = ui.route.get(slot);
                let mut row = panel()
                    .p_2()
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(small(slot.key()))
                            .child(small(
                                file.map_or_else(|| "No file".into(), |a| a.original.clone()),
                            )),
                    );
                if file.is_some() {
                    row = row.child(button(
                        SharedString::from(format!("preview-{}", slot.key())),
                        "Preview",
                        false,
                        cx,
                        move |s, cx| {
                            if slot.model() {
                                s.production_job(Job::Preview(slot), cx);
                            } else {
                                if let Some(surface) = s.production_ui.preview.take() {
                                    s.retired = Some(surface);
                                }
                                s.production_ui.review = Some(slot);
                                cx.notify();
                            }
                        },
                    ));
                }
                if active && phase != 2 {
                    row = row
                        .child(button(
                            SharedString::from(format!("pick-{}", slot.key())),
                            if file.is_some() {
                                "New version"
                            } else {
                                "Import"
                            },
                            false,
                            cx,
                            move |s, cx| s.production_picker(Some(slot), cx),
                        ))
                        .child(button(
                            SharedString::from(format!("path-{}", slot.key())),
                            "By path",
                            false,
                            cx,
                            move |s, cx| s.show_path(PathAction::ProductionInput(slot), cx),
                        ));
                }
                stage_view = stage_view.child(row);
            }
            if let Some(current) = ui.review
                && let Some(file) = ui.route.get(current)
            {
                let pane = if let Some(preview) = &ui.preview {
                    let mut bar = div().flex().gap_2();
                    for (id, label, yaw) in [
                        ("front", "Front", 0.),
                        ("side", "Side", std::f32::consts::FRAC_PI_2),
                        ("back", "Back", std::f32::consts::PI),
                    ] {
                        bar = bar.child(button(id, label, false, cx, move |s, cx| {
                            if let Some(preview) = &s.production_ui.preview {
                                preview.update(cx, |p, cx| p.set_view(guide_view(yaw), false, cx));
                            }
                        }));
                    }
                    panel()
                        .p_2()
                        .gap_2()
                        .child(bar)
                        .child(div().h(px(310.)).bg(rgb(0x171717)).child(preview.clone()))
                } else {
                    panel().p_2().child(div().h(px(210.)).child(Self::photo(
                        Some(file.path(&root)),
                        "Image unavailable",
                        false,
                    )))
                };
                stage_view = stage_view.child(pane.flex_shrink_0());
            }
        }
        let can_advance = active && !matches!(phase, 3 | 5);
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .child(
                panel()
                    .p_3()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(title(format!("Production route · {name}")))
                            .child(button(
                                "guided-back",
                                "← Characters",
                                false,
                                cx,
                                |s, cx| s.navigate(Page::Characters, cx),
                            )),
                    )
                    .child(small(format!(
                        "{} of 16 stages complete · Local production files",
                        ui.route.completed
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(panel().w(px(250.)).flex_shrink_0().min_h_0().child(steps))
                    .child(panel().flex_1().min_w_0().min_h_0().p_2().child(stage_view)),
            )
            .children((earlier || can_advance).then(|| {
                div()
                    .flex()
                    .gap_2()
                    .p_2()
                    .items_center()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .children(can_advance.then(|| {
                        button(
                            "guided-advance",
                            if phase == 2 {
                                "Approve images"
                            } else {
                                "Confirm stage"
                            },
                            true,
                            cx,
                            |s, cx| s.production_job(Job::Advance, cx),
                        )
                    }))
                    .children(earlier.then(|| {
                        button(
                            "guided-reopen",
                            if ui.confirm {
                                "Confirm reopen and reset later stages"
                            } else {
                                "Reopen completed stage"
                            },
                            false,
                            cx,
                            move |s, cx| {
                                if s.production_ui.confirm {
                                    s.production_job(Job::Reopen(phase), cx);
                                } else {
                                    s.production_ui.confirm = true;
                                    cx.notify();
                                }
                            },
                        )
                    }))
            }))
    }
}

fn guide_view(yaw: f32) -> raster::View {
    raster::View {
        yaw,
        pitch: 0.,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
