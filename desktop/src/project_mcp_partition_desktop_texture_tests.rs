use super::{
    texture_handoff_tests::{live, produce, select},
    *,
};
use crate::asset_studio_jobs::Stage;
use shared_sheet::{
    LocalMaterialResult, desktop_texture_handoff_latest, desktop_texture_handoff_open,
    desktop_texture_handoff_prepare, intake_local_material, material_review_rows,
};
use std::sync::atomic::AtomicBool;

#[test]
fn native_texture_loop_lists_initial_waiting_without_preparing_anything() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, _, draft, _, _) = shared_model_fixture(temp.path());
    let snapshot = hashes(&scope.root);
    let rows = material_review_rows(&scope.root, &scope.id, &draft).unwrap();
    assert!(!rows.is_empty());
    assert!(
        rows.iter()
            .all(|r| r.intake.is_none() && !r.ready_for_handoff)
    );
    assert!(
        desktop_texture_handoff_latest(&scope.root, &scope.id, &draft)
            .unwrap()
            .is_none()
    );
    assert!(
        desktop_texture_handoff_prepare(&scope.root, &scope.id, &draft, &AtomicBool::new(true))
            .is_err()
    );
    assert!(
        desktop_texture_handoff_open(&scope.root, &scope.id, &draft, uuid::Uuid::new_v4()).is_err()
    );
    assert_eq!(hashes(&scope.root), snapshot);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for partition and selected local material preview"]
