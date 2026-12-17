use super::*;

#[test]
fn scoped_character_creation_replays_from_storage_without_selecting_or_mutating_siblings() {
    let home = tempfile::tempdir().unwrap();
    let library = projects::Library::at(home.path().join("library"));
    let project = library.create("Creation").unwrap();
    let root = &project.root;
    let initial = characters::Catalog::open(root)
        .unwrap()
        .create(root, "Aster")
        .unwrap();
    let selected = initial.selected().unwrap().id.clone();
    let scope = || Scope { root: root.clone(), id: project.info.id.clone() };
    let call = |tool, args: J| scope().call(tool, args.as_object().unwrap());
    let request = json!({
        "projectId":project.info.id,"name":"Aster",
        "description":"Серебряные волосы\nДетективное агентство.",
        "idempotencyKey":"character-create-check-1"
    });
    let before = std::fs::read(root.join(characters::INDEX)).unwrap();
    for invalid in [
        json!({"projectId":"project-ssssssssssss","name":"Aster","idempotencyKey":"character-create-check-1"}),
        json!({"projectId":project.info.id,"name":"Aster","idempotencyKey":"character-create-check-1","path":"outside"}),
        json!({"projectId":project.info.id,"name":"Aster","idempotencyKey":"character-create-check-1","description":null}),
        json!({"projectId":project.info.id,"name":"Aster","idempotencyKey":"character-create-check-1","description":"x".repeat(4001)}),
        json!({"projectId":project.info.id,"name":"Aster","idempotencyKey":"short"}),
    ] {
        assert!(call("guided_character_create", invalid).is_err());
    }
    assert_eq!(std::fs::read(root.join(characters::INDEX)).unwrap(), before);
    let created = call("guided_character_create", request.clone()).unwrap();
    assert_eq!(created["created"], true);
    assert_eq!(created["character"]["description"], request["description"]);
    let id = created["character"]["id"].as_str().unwrap();
    assert_ne!(id, selected);
    let fresh = call("guided_workflow_get", json!({"id":id})).unwrap();
    assert_eq!(fresh["completed"], 0);
    assert_eq!(fresh["revision"], 0);
    assert_eq!(fresh["next"]["needsReference"], true);
    let saved = std::fs::read(root.join(characters::INDEX)).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("character-create-check-1"));
    let replay = call("guided_character_create", request.clone()).unwrap();
    assert_eq!(replay["created"], false);
    assert_eq!(replay["character"]["id"], id);
    let mut different = request.clone();
    different["description"] = json!("Another briefing");
    assert!(call("guided_character_create", different).is_err());
    assert_eq!(saved, std::fs::read(root.join(characters::INDEX)).unwrap());
    let catalog = characters::Catalog::open(root).unwrap();
    assert_eq!(catalog.selected().unwrap().id, selected);
    assert_eq!(catalog.get(&selected), initial.get(&selected));
    assert!(std::fs::read_dir(catalog.get(id).unwrap().path(root)).unwrap().next().is_none());

    let preview = call("character_delete_preview", json!({"projectId":project.info.id,"id":id,"mode":"archive"})).unwrap();
    call("character_delete", json!({"projectId":project.info.id,"id":id,"previewSha256":preview["previewSha256"]})).unwrap();
    assert!(call("guided_character_create", request.clone()).unwrap_err().contains("archived"));
    let backup = library.backup(&project, None).unwrap();
    let restored = library.restore(&backup).unwrap();
    let catalog = characters::Catalog::open(&restored.root).unwrap();
    assert_eq!(catalog.archived_entries().next().unwrap().description.as_deref(), request["description"].as_str());
    assert_eq!(catalog.active_entries().count(), 1);
    assert!(restored.root.join("characters").join(&selected).is_dir());
    assert!(restored.root.join("characters").join(id).is_dir());
    let restored_scope = Scope { root: restored.root.clone(), id: restored.info.id.clone() };
    let restored_call = |tool, args: J| restored_scope.call(tool, args.as_object().unwrap());
    let mut portable = request.clone();
    portable["projectId"] = json!(restored.info.id);
    assert!(restored_call("guided_character_create", portable.clone()).unwrap_err().contains("archived"));
    let preview = restored_call("character_delete_preview", json!({
        "projectId":restored.info.id,"id":id,"mode":"restore"
    })).unwrap();
    restored_call("character_restore", json!({
        "projectId":restored.info.id,"id":id,"previewSha256":preview["previewSha256"]
    })).unwrap();
    assert_eq!(restored_call("guided_character_create", portable).unwrap()["character"]["id"], id);
    assert_eq!(characters::Catalog::open(&restored.root).unwrap().selected().unwrap().id, selected);
}

#[cfg(unix)]
#[test]
fn scoped_character_creation_refuses_unsafe_storage_members() {
    use std::{fs, os::unix::fs::symlink};
    let home = tempfile::tempdir().unwrap();
    let library = projects::Library::at(home.path().join("library"));
    let outside = home.path().join("outside");
    fs::create_dir(&outside).unwrap();
    for name in ["characters", characters::INDEX, ".characters.lock"] {
        let project = library.create("Unsafe storage").unwrap();
        symlink(&outside, project.root.join(name)).unwrap();
        let scope = Scope { root: project.root.clone(), id: project.info.id.clone() };
        let request = json!({"projectId":project.info.id,"name":"Test","idempotencyKey":"guarded-local-creation"});
        assert!(scope.call("guided_character_create", request.as_object().unwrap()).is_err());
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        assert!(fs::symlink_metadata(project.root.join(name)).unwrap().is_symlink());
    }
}
