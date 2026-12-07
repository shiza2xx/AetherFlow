use crate::{
    Page, PathAction, Studio,
    asset_layout::{Edit, Layouts, Snap, Transform},
    asset_sets::Book,
    button, glb,
    model_surface::ModelSurface,
    panel, raster, small, title,
};
use gpui::{Context, Div, Entity, SharedString, div, prelude::*, px, relative, rgb};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct LayoutUi {
    pub open: bool,
    set: String,
    revision: u64,
    sources: Book,
    layouts: Layouts,
    selected: Option<u32>,
    preview: Option<Entity<ModelSurface>>,
}
enum Job {
    Edit(Edit),
    Preview,
    Export(PathBuf),
    ExportGlb(PathBuf),
}
enum Output {
    Saved(Layouts, Option<u32>),
    Preview(Box<glb::Scene>),
    Exported(PathBuf),
    ExportedGlb(PathBuf),
}

impl Studio {
    pub fn open_asset_layout(&mut self, set: String, revision: u64, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.catalog_root.as_ref() else {
            return;
        };
        let result = Book::open(root).and_then(|sources| {
            sources.snapshot(&set, revision)?;
            Ok((sources, Layouts::open(root)?))
        });
        match result {
            Ok((sources, layouts)) => {
                self.clear_layout_preview();
                let selected = layouts
                    .get(&set, revision)
                    .and_then(|l| l.instances.first())
                    .map(|i| i.id);
                self.layout_ui = LayoutUi {
                    open: true,
                    set,
                    revision,
                    sources,
                    layouts,
                    selected,
                    preview: None,
                };
                self.entry = None;
                self.status = None;
            }
            Err(e) => self.status = Some(e),
        }
        cx.notify();
    }

    fn clear_layout_preview(&mut self) {
        if let Some(surface) = self.layout_ui.preview.take() {
            self.retired = Some(surface);
        }
    }
    pub fn write_layout_transform(&mut self, id: u32, text: &str, cx: &mut Context<Self>) {
        match Transform::parse(text) {
            Ok(t) => self.layout_job(Job::Edit(Edit::Transform(id, t)), cx),
            Err(e) => {
                self.status = Some(e);
                cx.notify();
            }
        }
    }
    pub fn export_asset_layout(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        self.layout_job(Job::Export(target), cx);
    }

    pub fn export_scene_glb(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        self.layout_job(Job::ExportGlb(target), cx);
    }

