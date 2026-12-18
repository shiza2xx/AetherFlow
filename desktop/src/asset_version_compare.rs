//! Read-only, exact Current/Candidate comparison in native Asset Model Review.
use crate::{
    Page, Studio, Tab, button, glb,
    model_surface::ModelSurface,
    projects, raster, small, title, viewer_inspect,
    workspace::{Revision, Slot},
};
use gpui::{
    AppContext, Context, Div, Entity, EntityId, ParentElement, Styled, Window, div, px, rgb,
};
use std::{fs::File, path::PathBuf, sync::Arc};

mod motion;
pub(crate) mod control;
pub(crate) use motion::SharedMotion;

const MAX_PAIR_BYTES: u64 = 256 * 1024 * 1024;
const CHANGED: &str = "A compared revision changed. Open Compare again for the saved pair.";

#[derive(Clone, PartialEq, Eq)]
struct Pair {
    root: PathBuf,
    project: String,
    asset: String,
    current: Revision,
    candidate: Revision,
}

impl Pair {
    fn folder(&self) -> PathBuf {
        self.root.join("assets").join(&self.asset)
    }

    fn read(self, reuse: Option<Arc<glb::Scene>>) -> Result<Loaded, String> {
        let ((current, wire, motion), reads) = projects::capture_project_reads(&self.root, || {
            let folder = self.folder();
            viewer_inspect::check_card_path(&self.root, &self.project, &self.asset, &folder)
                .map_err(|_| CHANGED)?;
            let review = viewer_inspect::review(&self.root, &folder).map_err(|_| CHANGED)?;
            if review.current.as_ref() != Some(&self.current)
                || review.candidate.as_ref() != Some(&self.candidate)
                || self.current.id() == self.candidate.id()
            {
                return Err(CHANGED.into());
            }
            let relative = folder.strip_prefix(&self.root).map_err(|_| CHANGED)?;
            let open = |revision: &Revision, label: &str| {
                let fd = projects::open_regular_member(&self.root, &revision.path(relative))
                    .map_err(|_| format!("{label} is missing or is not a safe saved GLB."))?;
                let size = fd
                    .metadata()
                    .map_err(|_| format!("Cannot check the saved {label} GLB."))?
                    .len();
                Ok::<_, String>((fd, size))
            };
            let (first, a) = open(&self.current, "Current")?;
            let (second, b) = open(&self.candidate, "Candidate")?;
            if a == 0 || b == 0 || a.saturating_add(b) > MAX_PAIR_BYTES {
                return Err(
                    "Compare needs two nonempty saved GLBs totaling at most 256 MiB.".into(),
                );
            }
            fn decode(
                revision: &Revision,
                label: &str,
                fd: File,
                size: u64,
                reuse: [Option<&glb::Scene>; 2],
                budget: &mut glb::ComparisonTextures,
            ) -> Result<glb::Scene, String> {
                glb::load_comparison_stream(
                    PathBuf::from(revision.display_name()),
                    fd,
                    size,
                    revision.id(),
                    reuse,
                    budget,
                )
                .map_err(|error| {
                    if error.starts_with("Staged GLB") {
                        format!("The saved {label} GLB does not match its revision.")
                    } else {
                        format!("{label}: {error}")
                    }
                })
            }
            use sha2::{Digest,Sha256};
            let exact_reuse=reuse.as_deref().filter(|scene| {
                let size=scene.bytes.len() as u64;
                if size!=a && size!=b {return false;}
                let sha=format!("{:x}",Sha256::digest(scene.bytes.as_slice()));
                (size==a && sha==self.current.id()) || (size==b && sha==self.candidate.id())
            });
            let mut textures=glb::ComparisonTextures::new();
            let current = Arc::new(decode(
                &self.current,
                "Current",
                first,
                a,
                [exact_reuse,None],
                &mut textures,
            )?);
            let candidate = Arc::new(decode(
                &self.candidate,
                "Candidate",
                second,
                b,
                [Some(current.as_ref()),exact_reuse],
                &mut textures,
            )?);
            let wire = raster::ComparisonWire::from_scene(&candidate);
            let motion = SharedMotion::read(
                current.clone(),
                self.current.id(),
                candidate,
                self.candidate.id(),
            );
            Ok((current, wire, motion))
        })
        .map_err(|error| {
            // Keep custody diagnostics local to this feature, not Assembly's
            // shared project-read helper's presentation string.
            if error == "A verified delivery input changed. Reopen Assembly." {
                CHANGED.into()
            } else {
                error
            }
        })?;
        Ok(Loaded {
            proof: Arc::new(Proof { pair: self, reads }),
            current,
            wire: Arc::new(wire),
            motion,
        })
    }
}

