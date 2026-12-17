//! Exact reversible archive of a native Character and its write authority.
use super::{Catalog, Character};
use crate::projects;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Lifecycle {
    generation: u64,
}
impl Lifecycle {
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn initial(&self) -> bool {
        self.generation == 0
    }

    pub(super) fn archived(&self) -> bool {
        self.generation % 2 == 1
    }

    pub(super) fn valid(&self) -> bool {
        // Leave room to restore the last archive.
        self.generation < u64::MAX
    }

    fn next(self) -> Result<Self, String> {
        let next = Self {
            generation: self
                .generation
                .checked_add(1)
                .ok_or("Character history is full.")?,
        };
        if !next.valid() {
            return Err("Character history is full.".into());
        }
        Ok(next)
    }
}

/// Not a storage path supplied by the UI. Binds confirmation to a verified
/// project root, project ID, exact saved card and pre-transition generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Transition {
    root: PathBuf,
    project: String,
    shown: Character,
    production: Option<String>,
    review: Option<String>,
}

fn fingerprint(root: &Path, file: &Path) -> Result<Option<String>, String> {
    let Some(meta) = projects::checked(root, file)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return Err("Archived stage index is unsafe.".into());
    }
    let file = projects::open_regular_member(root, file)?;
    let (n, digest) = projects::stream(file, std::io::sink(), meta.len())?;
    if n != meta.len() {
        return Err("Archived stage index changed. Preview again.".into());
    }
    Ok(Some(digest))
}

impl Transition {
    pub(crate) fn proof(&self) -> Result<String, String> {
        let bytes = serde_json::to_vec(&(
            &self.root,
            &self.project,
            &self.shown,
            &self.production,
            &self.review,
        ))
        .map_err(|e| e.to_string())?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    pub(crate) fn card(&self) -> &Character {
        &self.shown
    }
    pub(crate) fn restoring(&self) -> bool {
        self.shown.lifecycle.archived()
    }
}

impl Catalog {
    pub(super) fn entry(&self, id: &str) -> Option<&Character> {
        self.entries.iter().find(|c| c.id == id)
    }

    pub(crate) fn lifecycle_preview(
        root: &Path,
        expected_project: &str,
        id: &str,
        restoring: bool,
    ) -> Result<Transition, String> {
        let (root, info) = projects::inspect_project(root)?;
        if info.id != expected_project || !super::valid_id(id) {
            return Err("Use an exact character in the open project.".into());
        }
        let catalog = projects::open_regular_member(&root, Path::new(super::INDEX))
            .and_then(Self::from_stream)?;
        let card = catalog.entry(id).ok_or("Character not found.")?;
        if card.lifecycle.archived() != restoring {
            return Err(if restoring {
                "Character is not archived."
            } else {
                "Character is already archived."
            }
            .into());
        }
        let dir = Path::new("characters").join(id);
        if !projects::checked(&root, &dir)?.is_some_and(|meta| meta.is_dir()) {
            return Err("Character folder is missing or unsafe.".into());
        }
        let production = fingerprint(&root, &dir.join(crate::production::INDEX))?;
        let review = fingerprint(&root, &dir.join(crate::workspace::INDEX))?;
        Ok(Transition {
            root,
            project: info.id,
            shown: card.clone(),
            production,
            review,
        })
    }

