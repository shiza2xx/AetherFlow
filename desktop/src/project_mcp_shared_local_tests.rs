use super::*;
use shared_sheet::{LocalSharedResult, ReturnStatus, SharedIntakeKey};
use std::sync::atomic::AtomicBool;

fn local_fixture(base: &Path) -> (Scope, projects::Project, jobs::Draft, J) {
    let (scope, project, draft, sheet, wire) = shared_model_fixture(base);
    fs::remove_file(scope.root.join(wire["paths"][0].as_str().unwrap())).unwrap();
    fs::remove_dir(scope.root.join("production-model-inbox")).unwrap();
    (scope, project, draft, sheet)
}

fn key(scope: &Scope, draft: &jobs::Draft) -> SharedIntakeKey {
    shared_sheet::desktop_shared_model_intake(&scope.root, &scope.id, draft)
        .unwrap().unwrap()
}

fn attempt(scope: &Scope, draft: &jobs::Draft, shown: &SharedIntakeKey, file: &Path, active: bool)
    -> Result<LocalSharedResult, String>
{
    shared_sheet::intake_local_shared_model(
        &scope.root, &scope.id, draft, shown, file, &AtomicBool::new(active),
    )
}

fn refuse(scope: &Scope, draft: &jobs::Draft, shown: &SharedIntakeKey, file: &Path, active: bool, reason: &str) {
    let before = hashes(&scope.root);
    let Err(error) = attempt(scope, draft, shown, file, active) else { panic!("Unexpected shared intake success"); };
    assert!(error.contains(reason), "{error}");
    assert!(!error.contains(file.to_str().unwrap()));
    assert_eq!(hashes(&scope.root), before);
}

#[test]
fn native_shared_local_intake_ready_before_history_refuses_cancel_bad_file_and_same_pixels_other_sheet() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, _, draft, sheet) = local_fixture(temp.path());
    assert!(shared_sheet::review_rows(&scope.root, &scope.id, &draft).unwrap().is_empty());
    let shown = key(&scope, &draft);
    assert_eq!(shown.sheet_id().to_string(), sheet["artifactId"]);
    assert_eq!(shown.members(), 2);
    let bad = temp.path().join("bad.glb");
    refuse(&scope, &draft, &shown, &bad, false, "cancelled");
    fs::write(&bad, b"not a model").unwrap();
    refuse(&scope, &draft, &shown, &bad, true, "self-contained GLB");
    let outside = temp.path().join("shared.glb");
    fs::write(&outside, two_props(2.25)).unwrap();
    #[cfg(unix)]
    {
        let link = temp.path().join("symbolic.glb");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        refuse(&scope, &draft, &shown, &link, true, "not a link");
    }

    let images = jobs::set_stage(&scope.root, &scope.id, &draft, Stage::Images).unwrap();
    let (pending, view, _) = shared_sheet::build(&scope.root, &scope.id, &images).unwrap();
    let (accepted, _) = shared_sheet::review_pending(
        &scope.root, &scope.id, &pending, &view.pending.unwrap().key, Decision::Accept,
    ).unwrap();
    let current = jobs::set_stage(&scope.root, &scope.id, &accepted, Stage::Geometry).unwrap();
    let new_sheet = check_sheet(&scope, &sheet_args(&scope, &draft.id), None)[0].clone();
    assert_eq!(new_sheet["hash"], sheet["hash"]);
    assert_ne!(new_sheet["artifactId"], sheet["artifactId"]);
    assert_ne!(shown.sheet_id(), key(&scope, &current).sheet_id());
    refuse(&scope, &current, &shown, &outside, true, "accepted sheet changed");
    assert!(!scope.root.join("production-model-inbox").exists());
    assert!(!scope.root.join(shared_sheet::MODEL_STORE).exists());
}

fn submitted(scope: &Scope, draft: &jobs::Draft, path: &Path)
    -> (jobs::Draft, uuid::Uuid, ReturnStatus, bool)
{
    match attempt(scope, draft, &key(scope, draft), path, true) {
        Ok(LocalSharedResult::Submitted { draft, candidate, status, reused }) => (draft, candidate, status, reused),
        Ok(LocalSharedResult::RegisteredOnly { error }) | Err(error) => panic!("Shared return failed: {error}"),
    }
}

fn decide(scope: &Scope, draft: &jobs::Draft, candidate: uuid::Uuid, choice: Decision) -> jobs::Draft {
    let rows = shared_sheet::review_rows(&scope.root, &scope.id, draft).unwrap();
    let row = rows.into_iter().find(|row| row.key.id == candidate).unwrap();
    shared_sheet::preview_source(&scope.root, &scope.id, draft, &row.key).unwrap();
    shared_sheet::review_source(&scope.root, &scope.id, draft, &row.key, choice).unwrap()
}

fn wire_row(scope: &Scope, draft: &jobs::Draft, candidate: uuid::Uuid) -> J {
    let detail = jobs::get(&scope.root, &scope.id, &draft.id).unwrap();
    detail["workflow"]["sharedSources"].as_array().unwrap().iter()
        .find(|row| row["id"] == candidate.to_string()).unwrap().clone()
}

