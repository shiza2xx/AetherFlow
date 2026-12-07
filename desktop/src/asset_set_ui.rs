use crate::{
    Page, PathAction, Studio, asset_sets::Book, button, glb, model_surface::ModelSurface, panel,
    raster, small, title,
};
use gpui::{Context, Div, Entity, SharedString, div, prelude::*, px, rgb};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct SetsUi {
    pub open: bool,
    book: Book,
    selected: Option<String>,
    revision: Option<u64>,
    preview: Option<Entity<ModelSurface>>,
    shown_model: Option<String>,
}

enum Job {
    Create(String),
    Toggle(String),
    Freeze,
    Preview(String),
    Export(PathBuf),
}

enum Output {
    Saved(Book, Option<String>, String),
    Frozen(Book, u64),
    Preview(String, Box<glb::Scene>),
    Exported(PathBuf),
}

impl Studio {
    pub fn open_asset_sets(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.catalog_root.as_ref() else {
            return;
        };
        match (Book::open(root), crate::assets_catalog::Catalog::open(root)) {
            (Ok(book), Ok(catalog)) => {
                self.assets = catalog;
                self.asset_reviews = self.assets.summaries(root);
                let selected = self
                    .sets_ui
                    .selected
                    .as_ref()
                    .filter(|id| book.get(id).is_ok())
                    .cloned()
                    .or_else(|| book.sets.first().map(|s| s.id.clone()));
                self.sets_ui = SetsUi {
                    open: true,
                    book,
                    selected,
                    ..Default::default()
                };
                self.asset_set_latest();
                self.entry = None;
                self.status = None;
            }
            (Err(e), _) | (_, Err(e)) => self.status = Some(e),
        }
        cx.notify();
    }

    fn asset_set_latest(&mut self) {
        self.sets_ui.revision = self
            .sets_ui
            .selected
            .as_ref()
            .and_then(|id| self.sets_ui.book.get(id).ok())
            .and_then(|set| set.revisions.last().map(|r| r.number));
        self.clear_set_preview();
    }

    fn clear_set_preview(&mut self) {
        if let Some(preview) = self.sets_ui.preview.take() {
            self.retired = Some(preview);
        }
        self.sets_ui.shown_model = None;
    }

    pub fn create_asset_set(&mut self, name: String, cx: &mut Context<Self>) {
        self.set_job(Job::Create(name), cx);
    }
    pub fn export_asset_set(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.set_job(Job::Export(path), cx);
    }