fn native_texture_loop_uses_verified_folder_and_one_owned_external_glb() {
    use image::{Rgb, RgbImage, Rgba, RgbaImage};
    let temp = tempfile::tempdir().unwrap();
    let (project, d, _, color, _) = readiness::three_prop_texture_fixture(temp.path());
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let side = temp.path().join("Distinct original side.jpg");
    RgbImage::from_pixel(32, 32, Rgb([8, 107, 227]))
        .save(&side)
        .unwrap();
    let d = readiness::import_fixture_color(
        &scope.root,
        &scope.id,
        &d,
        "Zinc Lantern",
        "image:side",
        &side,
        true,
    );
    let d = readiness::finish_shared_geometry(&scope.root, &scope.id, d, &color);
    let job = &d.id;
    let prop = |label| {
        job_get(&scope, job)["workflow"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == label)
            .unwrap()["id"]
            .clone()
    };
    let (zinc, ash) = (prop("Zinc Lantern"), prop("Ash Barrel"));
    let inbox = scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let partition = produce(&scope, job, &zinc, &ash, 2.);
    select(&scope, job, &zinc, &partition, Decision::Accept);
    fs::remove_dir(&inbox).unwrap();
    let draft = live(&scope, job);
    let rows = material_review_rows(&scope.root, &scope.id, &draft).unwrap();
    let intake = rows
        .iter()
        .find(|r| json!(r.item_id) == zinc)
        .unwrap()
        .intake
        .clone()
        .unwrap();
    assert!(
        rows.iter()
            .any(|r| json!(r.item_id) == ash && r.intake.is_none())
    );
    let active = AtomicBool::new(true);
    let first = desktop_texture_handoff_prepare(&scope.root, &scope.id, &draft, &active).unwrap();
    assert_eq!(first.props, 1);
    assert_eq!(first.files, 3);
    assert_eq!(first.waiting.len(), 2);
    let found = desktop_texture_handoff_latest(&scope.root, &scope.id, &draft)
        .unwrap()
        .unwrap();
    assert_eq!(found.operation_id, first.operation_id);
    let checked =
        desktop_texture_handoff_open(&scope.root, &scope.id, &draft, first.operation_id).unwrap();
    let expected = scope
        .root
        .join(shared_sheet::TEXTURE_HANDOFF_STORE)
        .join(job)
        .join(first.operation_id.to_string());
    assert_eq!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &draft)
            .unwrap(),
        expected
    );
    let item_dir = expected.join(zinc.as_str().unwrap());
    let bundle_fbx = partition["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["itemId"] == zinc && f["format"] == "fbx")
        .unwrap();
    let fbx = fs::read(scope.root.join(bundle_fbx["path"].as_str().unwrap())).unwrap();
    assert_eq!(fs::read(item_dir.join("model.fbx")).unwrap(), fbx);
    assert_eq!(
        fs::read(item_dir.join("color-front.png")).unwrap(),
        fs::read(&color).unwrap()
    );
    let side_bytes = fs::read(&side).unwrap();
    assert_eq!(
        fs::read(item_dir.join("color-side.jpg")).unwrap(),
        side_bytes
    );
    // Change only a child directory after the off-thread Open result. No
    // checked file is changed and the enclosing operation remains intact.
    let unrelated = item_dir.join("unexpected-local-note.txt");
    fs::write(&unrelated, b"Do not include a new child at dispatch").unwrap();
    let tamper = hashes(&scope.root);
    assert!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &draft)
            .is_err()
    );
    assert!(
        desktop_texture_handoff_open(&scope.root, &scope.id, &draft, first.operation_id).is_err()
    );
    assert_eq!(hashes(&scope.root), tamper);
    fs::remove_file(unrelated).unwrap();
    let checked =
        desktop_texture_handoff_open(&scope.root, &scope.id, &draft, first.operation_id).unwrap();
    let mut different = fbx.clone();
    different[0] ^= 1;
    fs::write(item_dir.join("model.fbx"), different).unwrap();
    let tamper = hashes(&scope.root);
    assert!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &draft)
            .is_err()
    );
    assert!(
        desktop_texture_handoff_open(&scope.root, &scope.id, &draft, first.operation_id).is_err()
    );
    assert_eq!(hashes(&scope.root), tamper);
    fs::write(item_dir.join("model.fbx"), &fbx).unwrap();
    let next = desktop_texture_handoff_prepare(&scope.root, &scope.id, &draft, &active).unwrap();
    assert_ne!(next.operation_id, first.operation_id);
    assert!(
        desktop_texture_handoff_open(&scope.root, &scope.id, &draft, first.operation_id).is_err()
    );
    assert!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &draft)
            .is_err()
    );
    assert!(
        desktop_texture_handoff_open(&scope.root, "outside-scope", &draft, next.operation_id)
            .is_err()
    );
    let next_dir = scope
        .root
        .join(shared_sheet::TEXTURE_HANDOFF_STORE)
        .join(job)
        .join(next.operation_id.to_string());

    // Intentionally outside project storage, with an ordinary Unicode name.
    let src = temp.path().join("Рисованная текстура.glb");
    let partition_glb = partition["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["itemId"] == zinc && f["format"] == "glb")
        .unwrap();
    let glb = fs::read(scope.root.join(partition_glb["path"].as_str().unwrap())).unwrap();
    fs::write(&src, &glb).unwrap();
    let bad = temp.path().join("not-model.glb");
    fs::write(&bad, b"non-GLB disposable fixture").unwrap();
    let frozen = hashes(&scope.root);
    let invalid = intake_local_material(&scope.root, &scope.id, &draft, &intake, &bad, &active)
        .err()
        .unwrap();
    assert!(invalid.contains("self-contained GLB"));
    assert!(!invalid.contains(temp.path().to_str().unwrap()));
    let cancelled = AtomicBool::new(false);
    assert!(
        intake_local_material(&scope.root, &scope.id, &draft, &intake, &src, &cancelled).is_err()
    );
    assert!(desktop_texture_handoff_prepare(&scope.root, &scope.id, &draft, &cancelled).is_err());
    #[cfg(unix)]
    {
        let link = temp.path().join("not-a-copy.glb");
        std::os::unix::fs::symlink(&src, &link).unwrap();
        assert!(
            intake_local_material(&scope.root, &scope.id, &draft, &intake, &link, &active).is_err()
        );
    }
    assert_eq!(hashes(&scope.root), frozen);

    let LocalMaterialResult::Pending {
        draft: pending,
        candidate,
        reused: false,
    } = intake_local_material(&scope.root, &scope.id, &draft, &intake, &src, &active).unwrap()
    else {
        panic!("eligible exact local GLB must queue a genuine material")
    };
    assert_eq!(pending.stage, Stage::Geometry);
    assert!(!inbox.exists());
    assert_eq!(fs::read(&src).unwrap(), glb);
    let row = &job_get(&scope, job)["workflow"]["sharedMaterialReturns"][0];
    assert_eq!(row["id"], json!(candidate));
    assert_eq!(row["status"], "pending");
    assert_eq!(row["itemId"], zinc);
    let original = scope
        .root
        .join(shared_sheet::MATERIAL_SOURCES_STORE)
        .join(job)
        .join(zinc.as_str().unwrap())
        .join(row["sourceId"].as_str().unwrap())
        .join("source.glb");
    assert_eq!(fs::read(original).unwrap(), glb);
    let snapshot = hashes(&scope.root);
    assert!(
        intake_local_material(&scope.root, &scope.id, &pending, &intake, &src, &active).is_err()
    );
    assert_eq!(hashes(&scope.root), snapshot);
    assert_eq!(
        desktop_texture_handoff_open(&scope.root, &scope.id, &pending, next.operation_id)
            .unwrap()
            .path_for_dispatch(&scope.root, &scope.id, &pending)
            .unwrap(),
        next_dir
    );

    let updated = temp.path().join("Different side.png");
    RgbaImage::from_pixel(32, 32, Rgba([195, 17, 44, 255]))
        .save(&updated)
        .unwrap();
    let images = jobs::set_stage(&scope.root, &scope.id, &pending, Stage::Images).unwrap();
    let images = readiness::import_fixture_color(
        &scope.root,
        &scope.id,
        &images,
        "Zinc Lantern",
        "image:side",
        &updated,
        true,
    );
    let revised = jobs::set_stage(&scope.root, &scope.id, &images, Stage::Geometry).unwrap();
    let untouched = hashes(&scope.root);
    assert!(desktop_texture_handoff_latest(&scope.root, &scope.id, &revised).is_err());
    assert!(
        desktop_texture_handoff_open(&scope.root, &scope.id, &revised, next.operation_id).is_err()
    );
    assert_eq!(hashes(&scope.root), untouched);
    assert_eq!(fs::read(item_dir.join("model.fbx")).unwrap(), fbx);
    assert_eq!(
        fs::read(item_dir.join("color-side.jpg")).unwrap(),
        side_bytes
    );
}
