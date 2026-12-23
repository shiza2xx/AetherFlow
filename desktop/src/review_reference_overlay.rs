//! A display-only artwork layer, separate from the model renderer and captures.
use super::{Page, Studio, Tab, button, small};
use gpui::{Bounds, Context, Div, Pixels, RenderImage, canvas, div, point, prelude::*, px, size};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, io::Cursor, path::{Path, PathBuf}, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq)]
enum View { Review, Workbench, Production { slot: String, model_sha256: String } }

#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    view: View,
    root: PathBuf,
    owner: String,
    path: PathBuf,
    digest: String,
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Alignment { x: i16, y: i16, scale: u16, opacity: u16 }

impl Default for Alignment {
    fn default() -> Self { Self { x: 0, y: 0, scale: 100, opacity: 50 } }
}

impl Alignment {
    pub(crate) fn valid(self) -> bool {
        (-50..=50).contains(&self.x) && (-50..=50).contains(&self.y)
            && (50..=200).contains(&self.scale) && self.opacity <= 100
    }

    fn adjust(&mut self, axis: u8, step: i16) {
        match axis {
            0 => self.x = (self.x + step).clamp(-50, 50),
            1 => self.y = (self.y + step).clamp(-50, 50),
            2 => self.scale = (self.scale as i16 + step).clamp(50, 200) as u16,
            _ => self.opacity = (self.opacity as i16 + step).clamp(0, 100) as u16,
        }
    }

    fn bounds(self, outer: Bounds<Pixels>, w: u32, h: u32) -> Bounds<Pixels> {
        let (ow, oh) = (f32::from(outer.size.width), f32::from(outer.size.height));
        let factor = (ow / w as f32).min(oh / h as f32) * f32::from(self.scale) / 100.;
        let (width, height) = (w as f32 * factor, h as f32 * factor);
        Bounds {
            origin: point(outer.origin.x + px((ow-width)/2. + ow*f32::from(self.x)/100.),
                          outer.origin.y + px((oh-height)/2. + oh*f32::from(self.y)/100.)),
            size: size(px(width), px(height)),
        }
    }
}

impl Choice {
    fn preference_key(&self) -> Result<String, String> {
        // Keep artwork paths and owners out of the app-local preferences file.
        let payload = serde_json::to_vec(&(&self.root, &self.owner, &self.digest))
            .map_err(|_| "Cannot address the local reference preference.")?;
        Ok(format!("{:x}", Sha256::digest(payload)))
    }
}

struct Picture { image: Arc<RenderImage>, width: u32, height: u32 }

#[derive(Default)]
pub(super) struct Ui {
    choice: Option<Choice>,
    alignment: Alignment,
    picture: Option<Picture>,
    generation: u64,
    loading: bool,
    history: VecDeque<(Choice, Alignment)>,
}

impl Ui {
    fn set_choice(&mut self, choice: Option<Choice>) -> u64 {
        if let Some(old) = self.choice.take() {
            self.history.retain(|(key, _)| key != &old);
            self.history.push_front((old, self.alignment));
            self.history.truncate(48);
        }
        self.alignment = self.history.iter().find(|(key,_)| Some(key)==choice.as_ref())
            .map_or_else(Alignment::default, |(_,value)| *value);
        self.choice = choice;
        self.generation = self.generation.wrapping_add(1);
        self.picture = None;
        self.loading = self.choice.is_some();
        self.generation
    }
}

fn read_rgba(root: &Path, path: &Path, digest: &str) -> Result<image::RgbaImage, String> {
    let rel = path.strip_prefix(root).map_err(|_| "Artwork is outside this project.")?;
    let file = crate::projects::open_regular_member(root, rel)?;
    let length = file.metadata().map_err(|_| "Cannot inspect reference artwork.")?.len();
    if !(1..=32*1024*1024).contains(&length) { return Err("Reference artwork exceeds its size limit.".into()); }
    let mut bytes = Vec::new();
    if crate::projects::stream(file, &mut bytes, length)?.1 != digest {
        return Err("Reference artwork changed or failed its checksum.".into());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()
        .map_err(|_| "Cannot read reference artwork.")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192*1024*1024);
    reader.limits(limits);
    let mut rgba = reader.decode().map_err(|_| "Cannot decode reference artwork.")?.thumbnail(1600,1600).into_rgba8();
    for pixel in rgba.pixels_mut() { pixel.0.swap(0,2); }
    Ok(rgba)
}