    fn set_job(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.page != Page::Assets || !self.sets_ui.open || self.import_busy || self.chat.busy() {
            return;
        }
        let Some(root) = self.catalog_root.clone() else {
            return;
        };
        let origin = root.clone();
        let selected = self.sets_ui.selected.clone();
        let number = self.sets_ui.revision;
        if selected.is_none() && !matches!(job, Job::Create(_)) {
            return;
        }
        let book = self.sets_ui.book.clone();
        let catalog = self.assets.clone();
        self.entry = None;
        self.status = Some(
            match &job {
                Job::Freeze => "Checking approved files and freezing the set…",
                Job::Export(_) => "Writing and verifying the set package…",
                Job::Preview(_) => "Checking and opening the frozen GLB…",
                _ => "Saving asset set…",
            }
            .into(),
        );
        self.import_busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if let Job::Create(name) = job {
                let (next, id) = book.create(&root, &name)?;
                return Ok::<_, String>(Output::Saved(next, Some(id), "Asset set created.".into()));
            }
            let id = selected.ok_or("Choose an asset set.")?;
            match job {
                Job::Toggle(asset) => book.toggle(&root, &id, &asset).map(|b| {
                    Output::Saved(
                        b,
                        None,
                        "Draft updated. Frozen revisions are unchanged.".into(),
                    )
                }),
                Job::Freeze => {
                    let b = book.freeze(&root, &catalog, &id)?;
                    let n = b
                        .get(&id)?
                        .revisions
                        .last()
                        .ok_or("Missing frozen revision.")?
                        .number;
                    Ok(Output::Frozen(b, n))
                }
                Job::Preview(asset) => {
                    let snap = book.snapshot(&id, number.ok_or("Select a frozen revision.")?)?;
                    let p = snap
                        .parts
                        .iter()
                        .find(|p| p.asset == asset)
                        .ok_or("Asset is not in this revision.")?;
                    Ok(Output::Preview(asset, Box::new(p.preview(&root)?)))
                }
                Job::Export(path) => book
                    .export(
                        &root,
                        &id,
                        number.ok_or("Select a frozen revision.")?,
                        &path,
                    )
                    .map(Output::Exported),
                Job::Create(_) => unreachable!(),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.import_busy = false;
                if s.catalog_root.as_ref() != Some(&origin) {
                    cx.notify();
                    return;
                }
                s.status = match result {
                    Ok(Output::Saved(book, selected, note)) => {
                        s.sets_ui.book = book;
                        if let Some(id) = selected {
                            s.sets_ui.selected = Some(id);
                            s.asset_set_latest();
                        }
                        Some(note)
                    }
                    Ok(Output::Frozen(book, n)) => {
                        s.sets_ui.book = book;
                        s.sets_ui.revision = Some(n);
                        s.clear_set_preview();
                        Some(format!(
                            "Revision {n} frozen. Its files will not change with the cards."
                        ))
                    }
                    Ok(Output::Preview(asset, scene)) => {
                        s.clear_set_preview();
                        let scene: Arc<glb::Scene> = Arc::from(scene);
                        s.sets_ui.preview = Some(cx.new(|_| ModelSurface::new(scene, view(0.))));
                        s.sets_ui.shown_model = Some(asset);
                        None
                    }
                    Ok(Output::Exported(path)) => {
                        Some(format!("Verified set exported: {}", path.display()))
                    }
                    Err(e) => Some(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn asset_sets_page(&self, cx: &mut Context<Self>) -> Div {
        let ui = &self.sets_ui;
        let mut list = div()
            .id("asset-set-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .overflow_y_scroll();
        for set in &ui.book.sets {
            let id = set.id.clone();
            list = list.child(button(
                SharedString::from(format!("choose-{id}")),
                set.name.clone(),
                ui.selected.as_ref() == Some(&id),
                cx,
                move |s, cx| {
                    if s.import_busy {
                        return;
                    }
                    s.sets_ui.selected = Some(id.clone());
                    s.asset_set_latest();
                    s.entry = None;
                    s.status = None;
                    cx.notify();
                },
            ));
        }
        let left = panel()
            .w(px(208.))
            .flex_shrink_0()
            .min_h_0()
            .gap_2()
            .p_3()
            .child(title("Asset sets"))
            .child(button("new-asset-set", "+ New set", true, cx, |s, cx| {
                if !s.import_busy {
                    s.show_path(PathAction::NewAssetSet, cx);
                }
            }))
            .child(list);
        let mut right = panel()
            .id("asset-set-content")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .p_3();
        if let Some(set) = ui.selected.as_ref().and_then(|id| ui.book.get(id).ok()) {
            right = right.child(title(set.name.clone())).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "asset-set-draft",
                        "Draft",
                        ui.revision.is_none(),
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.sets_ui.revision = None;
                                s.clear_set_preview();
                                s.entry = None;
                                s.status = None;
                                cx.notify();
                            }
                        },
                    ))
                    .children(set.revisions.iter().rev().map(|rev| {
                        let no = rev.number;
                        button(
                            ("asset-set-rev", no as usize),
                            format!("R{no}"),
                            ui.revision == Some(no),
                            cx,
                            move |s, cx| {
                                if !s.import_busy {
                                    s.sets_ui.revision = Some(no);
                                    s.clear_set_preview();
                                    s.entry = None;
                                    s.status = None;
                                    cx.notify();
                                }
                            },
                        )
                        .into_any_element()
                    })),
            );
            if let Some(rev) = ui
                .revision
                .and_then(|n| set.revisions.iter().find(|r| r.number == n))
            {
                let mut members = div().flex().flex_col().gap_1().child(small(format!(
                    "Frozen revision {} · {} {}",
                    rev.number,
                    rev.parts.len(),
                    if rev.parts.len() == 1 {
                        "asset"
                    } else {
                        "assets"
                    }
                )));
                for p in &rev.parts {
                    let id = p.asset.clone();
                    members =
                        members.child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .p_2()
                                .bg(rgb(0x171717))
                                .child(div().min_w_0().flex_1().child(p.name.clone()).child(small(
                                    format!("{} · {}", p.kind.label(), &p.sha256[..12]),
                                )))
                                .child(button(
                                    SharedString::from(format!("asset-set-preview-{id}")),
                                    "Preview",
                                    ui.shown_model.as_ref() == Some(&id),
                                    cx,
                                    move |s, cx| s.set_job(Job::Preview(id.clone()), cx),
                                )),
                        );
                }
                let set_id = set.id.clone();
                let number = rev.number;
                right = right.child(members).child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "asset-set-layout",
                            "Edit layout",
                            false,
                            cx,
                            move |s, cx| s.open_asset_layout(set_id.clone(), number, cx),
                        ))
                        .child(button(
                            "asset-set-export",
                            "Export this revision",
                            true,
                            cx,
                            |s, cx| {
                                if !s.import_busy {
                                    s.show_path(PathAction::AssetSetExport, cx);
                                }
                            },
                        )),
                );
                if let Some(surface) = &ui.preview {
                    let mut controls = div().flex().gap_2().items_center();
                    for (id, label, yaw) in [
                        ("front", "Front", 0.),
                        ("side", "Side", std::f32::consts::FRAC_PI_2),
                        ("back", "Back", std::f32::consts::PI),
                    ] {
                        controls = controls.child(button(id, label, false, cx, move |s, cx| {
                            if let Some(surface) = &s.sets_ui.preview {
                                surface.update(cx, |p, cx| p.set_view(view(yaw), false, cx));
                            }
                        }));
                    }
                    right = right
                        .child(controls)
                        .child(div().h(px(310.)).flex_shrink_0().child(surface.clone()));
                }
            } else {
                let approved = set
                    .members
                    .iter()
                    .filter(|id| {
                        self.assets
                            .get(id)
                            .zip(self.asset_reviews.get(*id))
                            .is_some_and(|(a, r)| a.export_ready(r))
                    })
                    .count();
                right = right
                    .child(small(format!(
                        "Draft: {} selected · {} ready. Freeze copies only approved Current GLBs.",
                        set.members.len(),
                        approved
                    )))
                    .child(div().flex().child(button(
                        "freeze-asset-set",
                        "Freeze approved versions",
                        true,
                        cx,
                        |s, cx| s.set_job(Job::Freeze, cx),
                    )));
                for a in &self.assets.entries {
                    let id = a.id.clone();
                    let included = set.members.contains(&id);
                    let status = if self
                        .asset_reviews
                        .get(&id)
                        .is_some_and(|r| a.export_ready(r))
                    {
                        "Approved"
                    } else {
                        "Needs approval"
                    };
                    right = right.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .bg(rgb(0x171717))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(a.name.clone())
                                    .child(small(format!("{} · {status}", a.kind.label()))),
                            )
                            .child(button(
                                SharedString::from(format!("toggle-set-{id}")),
                                if included { "Remove" } else { "Add" },
                                included,
                                cx,
                                move |s, cx| s.set_job(Job::Toggle(id.clone()), cx),
                            )),
                    );
                }
                for id in set
                    .members
                    .iter()
                    .filter(|id| self.assets.get(id).is_none())
                {
                    let id = id.clone();
                    right = right.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .child(small("Missing draft member"))
                            .child(button(
                                SharedString::from(format!("missing-{id}")),
                                "Remove",
                                false,
                                cx,
                                move |s, cx| s.set_job(Job::Toggle(id.clone()), cx),
                            )),
                    );
                }
                if self.assets.entries.is_empty() {
                    right = right.child(small("Import GLB cards to populate this set."));
                }
            }
        } else {
            right = right.child(title("No asset set selected")).child(small(
                "Create a named set to collect existing props and modular pieces.",
            ));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .child(
                panel()
                    .p_2()
                    .gap_2()
                    .flex_row()
                    .items_center()
                    .child(button(
                        "back-asset-cards",
                        "← Asset cards",
                        false,
                        cx,
                        |s, cx| {
                            if !s.import_busy {
                                s.sets_ui.open = false;
                                s.clear_set_preview();
                                s.entry = None;
                                s.status = None;
                                s.open_assets(cx);
                            }
                        },
                    ))
                    .child(small(
                        "Keep exact approved GLBs together without merging them.",
                    ))
                    .child(button("reload-asset-sets", "Reload", false, cx, |s, cx| {
                        s.open_asset_sets(cx)
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_1()
                    .min_h_0()
                    .child(left)
                    .child(right),
            )
    }
}

fn view(yaw: f32) -> raster::View {
    raster::View {
        yaw,
        pitch: 0.,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: raster::Look::Material,
        frame: None,
    }
}