pub(crate) struct Proof {
    pair: Pair,
    reads: projects::DeliveryReads,
}

impl Proof {
    pub(crate) fn recheck(&self) -> Result<(), String> {
        // Bounded stat/descriptor proof after the expensive exact SHA checks:
        // the recorded project marker, catalog, review index and both objects.
        self.reads
            .recheck(&self.pair.root)
            .map_err(|_| CHANGED.into())
    }
}

struct Loaded {
    proof: Arc<Proof>,
    current: Arc<glb::Scene>,
    wire: Arc<raster::ComparisonWire>,
    motion: Result<Arc<SharedMotion>, String>,
}

#[derive(PartialEq, Eq)]
struct Origin {
    pair: Pair,
    slot: Slot,
    surface: EntityId,
}

struct Active {
    origin: Arc<Origin>,
    proof: Arc<Proof>,
    surface: Entity<ModelSurface>,
    shown: bool,
    motion: Result<Arc<SharedMotion>, String>,
    clock: Option<Arc<()>>,
    control_epoch: u64,
}

#[derive(Default)]
pub(crate) struct Ui {
    loading: Option<Arc<Origin>>,
    // One actual verification per Studio, including across Close/navigation.
    verifying: Option<Arc<Origin>>,
    active: Option<Active>,
    retired: Option<Entity<ModelSurface>>,
    notice: Option<String>,
}

impl Ui {
    pub(crate) fn clear(&mut self) -> bool {
        self.loading = None;
        self.notice = None;
        if let Some(active) = self.active.take() {
            self.retired = Some(active.surface);
            true
        } else {
            false
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn surface(&self) -> Option<&Entity<ModelSurface>> {
        self.active.as_ref().map(|a| &a.surface)
    }

    pub(crate) fn proof(&self) -> Option<Arc<Proof>> {
        self.active.as_ref().map(|a| a.proof.clone())
    }

    pub(crate) fn retire_changed(&mut self, checked: &Arc<Proof>) -> bool {
        if self
            .active
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(&a.proof, checked))
        {
            self.clear();
            self.notice = Some(CHANGED.into());
            true
        } else {
            false
        }
    }
}

pub(crate) struct PlaybackScope {
    pub project: String,
    pub asset: String,
    pub current: String,
    pub candidate: String,
    pub clip: String,
    pub duration_ms: u32,
    pub surface: Entity<ModelSurface>,
    pub control_epoch: u64,
    pub playing: bool,
}

impl Studio {
    pub(crate) fn exact_playback_scope(&self) -> Option<PlaybackScope> {
        let active = self.asset_comparison.active.as_ref()?;
        let motion = active.motion.as_ref().ok()?;
        if self.drag.is_some() || self.viewport_capture.camera_change_blocked()
            || !active.shown || active.proof.recheck().is_err()
            || self.comparison_origin().as_ref() != Some(active.origin.as_ref())
        {
            return None;
        }
        let pair = &active.origin.pair;
        let clip = motion.name();
        if clip.is_empty() || clip.len() > 120 || clip.chars().any(char::is_control) { return None; }
        Some(PlaybackScope {
            project:pair.project.clone(),asset:pair.asset.clone(),
            current:pair.current.id().into(), candidate:pair.candidate.id().into(),
            clip:clip.into(),duration_ms:motion.duration_ms(),surface:active.surface.clone(),
            control_epoch:active.control_epoch,playing:active.clock.is_some(),
        })
    }