#[test]
#[ignore = "requires stock Blender 5.3 shared verification; native steps do not use the inbox"]
fn native_shared_local_stock_intake_same_name_replay_rejection_and_portable_exact_pairs() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, project, draft, sheet) = local_fixture(temp.path());
    let file_a = temp.path().join("outside-a/shared.glb");
    let file_b = temp.path().join("outside-b/shared.glb");
    fs::create_dir(file_a.parent().unwrap()).unwrap();
    fs::create_dir(file_b.parent().unwrap()).unwrap();
    let bytes_a = two_props(2.5);
    let bytes_b = two_props(4.5);
    fs::write(&file_a, &bytes_a).unwrap();
    fs::write(&file_b, &bytes_b).unwrap();

    photo_export::export(&scope.root, &scope.id, &draft).unwrap();
    let draft = jobs::open_drafts(&scope.root, &scope.id).unwrap().into_iter()
        .find(|live| live.id == draft.id).unwrap();
    let wall = module_return::rows(&scope.root, &scope.id, &draft).unwrap().into_iter()
        .find_map(|row| row.binding).unwrap();
    let (draft, added) = module_return::import(&scope.root, &scope.id, &draft, &wall, &file_a).unwrap();
    assert!(added);
    let wall_state = index(&scope)["drafts"][0]["moduleReturns"].clone();

    let (draft, a, status, reused) = submitted(&scope, &draft, &file_a);
    assert_eq!(status, ReturnStatus::Pending);
    assert!(!reused);
    let before = hashes(&scope.root);
    let (same, same_id, status, reused) = submitted(&scope, &draft, &file_a);
    assert_eq!((same_id, status, reused), (a, ReturnStatus::Pending, true));
    assert!(same == draft);
    assert_eq!(hashes(&scope.root), before);
    let draft = decide(&scope, &draft, a, Decision::Accept);
    let before = hashes(&scope.root);
    let (_, same_id, status, reused) = submitted(&scope, &draft, &file_a);
    assert_eq!((same_id, status, reused), (a, ReturnStatus::Accepted, true));
    assert_eq!(hashes(&scope.root), before);
    let row_a = wire_row(&scope, &draft, a);

    let (draft, b, status, reused) = submitted(&scope, &draft, &file_b);
    assert_eq!(status, ReturnStatus::Pending);
    assert!(!reused && a != b);
    let row_b = wire_row(&scope, &draft, b);
    assert_ne!(row_a["artifactId"], row_b["artifactId"]);
    for (row, bytes) in [(&row_a, &bytes_a), (&row_b, &bytes_b)] {
        assert_eq!(row["sheetArtifactId"], sheet["artifactId"]);
        assert_eq!(row["sheetHash"], sheet["hash"]);
        assert_eq!(row["verification"]["meshCount"], 2);
        assert_eq!(row["sha256"], format!("{:x}", Sha256::digest(bytes)));
        let path = scope.root.join(shared_sheet::MODEL_STORE).join(&draft.id)
            .join(sheet["artifactId"].as_str().unwrap())
            .join(format!("{}.glb", row["artifactId"].as_str().unwrap()));
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }
    let draft = decide(&scope, &draft, b, Decision::Reject);
    let (draft, retried, status, reused) = submitted(&scope, &draft, &file_b);
    assert_eq!(status, ReturnStatus::Pending);
    assert!(!reused && retried != b && retried != a);
    assert_eq!(wire_row(&scope, &draft, retried)["artifactId"], row_b["artifactId"]);
    assert_eq!(wire_row(&scope, &draft, b)["status"], "rejected");
    assert_eq!(wire_row(&scope, &draft, a), row_a);
    let saved = index(&scope);
    assert_eq!(saved["drafts"][0]["moduleReturns"], wall_state);
    assert_eq!(saved["sharedModelSources"].as_array().unwrap().len(), 2);
    assert!(saved["sharedModelSources"].as_array().unwrap().iter().all(|r| r["name"] == "shared.glb"));
    assert!(!saved.to_string().contains("outside-a") && !saved.to_string().contains("outside-b"));
    assert_eq!(draft.stage, Stage::Geometry);
    assert!(!scope.root.join("production-model-inbox").exists());
    assert_eq!(fs::read(&file_a).unwrap(), bytes_a);
    assert_eq!(fs::read(&file_b).unwrap(), bytes_b);

    let archive_root = temp.path().join("portable-archive");
    fs::create_dir(&archive_root).unwrap();
    let archive = project.backup(&archive_root).unwrap();
    let restored = projects::Library::at(temp.path().join("portable-project")).restore(&archive).unwrap();
    let fresh = Scope { root: restored.root.clone(), id: restored.info.id.clone() };
    let restored_draft = jobs::open_drafts(&fresh.root, &fresh.id).unwrap().into_iter()
        .find(|job| job.id == draft.id).unwrap();
    assert_ne!(fresh.id, scope.id);
    let cold = hashes(&fresh.root);
    let (_, id, status, reused) = submitted(&fresh, &restored_draft, &file_b);
    assert_eq!((id, status, reused), (retried, ReturnStatus::Pending, true));
    assert_eq!(hashes(&fresh.root), cold);
}