impl Studio {
    fn review_reference_choices(&self) -> Vec<Choice> {
        let Some(root) = &self.catalog_root else { return Vec::new(); };
        let (view, asset, character) = if self.page == Page::Review
            && self.tab == Tab::Review && self.glb.is_some() && !self.asset_comparison.active()
        {
            (View::Review,
             self.in_asset_scope().then(|| self.assets.selected()).flatten().map(|a|a.id.clone()),
             self.in_character_scope().then(|| self.catalog.selected()).flatten().map(|c|c.id.clone()))
        } else if self.page == Page::Workbench {
            let Some((is_asset, id)) = self.workbench_reference_owner(root) else { return Vec::new(); };
            (View::Workbench, is_asset.then(||id.clone()), (!is_asset).then_some(id))
        } else if self.page == Page::Production {
            let Some((id, slot, model_sha256)) = self.production_reference_owner(root) else { return Vec::new(); };
            (View::Production { slot, model_sha256 }, None, Some(id))
        } else { return Vec::new(); };
        if let Some(id) = asset {
            let Some(asset) = self.assets.get(&id) else { return Vec::new(); };
            asset.gallery_references.iter().map(|r| Choice {
                view: view.clone(), root: root.clone(), owner: format!("asset:{}",asset.id), path:r.image.path(root),
                digest:r.image.sha256.clone(), name:r.image.name.clone(),
            }).collect()
        } else if let Some(id) = character {
            let Some(character) = self.catalog.get(&id) else { return Vec::new(); };
            let dir = character.path(root);
            character.references.iter().map(|r| Choice {
                view: view.clone(), root: root.clone(), owner: format!("character:{}",character.id), path:r.source(&dir),
                digest:r.digest().to_owned(), name:r.name.clone(),
            }).collect()
        } else { Vec::new() }
    }

    fn adjust_review_reference(&mut self, axis: u8, step: i16, cx: &mut Context<Self>) {
        let Some(target) = self.review_reference_overlay.choice.as_ref() else { return; };
        if !self.review_reference_choices().contains(target) { return; }
        let mut next = self.review_reference_overlay.alignment;
        next.adjust(axis, step);
        if next == self.review_reference_overlay.alignment { return; }
        self.review_reference_overlay.alignment = next;
        if let Some(library) = &self.project_library {
            let result = target.preference_key().and_then(|key| library.set_reference_alignment(&key, next));
            if result.is_err() {
                self.status = Some(self.language.text("Could not save local reference alignment.",
                    "Не удалось сохранить локальное положение референса.").into());
            }
        }
        cx.notify();
    }