    fn layout_job(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.page != Page::Assets || !self.layout_ui.open || self.import_busy || self.chat.busy()
        {
            return;
        }
        let Some(root) = self.catalog_root.clone() else {
            return;
        };
        let origin = root.clone();
        let set = self.layout_ui.set.clone();
        let revision = self.layout_ui.revision;
        let layouts = self.layout_ui.layouts.clone();
        self.entry = None;
        self.status = Some(
            match &job {
                Job::Edit(_) => "Saving scene layout…",
                Job::Preview => "Reading frozen GLBs and building 3D preview…",
                Job::Export(_) => "Writing and validating the layout package…",
                Job::ExportGlb(_) => "Writing and independently reopening the combined GLB…",
            }
            .into(),
        );
        self.import_busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match job {
                Job::Edit(edit) => {
                    let (next, id) = layouts.edit(&root, &set, revision, edit)?;
                    Ok::<_, String>(Output::Saved(next, id))
                }
                Job::Preview => {
                    if Layouts::open(&root)? != layouts {
                        return Err("Layout changed. Reload before previewing.".into());
                    }
                    let row = layouts.get(&set, revision).ok_or("Place a model first.")?;
                    Ok(Output::Preview(Box::new(row.preview(&root)?)))
                }
                Job::Export(path) => layouts
                    .export(&root, &set, revision, &path)
                    .map(Output::Exported),
                Job::ExportGlb(path) => layouts
                    .export_scene_glb(&root, &set, revision, &path)
                    .map(Output::ExportedGlb),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                if !s.layout_ui.open || s.catalog_root.as_ref() != Some(&origin) {
                    cx.notify();
                    return;
                }
                s.status = match result {
                    Ok(Output::Saved(next, id)) => {
                        s.layout_ui.layouts = next;
                        let row = s
                            .layout_ui
                            .layouts
                            .get(&s.layout_ui.set, s.layout_ui.revision);
                        s.layout_ui.selected = id.or_else(|| {
                            s.layout_ui
                                .selected
                                .filter(|i| row.is_some_and(|r| r.instance(*i).is_some()))
                        });
                        s.clear_layout_preview();
                        None
                    }
                    Ok(Output::Preview(scene)) => {
                        s.clear_layout_preview();
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.layout_ui.preview =
                            Some(cx.new(|_| ModelSurface::new(scene, view(0.65, 0.28))));
                        None
                    }
                    Ok(Output::Exported(path)) => Some(format!(
                        "Verified layout package exported: {}",
                        path.display()
                    )),
                    Ok(Output::ExportedGlb(path)) => {
                        Some(format!("Verified scene.glb saved in {}", path.display()))
                    }
                    Err(e) => Some(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn asset_layout_page(&self, cx: &mut Context<Self>) -> Div {
        let ui = &self.layout_ui;
        let mut page = div().flex().flex_col().size_full().gap_2().child(
            panel()
                .p_2()
                .gap_2()
                .flex_row()
                .items_center()
                .child(button(
                    "back-to-set",
                    "← Frozen set",
                    false,
                    cx,
                    |s, cx| {
                        if !s.import_busy {
                            s.clear_layout_preview();
                            s.layout_ui.open = false;
                            s.entry = None;
                            s.status = None;
                            cx.notify();
                        }
                    },
                ))
                .child(small("Static layout · glTF right-handed · +Y up · metres"))
                .child(button("reload-layout", "Reload", false, cx, |s, cx| {
                    s.open_asset_layout(s.layout_ui.set.clone(), s.layout_ui.revision, cx);
                })),
        );
        let row = ui.layouts.get(&ui.set, ui.revision);
        let snap = ui.sources.snapshot(&ui.set, ui.revision);
        let Ok(snap) = snap else {
            return page.child(small("The frozen source revision is not available."));
        };
        let mut library = panel()
            .w(px(208.))
            .min_h_0()
            .flex_shrink_0()
            .p_2()
            .gap_2()
            .child(title("Source parts"))
            .child(small(format!("Frozen R{}", ui.revision)));
        let mut parts = div()
            .id("layout-parts")
            .flex()
            .flex_col()
            .gap_1()
            .min_h_0()
            .overflow_y_scroll();
        for p in &snap.parts {
            let id = p.asset.clone();
            parts = parts.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .p_1()
                    .bg(rgb(0x171717))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(small(p.name.clone())),
                    )
                    .child(button(
                        SharedString::from(format!("place-{id}")),
                        "Place",
                        false,
                        cx,
                        move |s, cx| s.layout_job(Job::Edit(Edit::Add(id.clone())), cx),
                    )),
            );
        }
        library = library.child(parts);
        let mut entries = div()
            .id("layout-instance-list")
            .flex()
            .flex_col()
            .gap_1()
            .min_h_0()
            .overflow_y_scroll();
        if let Some(r) = row {
            for i in &r.instances {
                let name = snap
                    .parts
                    .iter()
                    .find(|p| p.asset == i.asset)
                    .map(|p| p.name.as_str())
                    .unwrap_or("Missing source");
                let id = i.id;
                entries = entries.child(button(
                    ("layout-instance", id as usize),
                    format!("#{id:02} {name}"),
                    ui.selected == Some(id),
                    cx,
                    move |s, cx| s.select_layout_instance(id, cx),
                ));
            }
        }
        if row.is_none_or(|r| r.instances.is_empty()) {
            entries = entries.child(small("No placements yet."));
        }
        library = library.child(title("Instances")).child(entries.flex_1());

        let name = ui
            .sources
            .get(&ui.set)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let mut viewport = panel()
            .id("layout-workspace")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_2()
            .child(title(format!("{name} · R{}", ui.revision)));
        let grid = row.map_or(Snap::default(), |r| r.snap);
        viewport = viewport
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(button(
                        "toggle-layout-grid",
                        if grid.metres == 0. {
                            "Grid: off".into()
                        } else {
                            format!("Grid: {} m", grid.metres)
                        },
                        false,
                        cx,
                        move |s, cx| {
                            s.layout_job(
                                Job::Edit(Edit::SetSnap(Snap {
                                    metres: match grid.metres {
                                        0. => 0.25,
                                        0.25 => 0.5,
                                        0.5 => 1.,
                                        _ => 0.,
                                    },
                                    ..grid
                                })),
                                cx,
                            )
                        },
                    ))
                    .child(button(
                        "toggle-layout-angle",
                        if grid.angle_deg == 0. {
                            "Angle: off".into()
                        } else {
                            format!("Angle: {}°", grid.angle_deg)
                        },
                        false,
                        cx,
                        move |s, cx| {
                            s.layout_job(
                                Job::Edit(Edit::SetSnap(Snap {
                                    angle_deg: match grid.angle_deg {
                                        0. => 15.,
                                        15. => 45.,
                                        45. => 90.,
                                        _ => 0.,
                                    },
                                    ..grid
                                })),
                                cx,
                            )
                        },
                    ))
                    .children(row.filter(|r| !r.instances.is_empty()).map(|_| {
                        button(
                            "preview-layout",
                            "Preview 3D",
                            ui.preview.is_some(),
                            cx,
                            |s, cx| s.layout_job(Job::Preview, cx),
                        )
                    }))
                    .children(row.filter(|r| !r.instances.is_empty()).map(|_| {
                        button(
                            "export-layout",
                            "Export layout + GLBs",
                            false,
                            cx,
                            |s, cx| {
                                if !s.import_busy {
                                    s.show_path(PathAction::AssetLayoutExport, cx);
                                }
                            },
                        )
                    }))
                    .children(row.filter(|r| !r.instances.is_empty()).map(|_| {
                        button(
                            "export-combined-layout-glb",
                            "Export combined GLB",
                            false,
                            cx,
                            |s, cx| {
                                if !s.import_busy {
                                    s.show_path(PathAction::AssetSceneGlbExport, cx);
                                }
                            },
                        )
                    })),
            )
            .child(small(
                "Each edit is saved immediately. Placement uses the source GLB origin.",
            ));

        if let Some(i) = ui.selected.and_then(|id| row.and_then(|r| r.instance(id))) {
            let id = i.id;
            let t = i.transform;
            let step = if grid.metres > 0. { grid.metres } else { 0.25 };
            let mut nudges = div().flex().flex_wrap().gap_1().items_center();
            for (name, axis, offset) in [
                ("-X", 0, -step),
                ("+X", 0, step),
                ("-Y", 1, -step),
                ("+Y", 1, step),
                ("-Z", 2, -step),
                ("+Z", 2, step),
            ] {
                nudges = nudges.child(button(name, name, false, cx, move |s, cx| {
                    let mut moved = t;
                    moved.translation[axis] += offset;
                    s.layout_job(Job::Edit(Edit::Transform(id, moved)), cx);
                }));
            }
            viewport = viewport.child(
                panel()
                    .p_2()
                    .gap_1()
                    .child(title(format!("Instance #{id:02}")))
                    .child(small(format!(
                        "XYZ {:.2}  {:.2}  {:.2} m · Rotation {:.1}°  {:.1}°  {:.1}° · Scale {:.3}",
                        t.translation[0],
                        t.translation[1],
                        t.translation[2],
                        t.rotation_deg[0],
                        t.rotation_deg[1],
                        t.rotation_deg[2],
                        t.scale
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(button(
                                "layout-inspector-transform",
                                "Edit transform",
                                true,
                                cx,
                                move |s, cx| {
                                    if !s.import_busy {
                                        s.show_path(PathAction::AssetLayoutTransform(id), cx);
                                    }
                                },
                            ))
                            .child(button(
                                "layout-inspector-duplicate",
                                "Duplicate",
                                false,
                                cx,
                                move |s, cx| s.layout_job(Job::Edit(Edit::Duplicate(id)), cx),
                            ))
                            .child(button(
                                "layout-inspector-remove",
                                "Remove instance",
                                false,
                                cx,
                                move |s, cx| s.layout_job(Job::Edit(Edit::Remove(id)), cx),
                            )),
                    )
                    .child(nudges),
            );
        }

        if let Some(surface) = &ui.preview {
            let mut cameras = div().flex().flex_wrap().gap_1().child(button(
                "layout-pivot-map",
                "Pivot map",
                false,
                cx,
                |s, cx| {
                    if !s.import_busy {
                        s.clear_layout_preview();
                        cx.notify();
                    }
                },
            ));
            for (id, name, yaw, pitch) in [
                ("front", "Front", 0., 0.),
                ("side", "Side", std::f32::consts::FRAC_PI_2, 0.),
                ("back", "Back", std::f32::consts::PI, 0.),
                ("iso", "Oblique", 0.65, 0.28),
            ] {
                cameras = cameras.child(button(id, name, false, cx, move |s, cx| {
                    if let Some(surface) = &s.layout_ui.preview {
                        surface.update(cx, |p, cx| p.set_view(view(yaw, pitch), false, cx));
                    }
                }));
            }
            viewport = viewport
                .child(cameras)
                .child(div().h(px(360.)).flex_shrink_0().child(surface.clone()));
        } else {
            let extent = row
                .map_or(1., |r| {
                    r.instances.iter().fold(1.0_f32, |e, i| {
                        e.max(i.transform.translation[0].abs())
                            .max(i.transform.translation[2].abs())
                    })
                })
                .ceil();
            let extent = (extent * 1.25).max(1.);
            let mut graph = div()
                .relative()
                .w(px(220.))
                .h(px(220.))
                .flex_shrink_0()
                .border_1()
                .border_color(rgb(0x393939))
                .bg(rgb(0x141414))
                .child(
                    div()
                        .absolute()
                        .left(relative(0.5))
                        .top_0()
                        .h_full()
                        .w(px(1.))
                        .bg(rgb(0x626262)),
                )
                .child(
                    div()
                        .absolute()
                        .top(relative(0.5))
                        .left_0()
                        .w_full()
                        .h(px(1.))
                        .bg(rgb(0x626262)),
                )
                .child(
                    div()
                        .absolute()
                        .right_1()
                        .top(relative(0.5))
                        .child(small("+X")),
                )
                .child(
                    div()
                        .absolute()
                        .left(relative(0.5))
                        .bottom_1()
                        .child(small("+Z")),
                )
                .child(
                    div()
                        .absolute()
                        .left(relative(0.5))
                        .top(relative(0.5))
                        .child(small("0")),
                );
            let minor = if grid.metres > 0. { grid.metres } else { 1. };
            let increment = minor * (extent / (minor * 8.)).ceil().max(1.);
            for k in -8..=8 {
                if k == 0 {
                    continue;
                }
                let p = 0.5 + 0.46 * k as f32 * increment / extent;
                if !(0.04..=0.96).contains(&p) {
                    continue;
                }
                graph = graph
                    .child(
                        div()
                            .absolute()
                            .left(relative(p))
                            .top_0()
                            .h_full()
                            .w(px(1.))
                            .bg(rgb(0x262626)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(relative(p))
                            .left_0()
                            .w_full()
                            .h(px(1.))
                            .bg(rgb(0x262626)),
                    );
            }
            if let Some(r) = row {
                for i in &r.instances {
                    let id = i.id;
                    let x = 0.5 + 0.46 * i.transform.translation[0] / extent;
                    let z = 0.5 + 0.46 * i.transform.translation[2] / extent;
                    graph = graph.child(div().absolute().left(relative(x)).top(relative(z)).child(
                        button(
                            ("layout-map", id as usize),
                            format!("#{id}"),
                            ui.selected == Some(id),
                            cx,
                            move |s, cx| s.select_layout_instance(id, cx),
                        ),
                    ));
                }
            }
            viewport = viewport
                .child(small(format!(
                    "Pivot map · X/Z · {increment:.2} m grid lines · Y height shown above"
                )))
                .child(graph);
        }
        page = page.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap_2()
                .child(library)
                .child(viewport),
        );
        page
    }

    fn select_layout_instance(&mut self, id: u32, cx: &mut Context<Self>) {
        if !self.import_busy {
            self.layout_ui.selected = Some(id);
            self.status = None;
            self.entry = None;
            cx.notify();
        }
    }
}

fn view(yaw: f32, pitch: f32) -> raster::View {
    raster::View {
        yaw,
        pitch,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
