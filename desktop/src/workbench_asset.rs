//! Read a single managed Assets review slot without changing any saved state.
use crate::{
    assets_catalog, characters, glb, projects,
    viewer_inspect::{review, same_object},
    workspace::{Revision, Slot},
};
use std::{
    fs::{File, Metadata},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub(crate) struct Request {
    pub root: PathBuf,
    pub asset: String,
    pub slot: Slot,
    pub digest: String,
}

pub(crate) struct Opened {
    pub request: Request,
    project: String,
    pub title: String,
    pub revision: Revision,
    stamp: Metadata,
    encoded: Arc<Vec<u8>>,
}

impl Request {
    pub fn folder(&self) -> PathBuf {
        self.root.join("assets").join(&self.asset)
    }

    fn model_path(&self) -> PathBuf {
        Path::new("assets")
            .join(&self.asset)
            .join("objects")
            .join(format!("{}.glb", self.digest))
    }

    fn binding(&self) -> Result<(String, String, Revision), String> {
        if !assets_catalog::valid_id(&self.asset)
            || !characters::valid_digest(&self.digest)
            || !matches!(self.slot, Slot::Current | Slot::Candidate)
        {
            return Err("Choose an exact Current or Candidate asset revision.".into());
        }
        let (root, info) = projects::inspect_project(&self.root)?;
        if root != self.root {
            return Err("The native project location changed.".into());
        }
        let catalog = assets_catalog::Catalog::from_stream(projects::open_regular_member(
            &root,
            Path::new(assets_catalog::INDEX),
        )?)?;
        let card = catalog
            .get(&self.asset)
            .ok_or("That asset is not in this project.")?;
        let state = review(&root, &self.folder())?;
        let revision = state
            .get(self.slot)
            .filter(|rev| rev.id() == self.digest)
            .ok_or("The selected asset slot changed. Reopen its current revision.")?;
        Ok((info.id, card.name.clone(), revision.clone()))
    }

    fn file(&self) -> Result<File, String> {
        projects::open_regular_member(&self.root, &self.model_path())
    }

    pub fn open(self) -> Result<(Opened, glb::Scene), String> {
        let (project, title, revision) = self.binding()?;
        let reader = self.file()?;
        let stamp = reader.metadata().map_err(|e| e.to_string())?;
        let scene = glb::load_sized_verified_stream(
            PathBuf::from(revision.display_name()),
            reader,
            stamp.len(),
            &self.digest,
        )?;
        let opened = Opened {
            request: self,
            project,
            title,
            revision,
            stamp,
            encoded: scene.bytes.clone(),
        };
        opened.recheck()?;
        Ok((opened, scene))
    }
}

impl Opened {
    pub(crate) fn project_id(&self) -> &str {
        &self.project
    }

    pub(crate) fn with_note_target<T>(
        &self,
        finish: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_review_target(|_| finish())
    }

    fn with_review_target<T>(
        &self,
        finish: impl FnOnce(&crate::workspace::Review) -> Result<T, String>,
    ) -> Result<T, String> {
        self.recheck()?;
        let root = &self.request.root;
        let folder = self.request.folder();
        let _card = assets_catalog::Catalog::open(root)?.lock(root)?;
        let state = review(root, &folder)?;
        let _review = state.lock(&folder)?;
        self.recheck()?;
        let (_, digest) =
            projects::stream(self.request.file()?, std::io::sink(), self.stamp.len())?;
        if digest != self.request.digest {
            return Err("The saved asset GLB bytes changed.".into());
        }
        self.recheck()?;
        finish(&state)
    }

    pub(crate) fn stage_texture_edit(
        &self,
        bytes: &[u8],
        origin: crate::workspace::TextureEdit,
        verify_package: impl FnOnce() -> Result<(), String>,
    ) -> Result<crate::workspace::Review, String> {
        self.with_review_target(|state| {
            self.check_approved_current()?;
            verify_package()?;
            self.check_approved_current()?;
            state.stage_texture_candidate_locked(&self.request.folder(), bytes, origin)
        })
    }

    pub(crate) fn stage_geometry_edit(
        &self,
        bytes: &[u8],
        origin: crate::workspace::GeometryEdit,
        verify_package: impl FnOnce() -> Result<(), String>,
    ) -> Result<crate::workspace::Review, String> {
        self.with_review_target(|state| {
            self.check_approved_current()?;
            verify_package()?;
            self.check_approved_current()?;
            state.stage_geometry_candidate_locked(&self.request.folder(), bytes, origin)
        })
    }

    pub(crate) fn check_approved_current(&self) -> Result<(), String> {
        self.recheck()?;
        let root = &self.request.root;
        let catalog = assets_catalog::Catalog::from_stream(projects::open_regular_member(
            root,
            Path::new(assets_catalog::INDEX),
        )?)?;
        let state = review(root, &self.request.folder())?;
        if self.request.slot != Slot::Current
            || state
                .current
                .as_ref()
                .is_none_or(|rev| rev.id() != self.request.digest)
            || catalog
                .get(&self.request.asset)
                .is_none_or(|card| !card.export_ready(&state))
        {
            return Err("Choose an approved Current asset without a pending Candidate.".into());
        }
        Ok(())
    }

    pub(crate) fn encoded(&self) -> &[u8] {
        &self.encoded
    }

    // At delivery and on returning to review, check identity and slot again
    // without substituting whatever model is now in the slot.
    pub fn recheck(&self) -> Result<(), String> {
        let (project, title, revision) = self.request.binding()?;
        if project != self.project
            || title != self.title
            || revision != self.revision
            || !same_object(
                &self.stamp,
                &self.request.file()?.metadata().map_err(|e| e.to_string())?,
            )
        {
            return Err("The asset card, selected revision or model file changed.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind, PendingAsset, tests::triangle},
        workspace::Review,
    };
    use std::fs;

    #[test]
    fn exact_asset_card_slot_and_bytes_cannot_be_substituted() {
        let t = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(t.path().join("app"));
        let project = lib.create("Exact managed Workbench").unwrap();
        let root = &project.root;
        let inputs = t.path().join("inputs");
        fs::create_dir(&inputs).unwrap();
        let mk = |name: &str, content: &[u8]| {
            let folder = inputs.join(name);
            fs::create_dir(&folder).unwrap();
            let file = folder.join("Same.glb");
            fs::write(&file, content).unwrap();
            PendingAsset::from_path(file, Kind::Prop).unwrap()
        };
        let (catalog, reviews) = Catalog::default()
            .import_batch(root, &[mk("one", &triangle(1.)), mk("two", &triangle(2.))])
            .unwrap();
        let a = &catalog.entries[0];
        let b = &catalog.entries[1];
        assert_eq!(a.name, b.name);
        let baseline = reviews[&a.id].current.as_ref().unwrap();
        let other = reviews[&b.id].current.as_ref().unwrap();
        let folder = a.path(root);
        let catalog = catalog.approve(root, &a.id, baseline.id()).unwrap();
        let (staged, _) = reviews[&a.id]
            .stage(&folder, "Same.glb", &triangle(3.))
            .unwrap();
        let candidate = staged.candidate.as_ref().unwrap();
        let mut req = Request {
            root: root.clone(),
            asset: a.id.clone(),
            slot: Slot::Current,
            digest: baseline.id().into(),
        };
        let (current, scene) = req.clone().open().unwrap();
        assert_eq!(&*scene.bytes, &triangle(1.));
        assert_eq!(current.title, a.name);
        req.slot = Slot::Candidate;
        assert!(req.clone().open().is_err());
        req.digest = candidate.id().into();
        let (opened, scene) = req.clone().open().unwrap();
        assert_eq!(&*scene.bytes, &triangle(3.));
        assert_eq!(opened.revision.id(), candidate.id());
        let shown = crate::workbench::describe_managed_glb(&scene, &req.digest).unwrap();
        assert_eq!(shown.triangles, 1);
        assert_eq!(shown.source_sha256, candidate.id());
        let wrong = Request {
            asset: b.id.clone(),
            slot: Slot::Current,
            ..req.clone()
        };
        assert!(wrong.clone().open().is_err());
        let right = Request {
            digest: other.id().into(),
            ..wrong
        };
        assert_eq!(&*right.open().unwrap().1.bytes, &triangle(2.));
        assert_eq!(Catalog::open(root).unwrap(), catalog);
        assert_eq!(Review::open(&folder).unwrap(), staged);
        fs::write(candidate.path(&folder), triangle(4.)).unwrap();
        assert!(opened.recheck().is_err());
        assert!(req.clone().open().is_err());
        fs::write(candidate.path(&folder), triangle(3.)).unwrap();
        staged.keep(&folder).unwrap();
        assert!(req.open().is_err());
        current.recheck().unwrap();
    }
}
