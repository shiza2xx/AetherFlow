use super::*;
use crate::production::character_reference_plan::{SOURCE_REFRESH_STALE, SourceScope};

struct Fixture {
    project: projects::Project,
    library: projects::Library,
    _home: tempfile::TempDir,
    target: String,
    neighbor: String,
    concept: String,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let library = projects::Library::at(home.path().join("library"));
        let project = library.create("Same project title").unwrap();
        let root = &project.root;
        let first = home.path().join("front.png");
        let second = home.path().join("profile.jpg");
        image::RgbImage::from_pixel(17, 13, image::Rgb([190, 50, 94]))
            .save(&first)
            .unwrap();
        image::RgbImage::from_pixel(19, 11, image::Rgb([50, 210, 100]))
            .save(&second)
            .unwrap();
        let cat = Catalog::open(root)
            .unwrap()
            .create(root, "Same character title")
            .unwrap()
            .create(root, "Same character title")
            .unwrap();
        let (gallery, concept) = Gallery::open(root)
            .unwrap()
            .import(
                root,
                None,
                &[first, second],
                Some("Same concept label"),
                None,
            )
            .unwrap();
        assert_eq!(gallery.get(&concept).unwrap().images.len(), 2);
        Self {
            target: cat.entries[0].id.clone(),
            neighbor: cat.selected().unwrap().id.clone(),
            project,
            library,
            _home: home,
            concept,
        }
    }

    fn root(&self) -> &Path {
        &self.project.root
    }

    fn folder(&self) -> PathBuf {
        self.root().join("characters").join(&self.target)
    }

    fn gallery(&self) -> Gallery {
        Gallery::open(self.root()).unwrap()
    }

    fn catalog(&self) -> Catalog {
        Catalog::open(self.root()).unwrap()
    }

    fn request(&self, which: usize) -> GallerySourceAdd {
        let gallery = self.gallery();
        let concept = gallery.get(&self.concept).unwrap();
        GallerySourceAdd {
            project_id: self.project.info.id.clone(),
            id: self.target.clone(),
            expected_revision: Route::open(&self.folder()).unwrap().revision,
            expected_source_sha256s: self
                .catalog()
                .get(&self.target)
                .unwrap()
                .references
                .iter()
                .map(|r| r.digest().to_owned())
                .collect(),
            concept_id: concept.id.clone(),
            concept_revision: concept.revision,
            image_sha256: concept.images[which].sha256.clone(),
        }
    }

    fn call(&self, request: GallerySourceAdd) -> R<Value> {
        add_gallery_source(self.root(), &self.project.info.id, request)
    }
}

