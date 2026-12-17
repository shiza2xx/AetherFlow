use super::*;

#[test]
fn exact_character_archive_mcp_preserves_scope_and_invalidates_old_previews() {
    let home = tempfile::tempdir().unwrap();
    let library = projects::Library::at(home.path().join("library"));
    let project = library.create("Archive proof").unwrap();
    let root = &project.root;
    let catalog = characters::Catalog::open(root)
        .unwrap()
        .create(root, "Same name")
        .unwrap()
        .create(root, "Same name")
        .unwrap();
    let target = catalog.entries[0].id.clone();
    let decoy = catalog.selected().unwrap().id.clone();
    let scope = Scope {
        root: root.clone(),
        id: project.info.id.clone(),
    };
    let call = |tool, input: J| scope.call(tool, input.as_object().unwrap());
    let preview = |mode: &str| {
        call(
            "character_delete_preview",
            json!({"projectId":scope.id,"id":target,"mode":mode}),
        )
        .unwrap()["previewSha256"]
            .clone()
    };
    let before = preview("archive");
    let (review, _) = crate::workspace::Review::default()
        .stage(
            &catalog.get(&target).unwrap().path(root),
            "new.glb",
            b"new review witness",
        )
        .unwrap();
    let commit = |id: &str, action, hash: J| {
        call(
            action,
            json!({"projectId":scope.id,"id":id,"previewSha256":hash}),
        )
    };
    assert!(commit(&target, "character_delete", before).is_err());
    let archive = preview("archive");
    assert!(commit(&decoy, "character_delete", archive.clone()).is_err());
    commit(&target, "character_delete", archive.clone()).unwrap();
    let archived = call("character_list_deleted", json!({"projectId":scope.id})).unwrap();
    assert_eq!(archived.as_array().unwrap().len(), 1);
    assert_eq!(archived[0]["id"], target);
    assert!(call("guided_workflow_get", json!({"id":target})).is_err());

    let restore = preview("restore");
    assert!(commit(&target, "character_restore", archive.clone()).is_err());
    assert_eq!(
        commit(&target, "character_restore", restore).unwrap()["applied"],
        true
    );
    assert!(commit(&target, "character_delete", archive).is_err());
    let reopened = characters::Catalog::open(root).unwrap();
    assert_eq!(reopened.selected().unwrap().id, decoy);
    assert_eq!(
        crate::workspace::Review::open(&reopened.get(&target).unwrap().path(root))
            .unwrap()
            .current,
        review.current
    );
}
