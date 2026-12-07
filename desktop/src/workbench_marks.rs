//! Small project-local notes bound to the exact rendered surface and source pose.
use crate::{characters::valid_digest, projects, raster::Anchor};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const INDEX: &str = "workbench-marks.json";
pub(crate) const LOCK: &str = ".workbench-marks.lock";
const MAX_NOTES: usize = 512;
const MAX_PER_POSE: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub source: String,
    pub geometry: String,
    pub frame: Option<(usize, i32)>,
}
impl Target {
    pub(crate) fn valid(&self) -> bool {
        valid_digest(&self.source)
            && valid_digest(&self.geometry)
            && self.frame.is_none_or(|(index, frame)| {
                index < 512 && (-1_048_574..=1_048_574).contains(&frame)
            })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub id: u64,
    pub target: Target,
    pub anchor: Anchor,
    pub text: String,
}
#[derive(Default, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    revision: u64,
    notes: Vec<Mark>,
}

type R<T> = Result<T, String>;
pub(crate) fn text_shape(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.chars().count() <= 240
        && !text.chars().any(char::is_control)
}
impl Book {
    pub fn load(root: &Path) -> R<Self> {
        if projects::checked(root, Path::new(INDEX))?.is_none() {
            return Ok(Self::default());
        }
        let book: Self = projects::read_json(&root.join(INDEX))?;
        let mut counted = std::collections::BTreeMap::new();
        if book.notes.len() > MAX_NOTES
            || !book.notes.iter().all(|note| {
                let count = counted
                    .entry((
                        &note.target.source,
                        &note.target.geometry,
                        note.target.frame,
                    ))
                    .or_insert(0usize);
                *count += 1;
                *count <= MAX_PER_POSE
                    && note.id != 0
                    && note.id <= book.revision
                    && note.target.valid()
                    && note.anchor.shape()
                    && text_shape(&note.text)
            })
            || book.notes.windows(2).any(|w| w[0].id >= w[1].id)
        {
            return Err("Invalid Workbench marks file; refusing to overwrite it.".into());
        }
        Ok(book)
    }

    pub fn matching<'a>(&'a self, target: &'a Target) -> impl Iterator<Item = &'a Mark> {
        self.notes.iter().filter(move |note| note.target == *target)
    }

    fn edit(&self, root: &Path, change: impl FnOnce(&mut Self) -> R<()>) -> R<Self> {
        let _lock = projects::lease(root, LOCK)?;
        let mut latest = Self::load(root)?;
        if latest.revision != self.revision {
            return Err("Workbench marks changed. Reload this source before editing.".into());
        }
        latest.revision = latest
            .revision
            .checked_add(1)
            .ok_or("Marks revision limit reached.")?;
        change(&mut latest)?;
        projects::write_json(root, INDEX, &latest, false)?;
        Ok(latest)
    }

    pub fn add(&self, root: &Path, target: Target, anchor: Anchor, text: &str) -> R<Self> {
        let text = text.trim();
        if !target.valid() || !anchor.shape() || !text_shape(text) {
            return Err("Enter a short, single-line note (up to 240 characters).".into());
        }
        self.edit(root, |latest| {
            if latest.notes.len() >= MAX_NOTES || latest.matching(&target).count() >= MAX_PER_POSE {
                return Err("Workbench mark limit reached for this project or pose.".into());
            }
            latest.notes.push(Mark {
                id: latest.revision,
                target,
                anchor,
                text: text.into(),
            });
            Ok(())
        })
    }

    pub fn remove(&self, root: &Path, target: &Target, id: u64) -> R<Self> {
        self.edit(root, |latest| {
            let Some(i) = latest
                .notes
                .iter()
                .position(|m| m.id == id && m.target == *target)
            else {
                return Err("This mark is not attached to the displayed pose.".into());
            };
            latest.notes.remove(i);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn survives_reload_without_crossing_pose_revision_or_project() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let t = Target {
            source: "a".repeat(64),
            geometry: "b".repeat(64),
            frame: Some((0, 40)),
        };
        let anchor = Anchor {
            primitive: 0,
            triangle: 0,
            barycentric: [0.5, 0.25, 0.25],
            world: [0.0, 1.0, 2.0],
        };
        let first = Book::load(a.path()).unwrap();
        let saved = first
            .add(a.path(), t.clone(), anchor, "Шов на рукаве")
            .unwrap();
        assert_eq!(saved.matching(&t).next().unwrap().anchor, anchor);
        let reopened = Book::load(a.path()).unwrap();
        assert_eq!(reopened.matching(&t).next().unwrap().text, "Шов на рукаве");
        for changed in [
            Target {
                frame: None,
                ..t.clone()
            },
            Target {
                source: "c".repeat(64),
                ..t.clone()
            },
            Target {
                geometry: "c".repeat(64),
                ..t.clone()
            },
        ] {
            assert_eq!(reopened.matching(&changed).count(), 0);
        }
        assert_eq!(Book::load(b.path()).unwrap().matching(&t).count(), 0);
        assert!(
            first
                .add(a.path(), t.clone(), anchor, "Stale edit")
                .is_err()
        );
        assert_eq!(
            reopened
                .remove(a.path(), &t, 1)
                .unwrap()
                .matching(&t)
                .count(),
            0
        );
    }
}