#[test]
fn managed_gallery_source_add_copies_only_selected_image_and_current_repeat_is_noop() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let stale = f.request(1);
    let source = f.gallery().get(&f.concept).unwrap().images[1].clone();
    let original = fs::read(source.path(f.root())).unwrap();
    let gallery_index = fs::read(f.root().join(gallery::INDEX)).unwrap();
    let result = f.call(f.request(1)).unwrap();
    assert_eq!(result.as_object().unwrap().len(), 9);
    assert_eq!(result["projectId"], f.project.info.id);
    assert_eq!(result["characterId"], f.target);
    assert_eq!(result["conceptId"], f.concept);
    assert_eq!(result["imageSha256"], source.sha256);
    assert_eq!(result["sourceSha256s"], json!([source.sha256]));
    assert_eq!(
        (result["revision"].as_u64(), result["completed"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(result["added"], true);
    assert!(!f.folder().join(crate::production::INDEX).exists());
    let after = f.catalog();
    assert_eq!(after.active.as_deref(), Some(f.neighbor.as_str()));
    assert_eq!(after.get(&f.neighbor), catalog.get(&f.neighbor));
    let original_card = catalog.get(&f.target).unwrap();
    let card = after.get(&f.target).unwrap();
    let mut only_reference = original_card.clone();
    only_reference.references = card.references.clone();
    assert_eq!(&only_reference, card);
    let reference = &card.references[0];
    assert_eq!(reference.extension, "jpg");
    assert_eq!(reference.name, "profile.jpg");
    assert_eq!(fs::read(reference.source(&f.folder())).unwrap(), original);
    assert!(image::open(reference.thumb(&f.folder())).is_ok());
    assert_eq!(
        fs::read(f.root().join(gallery::INDEX)).unwrap(),
        gallery_index
    );
    let manifest = fs::read(f.root().join(INDEX)).unwrap();
    assert_eq!(f.call(stale).unwrap_err(), STALE);
    assert_eq!(f.call(f.request(1)).unwrap()["added"], false);
    assert_eq!(fs::read(f.root().join(INDEX)).unwrap(), manifest);
    assert_eq!(f.folder().join("references").read_dir().unwrap().count(), 2);
    fs::write(reference.source(&f.folder()), b"not the registered JPEG").unwrap();
    assert!(f.call(f.request(1)).is_err());
    assert_eq!(fs::read(f.root().join(INDEX)).unwrap(), manifest);
}

#[test]
fn managed_gallery_source_add_preserves_stage0_cas_and_retained_reopened_history() {
    let f = Fixture::new();
    let root = f.root();
    let route = Route::open(&f.folder()).unwrap();
    let pre = f.catalog();
    let cached =
        SourceScope::new(root, &f.project.info.id, pre.get(&f.target).unwrap(), 0).unwrap();
    let reply = f.call(f.request(0)).unwrap();
    let digest = reply["imageSha256"].as_str().unwrap();
    assert!(
        cached
            .advance(&route)
            .err()
            .is_some_and(|e| e == SOURCE_REFRESH_STALE)
    );
    assert!(!f.folder().join(crate::production::INDEX).exists());
    let now = f.catalog();
    let live = SourceScope::new(root, &f.project.info.id, now.get(&f.target).unwrap(), 0).unwrap();
    let advanced = live.advance(&route).unwrap();
    assert_eq!((advanced.completed, advanced.revision), (1, 1));
    assert_eq!(advanced.source, [digest]);
    assert!(f.call(f.request(0)).is_err()); // even an exact duplicate cannot act outside Source
    assert!(f.call(f.request(1)).is_err());
    let reopened = advanced.reopen(&f.folder(), 0).unwrap();
    assert_eq!(reopened.source, [digest]); // preserved historical input, not overwritten by append
    let old_route = fs::read(f.folder().join(crate::production::INDEX)).unwrap();
    let mut stale = f.request(1);
    stale.expected_revision -= 1;
    assert_eq!(f.call(stale).unwrap_err(), STALE);
    let result = f.call(f.request(1)).unwrap();
    assert_eq!(result["sourceSha256s"][0], digest);
    assert_eq!(result["sourceSha256s"].as_array().unwrap().len(), 2);
    assert_eq!(result["completed"], 0);
    assert_eq!(result["revision"], reopened.revision);
    assert_eq!(
        fs::read(f.folder().join(crate::production::INDEX)).unwrap(),
        old_route
    );
}

#[test]
fn managed_gallery_source_add_refuses_explicit_foreign_archive_wrong_member_and_portable_old_owner()
{
    let f = Fixture::new();
    let root = f.root();
    let gallery = f.gallery();
    let concept = gallery.get(&f.concept).unwrap();
    let chosen = concept.images[0].clone();
    let archive_stale = f.request(0);
    let raw = fs::read(root.join(INDEX)).unwrap();
    let mut wrong = f.request(0);
    wrong.image_sha256 = "e".repeat(64);
    assert!(f.call(wrong).is_err());
    let mut wrong = f.request(0);
    wrong.id = "character-zzzzzz".into();
    assert!(f.call(wrong).is_err());
    let mut wrong = f.request(0);
    wrong.concept_revision += 1;
    assert!(f.call(wrong).is_err());
    let archived = gallery.archive(root, &f.concept, true).unwrap();
    assert!(f.call(archive_stale).is_err());
    assert!(f.call(f.request(0)).unwrap_err().contains("archived"));
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), raw);
    let live = archived.archive(root, &f.concept, false).unwrap();
    let (linked, linked_catalog, warning) = live.start_character(root, &f.concept).unwrap();
    assert!(warning.is_none());
    let linked_id = linked
        .get(&f.concept)
        .unwrap()
        .character_id
        .as_deref()
        .unwrap();
    assert_eq!(linked_catalog.selected().unwrap().id, linked_id);
    assert!(
        f.call(f.request(0))
            .unwrap_err()
            .contains("different character")
    );
    let mut proper = f.request(0);
    proper.id = linked_id.to_owned();
    proper.expected_source_sha256s = linked_catalog
        .get(linked_id)
        .unwrap()
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect();
    assert_eq!(f.call(proper).unwrap()["added"], false);
    let file = chosen.path(root);
    let snapshot = f.library.backup(&f.project, None).unwrap();
    let restored = f.library.restore(&snapshot).unwrap();
    assert_ne!(restored.info.id, f.project.info.id);
    assert_eq!(
        add_gallery_source(&restored.root, &restored.info.id, f.request(0)).unwrap_err(),
        "The requested project does not match this session."
    );
    assert!(fs::read(file).is_ok());
    assert!(f.catalog().get(&f.target).unwrap().references.is_empty());
}