    pub(crate) fn apply_lifecycle(
        root: &Path,
        project_id: &str,
        shown: &Transition,
    ) -> Result<Self, String> {
        let (root, info) = projects::inspect_project(root)?;
        if root != shown.root || info.id != project_id || info.id != shown.project {
            return Err("Archive confirmation belongs to another project.".into());
        }
        let _lock = projects::lease(&root, ".characters.lock")?;
        let mut next = projects::open_regular_member(&root, Path::new(super::INDEX))
            .and_then(Self::from_stream)?;
        let card = next
            .entries
            .iter_mut()
            .find(|item| item.id == shown.shown.id)
            .ok_or("Character not found.")?;
        if *card != shown.shown {
            return Err("Character changed. Review the archive confirmation again.".into());
        }
        let dir = card.path(&root);
        // Current production/review writers check active while holding these
        // same locks. Use the raw leases here so restoring is also possible.
        let _production = crate::production::Route::lease(&dir)?;
        let _review = crate::workspace::Review::lease(&dir)?;
        let current = Self::lifecycle_preview(
            &root,
            project_id,
            &shown.shown.id,
            shown.shown.lifecycle.archived(),
        )?;
        if current != *shown {
            return Err("Character changed. Review the archive confirmation again.".into());
        }
        let next_lifecycle = card.lifecycle.next()?;
        if card.lifecycle.archived() {
            // Publish the unarchive only AFTER old Route and Review tickets
            // are retired. If any write fails/interruption occurs the card
            // remains archived and a retry is safe; no history is rolled back.
            crate::production::Route::retire_archived_card_ticket(&dir)?;
            crate::workspace::Review::rearm_archived_card(&dir, next_lifecycle.generation)?;
        }
        card.lifecycle = next_lifecycle;
        if card.lifecycle.archived() && next.active.as_deref() == Some(&card.id) {
            next.active = None;
        }
        next.write(&root)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{characters::Stage, projects::Library};

    #[test]
    fn exact_reversible_character_archive_keeps_payload_and_refuses_aba() {
        let home = tempfile::tempdir().unwrap();
        let library = Library::at(home.path().join("library"));
        let project = library.create("Archive exact").unwrap();
        let root = &project.root;
        let original = Catalog::open(root)
            .unwrap()
            .create(root, "Same name")
            .unwrap();
        let target = original.selected().unwrap().id.clone();
        let staged = original.stage(root, &target, Stage::Review).unwrap();
        let preview = Catalog::lifecycle_preview(root, &project.info.id, &target, false).unwrap();
        let sentinel = staged.get(&target).unwrap().path(root).join("retained.bin");
        std::fs::write(&sentinel, b"immutable original").unwrap();
        let two = staged.create(root, "Same name").unwrap();
        let decoy = two.selected().unwrap().clone();
        let dir = staged.get(&target).unwrap().path(root);
        let route = crate::production::Route::open(&dir).unwrap();
        let held = route.guard(&dir).unwrap();
        assert!(Catalog::apply_lifecycle(root, &project.info.id, &preview).is_err());
        drop(held);
        let held = projects::lease(root, ".characters.lock").unwrap();
        assert!(Catalog::apply_lifecycle(root, &project.info.id, &preview).is_err());
        drop(held);
        let archived = Catalog::apply_lifecycle(root, &project.info.id, &preview).unwrap();
        assert!(archived.get(&target).is_none());
        assert_eq!(archived.entry(&target).unwrap().stage, Stage::Review);
        assert_eq!(archived.selected(), Some(&decoy));
        assert!(archived.stage(root, &target, Stage::Export).is_err());
        assert!(archived.select(root, &target).is_err());
        assert_eq!(Catalog::open(root).unwrap(), archived);
        assert!(route.guard(&dir).is_err());
        assert!(crate::workspace::Review::default().lock(&dir).is_err());

        let restore = Catalog::lifecycle_preview(root, &project.info.id, &target, true).unwrap();
        let restored = Catalog::apply_lifecycle(root, &project.info.id, &restore).unwrap();
        assert_eq!(restored.get(&target).unwrap().stage, Stage::Review);
        assert!(route.guard(&dir).is_err());
        let current_route = crate::production::Route::open(&dir).unwrap();
        assert!(current_route.revision > route.revision);
        assert_eq!(current_route.completed, route.completed);
        assert!(current_route.guard(&dir).is_ok());
        assert_eq!(restored.selected(), Some(&decoy));
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"immutable original");
        assert!(Catalog::apply_lifecycle(root, &project.info.id, &preview).is_err());
        assert!(two.stage(root, &target, Stage::Export).is_err());
        assert_eq!(Catalog::open(root).unwrap(), restored);
    }
    #[test]
    fn cold_portable_archive_keeps_exact_source_and_review_without_selecting() {
        let home = tempfile::tempdir().unwrap();
        let library = Library::at(home.path().join("library"));
        let project = library.create("Archive backup").unwrap();
        let root = &project.root;
        let input = home.path().join("reference.png");
        image::RgbImage::from_pixel(17, 13, image::Rgb([82, 133, 234]))
            .save(&input)
            .unwrap();
        let catalog = Catalog::open(root).unwrap().create(root, "Artist").unwrap();
        let id = catalog.selected().unwrap().id.clone();
        let catalog = catalog.import_reference(root, &id, &input).unwrap();
        let artist = catalog.get(&id).unwrap();
        let (review, _) = crate::workspace::Review::default()
            .stage(&artist.path(root), "artist.glb", b"archive review witness")
            .unwrap();
        let stage = Catalog::lifecycle_preview(root, &project.info.id, &id, false).unwrap();
        let archived = Catalog::apply_lifecycle(root, &project.info.id, &stage).unwrap();
        assert_eq!(archived.active, None);

        let snapshot = library.backup(&project, None).unwrap();
        let reopened = library.restore(&snapshot).unwrap();
        assert_ne!(reopened.info.id, project.info.id);
        let cold = Catalog::open(&reopened.root).unwrap();
        assert_eq!(cold, archived);
        assert!(cold.selected().is_none());
        assert!(Catalog::apply_lifecycle(&reopened.root, &reopened.info.id, &stage).is_err());
        let thaw =
            Catalog::lifecycle_preview(&reopened.root, &reopened.info.id, &id, true).unwrap();
        let thawed = Catalog::apply_lifecycle(&reopened.root, &reopened.info.id, &thaw).unwrap();
        assert!(thawed.selected().is_none());
        let new_artist = thawed.get(&id).unwrap();
        assert_eq!(new_artist.references, artist.references);
        let new_source = new_artist.references[0].source(&new_artist.path(&reopened.root));
        assert_eq!(
            std::fs::read(new_source).unwrap(),
            std::fs::read(input).unwrap()
        );
        let new_review = crate::workspace::Review::open(&new_artist.path(&reopened.root)).unwrap();
        assert_eq!(new_review.current, review.current);
        assert!(new_review.card_epoch() > review.card_epoch());
        assert!(review.lock(&new_artist.path(&reopened.root)).is_err());
    }
}