    pub(crate) fn apply_exact_playback(&mut self, decision:control::Decision, before:&PlaybackScope,
        cx: &mut Context<Self>) -> Option<(u64,u64)> {
        let now=self.exact_playback_scope()?;
        if now.surface!=before.surface || now.control_epoch!=before.control_epoch
            || now.project!=before.project || now.asset!=before.asset
            || now.candidate!=before.candidate || now.current!=before.current {
            return None;
        }
        self.apply_verified_motion(decision,cx)
    }
}

impl Studio {
    fn comparison_origin(&self) -> Option<Origin> {
        if self.page != Page::Review
            || self.tab != Tab::Review
            || self.archive_ui.open
            || self.entry.is_some()
            || !self.in_asset_scope()
            || self.import_busy
            || self.chat.busy()
        {
            return None;
        }
        let project = self.project.as_ref()?;
        let root = self.catalog_root.as_ref()?;
        if root != &project.root {
            return None;
        }
        let slot = self
            .slot
            .filter(|s| matches!(s, Slot::Current | Slot::Candidate))?;
        let (current, candidate) = (
            self.review_state.current.as_ref()?,
            self.review_state.candidate.as_ref()?,
        );
        if current.id() == candidate.id() {
            return None;
        }
        Some(Origin {
            pair: Pair {
                root: root.clone(),
                project: project.info.id.clone(),
                asset: self.assets.selected()?.id.clone(),
                current: current.clone(),
                candidate: candidate.clone(),
            },
            slot,
            surface: self.surface.as_ref()?.entity_id(),
        })
    }

    pub(crate) fn sync_asset_comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &self.asset_comparison;
        if let Some(origin) = panel
            .loading
            .as_ref()
            .or_else(|| panel.active.as_ref().map(|a| &a.origin))
            && self.comparison_origin().as_ref() != Some(origin.as_ref())
        {
            if self.asset_comparison.clear() {
                self.adjust(cx);
            }
        }
        if let Some(old) = self.asset_comparison.retired.take() {
            old.read(cx).clear_gpu_cache(window);
        }
    }

