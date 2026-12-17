use super::*;
use crate::{
    production::{LocalReferenceFiles, texture_handoff_fixture},
    projects::{Library, Project},
};
use serde_json::Value;
use tempfile::TempDir;

struct Fixture {
    _project: TempDir,
    outside: TempDir,
    target: TextureCopyTarget,
    package: LocalReferenceFiles,
    route: Route,
}

fn seed() -> Fixture {
    let (_project, scope, route) = texture_handoff_fixture();
    let partition = route.group_run().unwrap().manifest.sha256.clone();
    let mut target = TextureCopyTarget {
        scope,
        index: 0,
        partition,
        lineage: "0".repeat(64),
    };
    let missing = target.verify();
    assert!(missing.is_err());
    let outside = tempfile::tempdir().unwrap();
    let (package, guards) = target
        .scope
        .prepare_texture_group_package(0, &target.partition, None)
        .unwrap();
    drop(guards);
    target.lineage = package.lineage.clone();
    Fixture {
        _project,
        outside,
        target,
        package,
        route,
    }
}

fn choose(f: &Fixture) -> TextureCopyDestination {
    TextureCopyDestination::choose(&f.target.scope.root, f.outside.path()).unwrap()
}

fn package_payload(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut payload: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            (
                entry.file_name().into_string().unwrap(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    payload.sort_by(|a, b| a.0.cmp(&b.0));
    payload
}

#[test]
fn exact_stage9_texture_copy_only_saves_three_verified_original_members_and_portable_receipt() {
    let f = seed();
    let before = package_payload(&f.package.directory);
    let mut wrong = f.target.clone();
    wrong.index = 1;
    assert!(wrong.verify().is_err());
    assert!(wrong.scope.texture_group.is_some());
    wrong.scope.texture_group = Some("upper_body".into());
    assert!(wrong.verify().is_err());
    wrong = f.target.clone();
    wrong.partition = "f".repeat(64);
    assert!(wrong.verify().is_err());
    let source = f.target.verify().unwrap();
    let prepared = source.stage(choose(&f)).unwrap();
    assert_eq!(f.outside.path().read_dir().unwrap().count(), 1);
    assert!(f.outside.path().read_dir().unwrap().all(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".Texture-head-")
    }));
    let exported = prepared.publish().unwrap();
    assert!(exported.starts_with(f.outside.path()));
    assert_eq!(package_payload(&f.package.directory), before);
    let payload = package_payload(&exported);
    let source_payload = payload
        .iter()
        .filter(|(n, _)| n != RECEIPT)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(source_payload, before);
    assert_eq!(payload.len(), 4);
    let receipt: Value =
        serde_json::from_slice(&fs::read(exported.join(RECEIPT)).unwrap()).unwrap();
    assert_eq!(receipt.as_object().unwrap().len(), 11);
    assert_eq!(receipt["format"], 1);
    assert_eq!(receipt["kind"], "stage9-texture-group-copy");
    assert_eq!(receipt["stage"], "texture-references");
    assert_eq!(receipt["projectId"], f.target.scope.project);
    assert_eq!(receipt["characterId"], f.target.scope.card);
    assert_eq!(receipt["workflowRevision"], f.target.scope.revision);
    assert_eq!(receipt["groupId"], "head");
    assert_eq!(receipt["groupIndex"], 0);
    assert_eq!(receipt["partitionSha256"], f.target.partition);
    assert_eq!(receipt["lineage"], f.target.lineage);
    let files = receipt["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    for (row, role) in files
        .iter()
        .zip(["group-model", "front-paint", "back-paint"])
    {
        assert_eq!(row.as_object().unwrap().len(), 4);
        assert_eq!(row["role"], role);
        let name = row["name"].as_str().unwrap();
        let source = before.iter().find(|(n, _)| n == name).unwrap();
        assert_eq!(row["bytes"], source.1.len());
        assert_eq!(row["sha256"], digest(&source.1));
    }
    assert!(
        !receipt
            .to_string()
            .contains(f.target.scope.root.to_str().unwrap())
    );
    assert!(
        !receipt
            .to_string()
            .contains(f.outside.path().to_str().unwrap())
    );

    let again = f
        .target
        .verify()
        .unwrap()
        .stage(choose(&f))
        .unwrap()
        .publish()
        .unwrap();
    assert_ne!(again, exported);
    assert_eq!(package_payload(&again), payload);
    assert_eq!(package_payload(&exported), payload);
    let char_root = f
        .target
        .scope
        .root
        .join("characters")
        .join(&f.target.scope.card);
    assert_eq!(Route::open(&char_root).unwrap(), f.route);
}

#[test]
fn exact_stage9_texture_copy_refuses_changed_source_before_or_after_staging() {
    let f = seed();
    let checked = f.target.verify().unwrap();
    let package = &f.package.files[1].1;
    let same = fs::read(package).unwrap();
    fs::rename(package, f.outside.path().join("displaced-original")).unwrap();
    fs::write(package, &same).unwrap(); // identical payload, wrong previously checked object
    assert!(checked.stage(choose(&f)).is_err());
    assert_eq!(f.outside.path().read_dir().unwrap().count(), 1);
    assert_eq!(
        fs::read(f.outside.path().join("displaced-original")).unwrap(),
        same
    );

    let checked = f.target.verify().unwrap();
    let pending = checked.stage(choose(&f)).unwrap();
    let char_dir = f
        .target
        .scope
        .root
        .join("characters")
        .join(&f.target.scope.card);
    let original = f
        .route
        .get(crate::production::Slot::Texture(
            0,
            crate::production::Face::Front,
        ))
        .unwrap()
        .path(&char_dir);
    let original_bytes = fs::read(&original).unwrap();
    fs::rename(&original, f.outside.path().join("displaced-accepted")).unwrap();
    fs::write(&original, &original_bytes).unwrap();
    assert!(pending.publish().is_err());
    let remaining: Vec<_> = f
        .outside
        .path()
        .read_dir()
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(remaining.len(), 2);
    assert!(
        remaining
            .iter()
            .all(|name| name.to_string_lossy().starts_with("displaced-"))
    );

    let checked = f.target.verify().unwrap();
    let pending = checked.stage(choose(&f)).unwrap();
    let leaf = pending.stage.leaf.clone();
    fs::write(
        pending.stage.copy.anchored().join(RECEIPT),
        b"not the same receipt",
    )
    .unwrap();
    assert!(pending.publish().is_err());
    assert!(!f.outside.path().join(leaf).exists());
    assert_eq!(f.outside.path().read_dir().unwrap().count(), 2);
}

#[test]
fn exact_stage9_texture_copy_does_not_replace_an_existing_even_empty_final_folder() {
    let f = seed();
    let pending = f.target.verify().unwrap().stage(choose(&f)).unwrap();
    let final_path = f.outside.path().join(&pending.stage.leaf);
    fs::create_dir(&final_path).unwrap();
    let old = fs::symlink_metadata(&final_path).unwrap();
    assert!(pending.publish().is_err());
    assert!(same_object(
        &old,
        &fs::symlink_metadata(&final_path).unwrap()
    ));
    assert_eq!(final_path.read_dir().unwrap().count(), 0);
    assert_eq!(f.outside.path().read_dir().unwrap().count(), 1);
    assert!(TextureCopyDestination::choose(&f.target.scope.root, &f.package.directory).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn exact_stage9_texture_copy_handles_parent_rename_and_replacement_on_both_sides_of_staging() {
    let f = seed();
    let root = &f.target.scope.root;
    let outside = f.outside.path();
    let chosen = outside.join("chosen");
    let moved = outside.join("moved");
    fs::create_dir(&chosen).unwrap();
    let destination = TextureCopyDestination::choose(root, &chosen).unwrap();
    fs::rename(&chosen, &moved).unwrap();
    fs::create_dir(&chosen).unwrap();
    fs::write(chosen.join("keep"), b"substitute file").unwrap();
    assert!(f.target.verify().unwrap().stage(destination).is_err());
    assert_eq!(moved.read_dir().unwrap().count(), 0);
    assert_eq!(
        package_payload(&chosen),
        [("keep".into(), b"substitute file".to_vec())]
    );
    fs::remove_dir(&moved).unwrap();

    let destination = TextureCopyDestination::choose(root, &chosen).unwrap();
    let pending = f.target.verify().unwrap().stage(destination).unwrap();
    fs::rename(&chosen, &moved).unwrap();
    fs::create_dir(&chosen).unwrap();
    fs::write(chosen.join("leave"), b"new regular parent").unwrap();
    assert!(pending.publish().is_err());
    assert_eq!(
        package_payload(&moved),
        [("keep".into(), b"substitute file".to_vec())]
    );
    assert_eq!(
        package_payload(&chosen),
        [("leave".into(), b"new regular parent".to_vec())]
    );

    let link = outside.join("alias");
    std::os::unix::fs::symlink(&chosen, &link).unwrap();
    assert!(TextureCopyDestination::choose(root, &link).is_err());
}

#[test]
fn exact_stage9_texture_copy_requires_fresh_prepare_after_portable_restore() {
    let f = seed();
    let library_home = tempfile::tempdir().unwrap();
    let library = Library::at(library_home.path().join("library"));
    let original = Project::open(&f.target.scope.root).unwrap();
    let snapshot = library.backup(&original, None).unwrap();
    let restored = library.restore(&snapshot).unwrap();
    let mut target = f.target.clone();
    target.scope.root = restored.root.clone();
    assert!(target.verify().is_err()); // historical original project ID cannot bind the clone
    target.scope.project = restored.info.id.clone();
    assert!(target.verify().is_err()); // neither the old package nor its lineage is portable state
    let (package, guards) = target
        .scope
        .prepare_texture_group_package(0, &target.partition, None)
        .unwrap();
    drop(guards);
    assert_ne!(package.lineage, f.package.lineage);
    assert_eq!(
        package_payload(&package.directory),
        package_payload(&f.package.directory)
    );
    assert!(target.verify().is_err()); // same members with the stale original project lineage
    target.lineage = package.lineage;
    let destination = TextureCopyDestination::choose(&restored.root, f.outside.path()).unwrap();
    let saved = target
        .verify()
        .unwrap()
        .stage(destination)
        .unwrap()
        .publish()
        .unwrap();
    let receipt: Value = serde_json::from_slice(&fs::read(saved.join(RECEIPT)).unwrap()).unwrap();
    assert_eq!(receipt["projectId"], restored.info.id);
    assert_ne!(receipt["projectId"], original.info.id);
    assert_eq!(receipt["characterId"], f.target.scope.card);
    assert_eq!(receipt["workflowRevision"], f.target.scope.revision);
    assert_eq!(receipt["lineage"], target.lineage);
}
