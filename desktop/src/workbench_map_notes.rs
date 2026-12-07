//! Project-local annotations of decoded packed-map pixels, independent of UV/pose.
use crate::{projects, workbench::MapRequest, workbench_marks::text_shape};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};

pub const INDEX: &str = "workbench-map-notes.json";
const LOCK: &str = ".workbench-map-notes.lock";
const MAX_NOTES: usize = 512;
const MAX_PER_MAP: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImagePoint {
    pub u: f32,
    pub v: f32,
}
impl ImagePoint {
    pub(crate) fn valid(self) -> bool {
        (0.0..1.0).contains(&self.u) && (0.0..1.0).contains(&self.v)
    }
}

/// Upper-left origin in logical pixels; uses the displayed image's dimensions,
/// which can differ slightly in aspect from the original after thumbnailing.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
impl Fit {
    pub fn contain(x: f32, y: f32, w: f32, h: f32, (iw, ih): (u32, u32)) -> Option<Self> {
        if ![x, y, w, h].iter().all(|v| v.is_finite()) || w <= 0. || h <= 0. || iw == 0 || ih == 0 {
            return None;
        }
        let scale = (w / iw as f32).min(h / ih as f32);
        let width = iw as f32 * scale;
        let height = ih as f32 * scale;
        Some(Self {
            x: x + (w - width) / 2.,
            y: y + (h - height) / 2.,
            width,
            height,
        })
    }
    pub fn pick(self, x: f32, y: f32) -> Option<ImagePoint> {
        let p = ImagePoint {
            u: (x - self.x) / self.width,
            v: (y - self.y) / self.height,
        };
        p.valid().then_some(p)
    }
    pub fn project(self, p: ImagePoint) -> (f32, f32) {
        (self.x + self.width * p.u, self.y + self.height * p.v)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub id: u64,
    pub map: MapRequest,
    pub point: ImagePoint,
    pub text: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    revision: u64,
    notes: Vec<Note>,
}

pub enum Edit {
    Add(ImagePoint, String),
    Remove(u64),
}

impl Book {
    pub fn load(root: &Path) -> Result<Self, String> {
        if projects::checked(root, Path::new(INDEX))?.is_none() {
            return Ok(Self::default());
        }
        let b: Self = projects::read_json(&root.join(INDEX))?;
        let mut per_map = HashMap::new();
        if b.notes.len() > MAX_NOTES
            || b.notes.windows(2).any(|p| p[0].id >= p[1].id)
            || b.notes.iter().any(|n| {
                let count = per_map.entry(&n.map).or_insert(0);
                *count += 1;
                *count > MAX_PER_MAP
                    || n.id == 0
                    || n.id > b.revision
                    || !n.map.bounded()
                    || !n.point.valid()
                    || !text_shape(&n.text)
            })
        {
            return Err("Invalid texture notes file; nothing was overwritten.".into());
        }
        Ok(b)
    }

    pub fn matching<'a>(&'a self, map: &'a MapRequest) -> impl Iterator<Item = &'a Note> {
        self.notes.iter().filter(move |n| n.map == *map)
    }

    pub fn write(
        &self,
        root: &Path,
        map: &MapRequest,
        edit: Edit,
        verify: impl FnOnce() -> Result<(), String>,
    ) -> Result<Self, String> {
        let _lock = projects::lease(root, LOCK)?;
        let mut latest = Self::load(root)?;
        if latest.revision != self.revision {
            return Err(
                "Texture notes changed in another window. Reopen this map before editing.".into(),
            );
        }
        if !map.bounded() {
            return Err("The texture identity is not valid.".into());
        }
        latest.revision = latest
            .revision
            .checked_add(1)
            .ok_or("Texture notes revision limit reached.")?;
        match edit {
            Edit::Add(point, text) => {
                let text = text.trim();
                if !point.valid() || !text_shape(text) {
                    return Err("Enter a short, single-line note (up to 240 characters).".into());
                }
                if latest.notes.len() >= MAX_NOTES || latest.matching(map).count() >= MAX_PER_MAP {
                    return Err("Texture note limit reached for this project or map.".into());
                }
                latest.notes.push(Note {
                    id: latest.revision,
                    map: map.clone(),
                    point,
                    text: text.into(),
                });
            }
            Edit::Remove(id) => {
                let i = latest
                    .notes
                    .iter()
                    .position(|n| n.id == id && n.map == *map)
                    .ok_or("This note is not attached to the displayed map.")?;
                latest.notes.remove(i);
            }
        }
        verify()?;
        projects::write_json(root, INDEX, &latest, false)?;
        Ok(latest)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub fn fixture_map(channel: &str, hash: char) -> MapRequest {
        serde_json::from_value(json!({
            "sourceSha256": "a".repeat(64), "material":"Shared", "channel":channel,
            "node": "Packed", "image":"Same.png", "width":2048, "height":1025,
            "colorSpace":"sRGB", "payloadSha256":hash.to_string().repeat(64)
        }))
        .unwrap()
    }

    #[test]
    fn asymmetric_pick_survives_rounded_thumbnail_and_different_fits() {
        let p = ImagePoint { u: 0.20, v: 0.15 };
        let wide = Fit::contain(17., 31., 960., 360., (1200, 601)).unwrap();
        let tall = Fit::contain(10., 8., 360., 720., (1200, 601)).unwrap();
        for r in [wide, tall] {
            let (x, y) = r.project(p);
            let restored = r.pick(x, y).unwrap();
            assert!((restored.u - p.u).abs() < 1e-6 && (restored.v - p.v).abs() < 1e-6);
            assert!(y < r.y + r.height * 0.2);
            assert!(r.pick(r.x - 0.5, y).is_none());
            assert!(r.pick(x, r.y - 0.5).is_none());
            assert!(r.pick(x, r.y + r.height).is_none());
            assert!(r.pick(f32::NAN, y).is_none());
        }
    }

    #[test]
    fn reload_channel_revision_and_source_check_do_not_cross() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let base = fixture_map("base-color", 'b');
        // Even shared bytes and labels cannot merge the two channels.
        let normal = fixture_map("normal", 'b');
        let different_bytes = fixture_map("base-color", 'c');
        let p = ImagePoint { u: 0.20, v: 0.15 };
        let book = Book::load(root.path()).unwrap();
        let latest = book
            .write(root.path(), &base, Edit::Add(p, "weave".into()), || Ok(()))
            .unwrap();
        let reopened = Book::load(root.path()).unwrap();
        let n = reopened.matching(&base).next().unwrap();
        assert_eq!((n.point, n.text.as_str()), (p, "weave"));
        assert_eq!(reopened.matching(&normal).count(), 0);
        assert_eq!(reopened.matching(&different_bytes).count(), 0);
        assert_eq!(Book::load(other.path()).unwrap().matching(&base).count(), 0);
        let before = std::fs::read(root.path().join(INDEX)).unwrap();
        assert!(
            book.write(root.path(), &base, Edit::Remove(n.id), || Ok(()))
                .is_err()
        );
        assert!(
            latest
                .write(root.path(), &normal, Edit::Remove(n.id), || Ok(()))
                .is_err()
        );
        assert!(
            latest
                .write(root.path(), &base, Edit::Remove(n.id), || Err(
                    "Changed source".into()
                ))
                .is_err()
        );
        assert_eq!(std::fs::read(root.path().join(INDEX)).unwrap(), before);
        assert_eq!(
            latest
                .write(root.path(), &base, Edit::Remove(n.id), || Ok(()))
                .unwrap()
                .matching(&base)
                .count(),
            0
        );
    }
}