    fn begin_asset_comparison(&mut self, cx: &mut Context<Self>) {
        if self.asset_comparison.verifying.is_some() || self.asset_comparison.active() {
            return;
        }
        let Some(origin) = self.comparison_origin().map(Arc::new) else {
            return;
        };
        self.asset_comparison.notice = None;
        self.asset_comparison.loading = Some(origin.clone());
        self.asset_comparison.verifying = Some(origin.clone());
        let pair = origin.pair.clone();
        let reuse = self.glb.clone();
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { pair.read(reuse) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.asset_comparison.verifying = None;
                if !s
                    .asset_comparison
                    .loading
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &origin))
                {
                    cx.notify();
                    return;
                }
                s.asset_comparison.loading = None;
                if s.comparison_origin().as_ref() != Some(origin.as_ref()) {
                    cx.notify();
                    return;
                }
                match result.and_then(|checked| {
                    checked.proof.recheck()?;
                    Ok(checked)
                }) {
                    Ok(loaded) => {
                        let view = raster::View {
                            look: raster::Look::Material,
                            ..s.view()
                        };
                        let proof = loaded.proof.clone();
                        let surface = cx.new(|_| {
                            ModelSurface::new_comparison(
                                loaded.current,
                                loaded.wire,
                                view,
                                proof.clone(),
                                loaded.motion.as_ref().ok().cloned(),
                            )
                        });
                        cx.observe(&surface, move |s, rendered, cx| {
                            if rendered.read(cx).comparison_invalid()
                                && s.asset_comparison.retire_changed(&proof)
                            {
                                s.adjust(cx);
                            } else if rendered.read(cx).motion_error()
                                && let Some(active) = &mut s.asset_comparison.active
                                && Arc::ptr_eq(&active.proof, &proof)
                                && active.clock.take().is_some()
                            {
                                cx.notify();
                            }
                        })
                        .detach();
                        s.asset_comparison.active = Some(Active {
                            origin,
                            proof: loaded.proof,
                            surface,
                            shown: true,
                            motion: loaded.motion,
                            clock: None,
                            control_epoch: 0,
                        });
                    }
                    Err(error) => s.asset_comparison.notice = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_asset_comparison(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.asset_comparison.active else {
            return;
        };
        let shown = !active.shown;
        let proof = active.proof.clone();
        if self.comparison_origin().as_ref() != Some(active.origin.as_ref())
            || proof.recheck().is_err()
        {
            self.asset_comparison.retire_changed(&proof);
            self.adjust(cx);
            return;
        }
        if let Some(active) = &mut self.asset_comparison.active {
            active.shown = shown;
            active.control_epoch = active.control_epoch.wrapping_add(1);
            active
                .surface
                .update(cx, |s, cx| s.show_comparison_wire(shown, cx));
            cx.notify();
        }
    }

    fn close_asset_comparison(&mut self, cx: &mut Context<Self>) {
        self.asset_comparison.clear();
        self.adjust(cx);
    }

    pub(crate) fn comparison_entry(&self, cx: &mut Context<Self>) -> Option<Div> {
        let ui = &self.asset_comparison;
        let offered = self.comparison_origin().is_some();
        if !offered && ui.notice.is_none() {
            return None;
        }
        let mut row = div().flex().flex_col().items_start().gap_1().min_w_0();
        if ui.loading.is_some() {
            row = row
                .child(small("Checking the two saved revisions…"))
                .child(button(
                    "review-compare-close",
                    "Cancel comparison",
                    false,
                    cx,
                    |s, cx| s.close_asset_comparison(cx),
                ));
        } else if offered {
            row = if ui.verifying.is_some() {
                row.child(small("Finishing the previous comparison check…"))
            } else {
                row.child(button(
                    "review-compare",
                    "Compare Current and Candidate",
                    false,
                    cx,
                    |s, cx| s.begin_asset_comparison(cx),
                ))
            };
        }
        Some(row.children(ui.notice.as_ref().map(|notice| small(notice.clone()))))
    }

    pub(crate) fn comparison_dock(&self, cx: &mut Context<Self>) -> Div {
        let Some(active) = &self.asset_comparison.active else {
            return div();
        };
        let pair = &active.origin.pair;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(title("Version comparison"))
            .child(small("One camera · authored placement"))
            .child(small(format!(
                "Current solid · {}",
                &pair.current.id()[..12]
            )))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(raster::COMPARISON_BLUE))
                    .child(format!(
                        "Candidate wire {} · {}",
                        if active.shown { "shown" } else { "hidden" },
                        &pair.candidate.id()[..12],
                    )),
            )
            .child(small(
                "Current can hide edges behind it. Close to return to the selected revision.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(button(
                        "review-compare-toggle",
                        if active.shown {
                            "Hide wire"
                        } else {
                            "Show wire"
                        },
                        false,
                        cx,
                        |s, cx| s.toggle_asset_comparison(cx),
                    ))
                    .child(button(
                        "review-compare-close",
                        "Close comparison",
                        false,
                        cx,
                        |s, cx| s.close_asset_comparison(cx),
                    )),
            )
            .child(self.comparison_motion_controls(active, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{
            Catalog, Kind,
            tests::{input, triangle},
        },
        workspace::Review,
    };
    use std::{collections::BTreeMap, fs, path::Path};

    struct Fixture {
        _temp: tempfile::TempDir,
        lib: projects::Library,
        project: projects::Project,
        pair: Pair,
        foreign_asset: String,
    }

    fn fixture(candidate: &[u8]) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("library"));
        let project = lib.create("Comparison project").unwrap();
        let root = &project.root;
        let a = input(temp.path(), "primary.glb", &triangle(0.5), Kind::Prop);
        let mut b = input(temp.path(), "decoy.glb", &triangle(4.), Kind::Prop);
        b.rename(&a.name).unwrap();
        let (catalog, reviews) = Catalog::default().import_batch(root, &[a, b]).unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(root);
        let state = reviews[&card.id]
            .stage(&folder, "Same GLB caption", &triangle(1.1))
            .unwrap()
            .0
            .accept(&folder)
            .unwrap();
        catalog
            .approve(root, &card.id, state.current.as_ref().unwrap().id())
            .unwrap();
        let state = state
            .stage(&folder, "Same GLB caption", candidate)
            .unwrap()
            .0;
        assert!(state.previous.is_some());
        let pair = Pair {
            root: root.clone(),
            project: project.info.id.clone(),
            asset: card.id.clone(),
            current: state.current.unwrap(),
            candidate: state.candidate.unwrap(),
        };
        Fixture {
            _temp: temp,
            lib,
            project,
            pair,
            foreign_asset: catalog.entries[1].id.clone(),
        }
    }

    fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn scan(root: &Path, path: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(path).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    scan(root, &entry.path(), into);
                } else {
                    into.insert(
                        entry.path().strip_prefix(root).unwrap().to_owned(),
                        fs::read(entry.path()).unwrap(),
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        scan(root, root, &mut out);
        out
    }

    #[test]
    fn exact_pair_and_restored_same_slots_are_read_only_not_name_bound() {
        let f = fixture(&triangle(2.));
        let before = tree(&f.pair.root);
        let opened = f.pair.clone().read(None).unwrap();
        assert!(opened.proof.recheck().is_ok());
        assert_eq!(&*opened.current.bytes, &triangle(1.1));
        let foreign = Pair {
            asset: f.foreign_asset.clone(),
            ..f.pair.clone()
        };
        assert_eq!(foreign.read(None).err().as_deref(), Some(CHANGED));
        let prior = Review::open(&f.pair.folder()).unwrap().previous.unwrap();
        let wrong_slot = Pair {
            candidate: prior,
            ..f.pair.clone()
        };
        assert_eq!(wrong_slot.read(None).err().as_deref(), Some(CHANGED));

        let archive = f.lib.backup(&f.project, None).unwrap();
        let restored = f.lib.restore(&archive).unwrap();
        assert_ne!(restored.info.id, f.pair.project);
        let moved = Pair {
            root: restored.root.clone(),
            ..f.pair.clone()
        };
        assert_eq!(moved.clone().read(None).err().as_deref(), Some(CHANGED));
        let restored_before = tree(&restored.root);
        let new = Pair {
            project: restored.info.id,
            ..moved
        };
        assert!(new.read(None).unwrap().proof.recheck().is_ok());
        assert_eq!(before, tree(&f.pair.root));
        assert_eq!(restored_before, tree(&restored.root));
    }

    #[test]
    fn tampered_old_live_or_swapped_byte_identical_objects_do_not_attach() {
        let f = fixture(&triangle(2.));
        let folder = f.pair.folder();
        let path = f.pair.candidate.path(&folder);
        let bytes = fs::read(&path).unwrap();
        let captured = f.pair.clone().read(None).unwrap();
        // A byte-perfect regular replacement has another opened identity; the
        // old verified comparison cannot revive even when the slot SHA agrees.
        let moved = path.with_extension("retired");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert_eq!(captured.proof.recheck().err().as_deref(), Some(CHANGED));
        let fresh = f.pair.clone().read(None).unwrap();
        let mut corrupt = bytes.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        fs::write(&path, corrupt).unwrap();
        assert!(fresh.proof.recheck().is_err());
        assert!(
            f.pair
                .clone()
                .read(None)
                .err()
                .unwrap()
                .contains("The saved Candidate GLB does not match its revision.")
        );
        fs::write(&path, &bytes).unwrap();

        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&moved, &path).unwrap();
            assert!(
                f.pair
                    .clone()
                    .read(None)
                    .err()
                    .unwrap()
                    .contains("Candidate is missing or is not a safe")
            );
            fs::remove_file(&path).unwrap();
            fs::write(&path, bytes).unwrap();
        }
        fs::remove_file(moved).unwrap();
        let captured = f.pair.clone().read(None).unwrap();
        let state = Review::open(&folder).unwrap();
        let next = state
            .keep(&folder)
            .unwrap()
            .stage(&folder, "Same GLB caption", &triangle(3.))
            .unwrap()
            .0;
        assert!(captured.proof.recheck().is_err());
        assert!(f.pair.clone().read(None).is_err());
        assert!(
            Pair {
                candidate: next.candidate.unwrap(),
                ..f.pair
            }
            .read(None)
            .is_ok()
        );
    }

    #[test]
    fn unsupported_animated_glb_remains_available_in_rest_comparison() {
        // A valid authored translation sampler on the (static mesh) node.
        let bytes = triangle(2.);
        let mut raw = gltf::binary::Glb::from_slice(&bytes).unwrap();
        let mut doc: serde_json::Value = serde_json::from_slice(&raw.json).unwrap();
        let mut buffer = raw.bin.take().unwrap().into_owned();
        for n in [0_f32, 1., 0., 0., 0., 1., 0., 0.] {
            buffer.extend(n.to_le_bytes());
        }
        doc["buffers"][0]["byteLength"] = buffer.len().into();
        doc["bufferViews"].as_array_mut().unwrap().extend([
            serde_json::json!({"buffer":0,"byteOffset":36,"byteLength":8}),
            serde_json::json!({"buffer":0,"byteOffset":44,"byteLength":24}),
        ]);
        doc["accessors"].as_array_mut().unwrap().extend([
            serde_json::json!({"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}),
            serde_json::json!({"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"}),
        ]);
        doc["animations"] = serde_json::json!([{
            "channels":[{"sampler":0,"target":{"node":0,"path":"translation"}}],
            "samplers":[{"input":1,"output":2}]
        }]);
        raw.json = serde_json::to_vec(&doc).unwrap().into();
        raw.bin = Some(buffer.into());
        let encoded = raw.to_vec().unwrap();
        let f = fixture(&encoded);
        assert!(glb::load(&f.pair.candidate.path(&f.pair.folder())).is_ok());
        let result = f.pair.clone().read(None).unwrap();
        assert!(result.proof.recheck().is_ok());
        assert!(
            result
                .motion
                .err()
                .unwrap()
                .contains("No saved animation clip.")
        );
    }

    #[test]
    #[ignore="requires the authorized representative static scene with 21 original 4K maps"]
    fn representative_compare_reuses_original_maps_but_verifies_one_true_color_change() {
        use image::ImageEncoder;
        use sha2::{Digest,Sha256};
        let src=PathBuf::from(std::env::var_os("AETHERFLOW_QA_REPRESENTATIVE_GLB").unwrap());
        let source=fs::read(&src).unwrap();
        let source_sha=Sha256::digest(&source);
        let mut raw=gltf::binary::Glb::from_slice(&source).unwrap();
        let mut doc:serde_json::Value=serde_json::from_slice(&raw.json).unwrap();
        let image_id={
            let texture_id=doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64().unwrap() as usize;
            doc["textures"][texture_id]["source"].as_u64().unwrap() as usize
        };
        assert_eq!(doc["images"].as_array().unwrap().len(),21);
        let image_view=doc["images"][image_id]["bufferView"].as_u64().unwrap() as usize;
        let view=&doc["bufferViews"][image_view];
        let offset=view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let size=view["byteLength"].as_u64().unwrap() as usize;
        let mut bin=raw.bin.take().unwrap().into_owned();
        let mut pixels=image::load_from_memory(&bin[offset..offset+size]).unwrap().into_rgba8();
        assert_eq!(pixels.dimensions(),(4096,4096));
        let witness=*((pixels.get_pixel(1044,1044)).0.first().unwrap());
        let neighbor=*pixels.get_pixel(1056,1056);
        pixels.get_pixel_mut(1044,1044).0[0]^=0xff;
        let mut altered=Vec::new();
        image::codecs::png::PngEncoder::new(&mut altered).write_image(
            pixels.as_raw(),4096,4096,image::ExtendedColorType::Rgba8,
        ).unwrap();
        drop(pixels);
        while bin.len()%4!=0 {bin.push(0);}
        let new_view=doc["bufferViews"].as_array().unwrap().len();
        doc["bufferViews"].as_array_mut().unwrap().push(
            serde_json::json!({"buffer":0,"byteOffset":bin.len(),"byteLength":altered.len()})
        );
        bin.extend_from_slice(&altered);
        doc["buffers"][0]["byteLength"]=bin.len().into();
        doc["images"][image_id]["bufferView"]=new_view.into();
        doc["images"][image_id]["mimeType"]="image/png".into();
        raw.json=serde_json::to_vec(&doc).unwrap().into();
        raw.bin=Some(bin.into());
        let encoded=raw.to_vec().unwrap();
        drop(raw);
        let f=fixture(&triangle(2.));
        let folder=f.pair.folder();
        let with_base=Review::open(&folder).unwrap().keep(&folder).unwrap()
            .stage(&folder,"4K Current",&source).unwrap().0.accept(&folder).unwrap();
        let both=with_base.stage(&folder,"4K Color edit",&encoded).unwrap().0;
        let pair=Pair {current:both.current.unwrap(),candidate:both.candidate.unwrap(),..f.pair.clone()};
        let (current,candidate)=(pair.current.path(&folder),pair.candidate.path(&folder));
        drop(source);drop(encoded);
        assert!(pair.clone().read(None).err().unwrap().contains("too many new textures"));
        let warm=Arc::new(glb::load(&current).unwrap());
        let ids=|p:&Path|->Vec<u8>{Sha256::digest(fs::read(p).unwrap()).to_vec()};
        let before=(ids(&current),ids(&candidate));
        let mut budget=glb::ComparisonTextures::new();
        let changed=glb::load_comparison_stream(candidate.clone(),File::open(&candidate).unwrap(),
            candidate.metadata().unwrap().len(),pair.candidate.id(),[Some(&warm),None],&mut budget).unwrap();
        assert_eq!(warm.triangles,70_554);
        assert_eq!(warm.triangles,changed.triangles);
        assert_eq!(warm.images.iter().zip(&changed.images).filter(|(a,b)|Arc::ptr_eq(a,b)).count(),20);
        assert_eq!(changed.images[image_id].get_pixel(1044,1044).0[0],witness^0xff);
        assert_eq!(*changed.images[image_id].get_pixel(1056,1056),neighbor);
        drop(changed);
        let visible=pair.clone().read(Some(warm.clone())).unwrap();
        assert!(visible.proof.recheck().is_ok());
        assert_eq!(&visible.current.image_keys,&warm.image_keys);
        assert!(visible.current.images.iter().zip(&warm.images).all(|(a,b)|Arc::ptr_eq(a,b)));
        assert_eq!(before,(ids(&current),ids(&candidate)));
        assert_eq!(source_sha,Sha256::digest(fs::read(src).unwrap()));
    }
}