#[test]
#[cfg(unix)]
fn managed_gallery_source_add_late_same_bytes_new_inode_and_collision_leave_no_adoption() {
    let f = Fixture::new();
    let root = f.root();
    let source = f.gallery().get(&f.concept).unwrap().images[0].clone();
    let path = source.path(root);
    let mut bytes = fs::read(&path).unwrap();
    let baseline = fs::read(root.join(INDEX)).unwrap();
    let retained = f._home.path().join("retained-original");
    let child = f.folder().join("references");
    let error = attach(root, &f.project.info.id, f.request(0), || {
        assert_eq!(child.read_dir().unwrap().count(), 2); // private prepared copies only
        fs::rename(&path, &retained).unwrap();
        fs::write(&path, &bytes).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error, CUSTODY);
    assert!(!child.exists());
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), baseline);
    assert!(!f.folder().join(crate::production::INDEX).exists());
    fs::remove_file(&path).unwrap();
    fs::rename(&retained, &path).unwrap();

    fs::create_dir(&child).unwrap();
    let sentinel = child.join(format!("{}.preview.png", source.sha256));
    fs::write(&sentinel, b"unowned conflict, do not replace").unwrap();
    assert!(f.call(f.request(0)).is_err());
    assert_eq!(child.read_dir().unwrap().count(), 1);
    assert_eq!(
        fs::read(&sentinel).unwrap(),
        b"unowned conflict, do not replace"
    );
    fs::remove_file(&sentinel).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert!(f.call(f.request(0)).is_err());
    assert_eq!(child.read_dir().unwrap().count(), 0);
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), baseline);
}

#[test]
#[cfg(target_os = "linux")]
fn managed_gallery_source_add_late_destination_and_route_file_replacement_keep_both_scopes_intact()
{
    let f = Fixture::new();
    let root = f.root();
    let before = fs::read(root.join(INDEX)).unwrap();
    let relative = f.folder().join("references");
    let moved = f.folder().join("references-held");
    let error = attach(root, &f.project.info.id, f.request(1), || {
        let staged = relative.read_dir().unwrap().count();
        assert_eq!(staged, 2);
        fs::rename(&relative, &moved).unwrap();
        fs::create_dir(&relative).unwrap();
        fs::write(
            relative.join("sentinel"),
            b"new folder belongs to the caller",
        )
        .unwrap();
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error, TARGET);
    assert_eq!(
        fs::read(relative.join("sentinel")).unwrap(),
        b"new folder belongs to the caller"
    );
    assert_eq!(relative.read_dir().unwrap().count(), 1);
    assert_eq!(moved.read_dir().unwrap().count(), 0);
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);

    let route = f.folder().join(crate::production::INDEX);
    let same_default = serde_json::to_vec(&Route::default()).unwrap();
    let error = attach(root, &f.project.info.id, f.request(0), || {
        assert!(!route.exists());
        fs::write(&route, &same_default).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error, STALE);
    assert_eq!(fs::read(&route).unwrap(), same_default);
    assert_eq!(relative.read_dir().unwrap().count(), 1);
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
}