    fn open_review_reference(&mut self, target: Choice, cx: &mut Context<Self>) {
        if !self.review_reference_choices().contains(&target) { return; }
        let generation = self.review_reference_overlay.set_choice(Some(target.clone()));
        if let (Some(library), Ok(key)) = (&self.project_library, target.preference_key()) {
            if let Ok(Some(alignment)) = library.reference_alignment(&key) {
                self.review_reference_overlay.alignment = alignment;
            }
        }
        let input = target.clone();
        let work = cx.background_executor().spawn(async move {
            let rgba = read_rgba(&input.root, &input.path, &input.digest)?;
            let (width,height) = rgba.dimensions();
            Ok::<_,String>(Picture { width, height, image: Arc::new(RenderImage::new([image::Frame::new(rgba)])) })
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s,cx| {
                if s.review_reference_overlay.generation != generation { return; }
                s.review_reference_overlay.loading = false;
                if !s.review_reference_choices().contains(&target) {
                    s.review_reference_overlay.set_choice(None);
                    return;
                }
                match result {
                    Ok(picture) => s.review_reference_overlay.picture = Some(picture),
                    Err(_) => {
                        s.review_reference_overlay.set_choice(None);
                        s.status = Some(s.language.text("Cannot load the verified reference artwork.", "Не удалось открыть проверенный референс.").into());
                    }
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn review_reference_layer(&self) -> Option<Div> {
        let current = self.review_reference_overlay.choice.as_ref()?;
        if !self.review_reference_choices().contains(current) { return None; }
        let picture = self.review_reference_overlay.picture.as_ref()?;
        let (w,h,image) = (picture.width,picture.height,picture.image.clone());
        let a = self.review_reference_overlay.alignment;
        if a.opacity == 0 { return None; }
        Some(div().absolute().left_0().top_0().size_full()
            .opacity(f32::from(a.opacity)/100.)
            .child(canvas(|_,_,_| (), move |bounds,_,window,_| {
                let _ = window.paint_image(a.bounds(bounds,w,h), Default::default(), image.clone(),0,false);
            }).size_full()))
    }

    pub(super) fn review_reference_controls(&self, cx: &mut Context<Self>) -> Option<Div> {
        let choices = self.review_reference_choices();
        let first = choices.first()?.clone();
        let lang = self.language;
        let t = |en,ru| lang.text(en,ru);
        let state = &self.review_reference_overlay;
        let current = state.choice.as_ref().and_then(|p| choices.iter().position(|x| x==p));
        let mut area = div().flex().flex_col().gap_1();
        let Some(index) = current else {
            return Some(area.child(button("review-art-enable",t("Reference overlay","Наложить референс"),false,cx,
                move |s,cx| s.open_review_reference(first.clone(),cx))));
        };
        area = area.child(small(format!("{} · {}/{}",choices[index].name,index+1,choices.len())));
        if state.loading { area = area.child(small(t("Loading reference…","Загружаю референс…"))); }
        let next = choices[(index+1)%choices.len()].clone();
        let mut actions = div().flex().flex_wrap().gap_1().child(button("review-art-clear",t("Clear","Убрать"),false,cx,|s,cx|{
            s.review_reference_overlay.set_choice(None); cx.notify();
        }));
        if choices.len()>1 {
            actions = actions.child(button("review-art-next",t("Next reference","Следующий референс"),false,cx,
                move |s,cx| s.open_review_reference(next.clone(),cx)));
        }
        area = area.child(actions);
        let values = [state.alignment.x, state.alignment.y, state.alignment.scale as i16, state.alignment.opacity as i16];
        for (i,label) in [t("Horizontal","По горизонтали"),t("Vertical","По вертикали"),t("Scale","Масштаб"),t("Opacity","Непрозрачность")].into_iter().enumerate() {
            area = area.child(div().flex().items_center().justify_between()
                .child(small(format!("{label}: {}%",values[i])))
                .child(div().flex().gap_1().child(button(("review-art-minus",i),"−",false,cx,move |s,cx|{
                    s.adjust_review_reference(i as u8, -5, cx);
                })).child(button(("review-art-plus",i),"+",false,cx,move |s,cx|{
                    s.adjust_review_reference(i as u8, 5, cx);
                }))));
        }
        Some(area)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_reference_read_checks_original_and_only_changes_display_channels() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("art.png");
        image::RgbaImage::from_pixel(2,1,image::Rgba([211,89,23,177])).save(&path).unwrap();
        let source = std::fs::read(&path).unwrap();
        let digest = format!("{:x}",Sha256::digest(&source));
        assert_eq!(read_rgba(t.path(),&path,&digest).unwrap().get_pixel(0,0).0,[23,89,211,177]);
        assert!(read_rgba(t.path(),&path,&"0".repeat(64)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(),source);
    }

    #[test]
    fn review_reference_alignment_is_bounded_and_bound_to_exact_owner() {
        let a = Choice { view: View::Review, root:"/test".into(),owner:"asset:a".into(),path:"/test/a.png".into(),digest:"abc".into(),name:"a".into() };
        let b = Choice { owner:"asset:b".into(), ..a.clone() };
        let workbench = Choice { view: View::Workbench, ..a.clone() };
        assert_ne!(workbench,a);
        assert_eq!(workbench.preference_key().unwrap(),a.preference_key().unwrap());
        let mesh = Choice { view: View::Production {slot: "mesh-head".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let other_mesh = Choice { view: View::Production {slot: "mesh-body".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let replaced_mesh = Choice { view: View::Production {slot: "mesh-head".into(),model_sha256:"c".repeat(64)}, ..a.clone() };
        assert_ne!(mesh,a);
        assert_ne!(mesh,other_mesh);
        assert_ne!(mesh,replaced_mesh);
        let assembly = Choice { view: View::Production {slot: "9:textured-assembly".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let fitted = Choice { view: View::Production {slot: "9:fitted-assembly".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let revised = Choice { view: View::Production {slot: "10:textured-assembly".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        assert_ne!(assembly,fitted);
        assert_ne!(assembly,revised);
        let current_return = Choice { view: View::Production {slot: "9:return-current:return-0".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let old_return = Choice { view: View::Production {slot: "9:return-history:return-0:0".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let next_group = Choice { view: View::Production {slot: "9:return-current:return-1".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let before = Choice { view: View::Production {slot: "11:texture-before".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        let after = Choice { view: View::Production {slot: "11:texture-after".into(),model_sha256:"b".repeat(64)}, ..a.clone() };
        assert_ne!(current_return,old_return);
        assert_ne!(current_return,next_group);
        assert_ne!(before,after);
        assert_eq!(before.preference_key().unwrap(),after.preference_key().unwrap());
        assert_eq!(assembly.preference_key().unwrap(),revised.preference_key().unwrap());
        assert_eq!(mesh.preference_key().unwrap(),a.preference_key().unwrap());
        let mut ui = Ui::default();
        ui.set_choice(Some(a.clone()));
        ui.alignment.adjust(0,80);
        ui.alignment.adjust(2,120);
        assert_eq!((ui.alignment.x,ui.alignment.scale),(50,200));
        let outer=Bounds {origin:point(px(0.),px(0.)),size:size(px(120.),px(80.))};
        let bnd=ui.alignment.bounds(outer,60,60);
        // Layout is evaluated in f32; require agreement to a tiny fraction of one pixel.
        assert!((f32::from(bnd.origin.x) - 40.).abs() < 0.0001);
        assert!((f32::from(bnd.origin.y) + 40.).abs() < 0.0001);
        ui.set_choice(Some(b));
        assert_eq!(ui.alignment,Alignment::default());
        ui.set_choice(Some(a));
        assert_eq!((ui.alignment.x,ui.alignment.scale),(50,200));
    }
    #[test]
    fn review_reference_preferences_reopen_only_for_exact_project_owner_and_art() {
        let t = tempfile::tempdir().unwrap();
        let config = t.path().join("prefs");
        let library = crate::projects::Library::at(config.clone());
        let a = Choice { view: View::Review, root:t.path().join("project-a"),owner:"asset:a".into(),
            path:t.path().join("project-a/a.png"),digest:"a".repeat(64),name:"a".into() };
        let other_owner = Choice { owner:"asset:b".into(), ..a.clone() };
        let other_art = Choice { digest:"b".repeat(64), ..a.clone() };
        let other_project = Choice { root:t.path().join("project-b"), ..a.clone() };
        let key = a.preference_key().unwrap();
        assert_eq!(library.reference_alignment(&key).unwrap(),None);
        let alignment = Alignment { x: 15, y: -10, scale: 120, opacity: 70 };
        library.set_reference_alignment(&key,alignment).unwrap();
        let reopened = crate::projects::Library::at(config.clone());
        assert_eq!(reopened.reference_alignment(&key).unwrap(),Some(alignment));
        for decoy in [other_owner,other_art,other_project] {
            assert_eq!(reopened.reference_alignment(&decoy.preference_key().unwrap()).unwrap(),None);
        }
        assert!(reopened.set_reference_alignment(&key,Alignment { scale:201, ..alignment }).is_err());
        assert_eq!(reopened.reference_alignment(&key).unwrap(),Some(alignment));
        let raw=std::fs::read_to_string(config.join("review-reference-alignment.json")).unwrap();
        assert!(!raw.contains("project-a")&&!raw.contains("asset:a"));
        assert!(!a.root.exists(), "Alignment belongs in app preferences, not the project.");
    }

}
