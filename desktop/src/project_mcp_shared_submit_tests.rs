use super::*;
use crate::asset_studio_jobs::{
    self as jobs, Stage,
    catalog::{
        Decision,
        image_roles::{module_return, photo_export, readiness, shared_sheet},
    },
};

const SUBMIT: &str = "asset_job_shared_submit";

fn input(scope: &Scope, draft: &jobs::Draft, registration: &J) -> J {
    let mut request = sheet_args(scope, &draft.id);
    request["sheetArtifactId"] = registration["sheetArtifactId"].clone();
    request["artifactId"] = registration["source"]["id"].clone();
    request
}

fn managed_source(scope: &Scope, registration: &J) -> PathBuf {
    scope
        .root
        .join(shared_sheet::MODEL_STORE)
        .join(registration["jobId"].as_str().unwrap())
        .join(registration["sheetArtifactId"].as_str().unwrap())
        .join(format!(
            "{}.glb",
            registration["source"]["id"].as_str().unwrap()
        ))
}

fn put_model(scope: &Scope, args: &J, file: &str, bytes: &[u8]) -> J {
    let mut request = args.clone();
    let path = format!("production-model-inbox/{file}");
    fs::write(scope.root.join(&path), bytes).unwrap();
    request["paths"] = json!([path]);
    request["expectedSha256"] = json!(format!("{:x}", Sha256::digest(bytes)));
    call(scope, SHARED_IMPORT, request, None)
}

fn check_no_write(scope: &Scope, request: J, reason: &str) {
    let before = hashes(&scope.root);
    call(scope, SUBMIT, request, Some(reason));
    assert_eq!(hashes(&scope.root), before);
}

fn index(scope: &Scope) -> J {
    projects::read_json(&scope.root.join(jobs::INDEX)).unwrap()
}

fn two_props(offset: f64) -> Vec<u8> {
    let bytes = readiness::textured_fixture(false);
    let mut glb = gltf::binary::Glb::from_slice(&bytes).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    let mut mesh = doc["meshes"][0].clone();
    mesh["name"] = json!("Lantern");
    doc["meshes"][0]["name"] = json!("Barrel");
    doc["meshes"].as_array_mut().unwrap().push(mesh);
    doc["nodes"].as_array_mut().unwrap().push(json!({
        "mesh":1,"name":"Lantern","translation":[offset,0,1]
    }));
    doc["scenes"][0]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!(1));
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    glb.to_vec().unwrap()
}

#[test]
fn scoped_shared_submit_rejects_foreign_source_stale_sheet_and_damaged_inputs_without_writes() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, _, draft, sheet, import) = shared_model_fixture(temp.path());
    let registration = call(&scope, SHARED_IMPORT, import, None);
    let request = input(&scope, &draft, &registration);
    let tools = rpc(&scope, "tools/list", json!({}));
    let tool = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == SUBMIT)
        .unwrap();
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["required"].as_array().unwrap().len(), 5);
    assert_eq!(tool["annotations"]["readOnlyHint"], false);

    let elsewhere = tempfile::tempdir().unwrap();
    let (foreign, _, _, _, foreign_import) = shared_model_fixture(elsewhere.path());
    let foreign_source = call(&foreign, SHARED_IMPORT, foreign_import, None);
    for (key, value, reason) in [
        (
            "projectId",
            json!(foreign.id),
            "does not match this session",
        ),
        ("id", json!("assetjob-absent"), "not found"),
        (
            "artifactId",
            foreign_source["source"]["id"].clone(),
            "registered directly to this job",
        ),
        ("artifactId", json!(uuid::Uuid::nil()), "canonical UUIDs"),
        (
            "sheetArtifactId",
            sheet["members"][0]["itemId"].clone(),
            "current verified accepted shared sheet",
        ),
        (
            "expectedRevision",
            json!(request["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        (
            "itemId",
            sheet["members"][0]["itemId"].clone(),
            "Unknown argument",
        ),
        (
            "path",
            json!("production-model-inbox/Stone wall.glb"),
            "Unknown argument",
        ),
    ] {
        let mut bad = request.clone();
        bad[key] = value;
        check_no_write(&scope, bad, reason);
    }
    let sheet_dir = scope
        .root
        .join(shared_sheet::STORE)
        .join(&draft.id)
        .join(sheet["artifactId"].as_str().unwrap());
    for (path, reason) in [
        (
            sheet_dir.join("prop-sheet.png"),
            "current verified accepted shared sheet",
        ),
        (
            sheet_dir.join("sheet-map.json"),
            "current verified accepted shared sheet",
        ),
        (
            managed_source(&scope, &registration),
            "registered shared GLB failed verification",
        ),
    ] {
        let original = fs::read(&path).unwrap();
        let mut edited = original.clone();
        edited[0] ^= 1;
        fs::write(&path, edited).unwrap();
        check_no_write(&scope, request.clone(), reason);
        fs::write(path, original).unwrap();
    }
    let images = jobs::set_stage(&scope.root, &scope.id, &draft, Stage::Images).unwrap();
    let (pending, view, _) = shared_sheet::build(&scope.root, &scope.id, &images).unwrap();
    let (accepted, _) = shared_sheet::review_pending(
        &scope.root,
        &scope.id,
        &pending,
        &view.pending.unwrap().key,
        Decision::Accept,
    )
    .unwrap();
    let active = jobs::set_stage(&scope.root, &scope.id, &accepted, Stage::Geometry).unwrap();
    let query = sheet_args(&scope, &active.id);
    let newer = check_sheet(&scope, &query, None)[0].clone();
    assert_ne!(newer["artifactId"], sheet["artifactId"]);
    assert_eq!(newer["hash"], sheet["hash"]);
    let mut request = input(&scope, &draft, &registration);
    check_no_write(
        &scope,
        request.clone(),
        "current verified accepted shared sheet",
    );
    request["sheetArtifactId"] = newer["artifactId"].clone();
    check_no_write(&scope, request, "does not match this accepted sheet");
}

#[test]
#[ignore = "requires the local Blender 5.3 CLI"]
fn scoped_shared_submit_verifies_real_two_meshes_and_restores_the_pending_history() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, project, geometry, sheet, import) = shared_model_fixture(temp.path());
    let first = two_props(3.0);
    let registration = put_model(&scope, &import, "two-props.glb", &first);
    assert!(
        jobs::get(&scope.root, &scope.id, &geometry.id).unwrap()["workflow"]["sharedSources"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let export = photo_export::export(&scope.root, &scope.id, &geometry).unwrap();
    let rows = module_return::rows(&scope.root, &scope.id, &geometry).unwrap();
    let wall = rows.iter().find_map(|r| r.binding.as_ref()).unwrap();
    let ordinary = scope.root.join(import["paths"][0].as_str().unwrap());
    let (draft, made) =
        module_return::import(&scope.root, &scope.id, &geometry, wall, &ordinary).unwrap();
    assert!(made);
    fs::remove_file(scope.root.join("production-model-inbox/two-props.glb")).unwrap();
    let before = hashes(&scope.root);
    let old_index = index(&scope);
    let original = input(&scope, &draft, &registration);
    let old_detail = jobs::get(&scope.root, &scope.id, &draft.id).unwrap();
    let read_photos = |s: &Scope| {
        let mut request = sheet_args(s, &draft.id);
        request["operationId"] = json!(export.id.unwrap());
        let mut result = call(s, "asset_job_photos_read", request, None);
        assert_eq!(result["current"], true);
        assert_eq!(result["receipt"]["verified"], true);
        result.as_object_mut().unwrap().remove("workflowRevision");
        result
    };
    let old_photos = read_photos(&scope);
    let reply = call(&scope, SUBMIT, original.clone(), None);
    let candidate = reply["source"].clone();
    assert_eq!(reply["duplicate"], false);
    assert_eq!(reply["reviewApproved"], false);
    assert_eq!(reply["stageAdvanced"], false);
    assert_ne!(reply["workflowRevision"], original["expectedRevision"]);
    assert_ne!(candidate["id"], original["artifactId"]);
    assert_eq!(candidate["artifactId"], original["artifactId"]);
    assert_eq!(candidate["sheetArtifactId"], sheet["artifactId"]);
    assert_eq!(candidate["sheetHash"], sheet["hash"]);
    assert_eq!(
        candidate["sheetInputFingerprint"],
        sheet["sheetInputFingerprint"]
    );
    assert_eq!(candidate["sha256"], registration["source"]["sha256"]);
    assert_eq!(candidate["status"], "pending");
    assert_eq!(candidate["memberCount"], 2);
    assert_eq!(candidate["verification"]["meshCount"], 2);
    assert_eq!(candidate["verification"]["faceCount"], 2);
    assert!(crate::characters::valid_digest(
        candidate["verification"]["reportSha256"].as_str().unwrap()
    ));
    assert!(candidate.get("itemId").is_none() && candidate.get("path").is_none());
    let detail = jobs::get(&scope.root, &scope.id, &draft.id).unwrap();
    assert_eq!(detail["job"]["stage"], "geometry");
    assert_eq!(detail["workflow"]["acceptedCatalogCurrent"], true);
    for field in ["items", "instances", "catalogAssumptions"] {
        assert_eq!(detail["workflow"][field], old_detail["workflow"][field]);
    }
    assert_eq!(detail["workflow"]["sharedSources"], json!([candidate]));
    assert_eq!(
        check_sheet(&scope, &sheet_args(&scope, &draft.id), None),
        json!([sheet])
    );
    assert_eq!(read_photos(&scope), old_photos);
    let mut now = hashes(&scope.root);
    let path = Path::new(jobs::INDEX);
    assert_ne!(now.get(path), before.get(path));
    now.insert(path.to_path_buf(), before[path].clone());
    assert_eq!(now, before);
    let mut changed = index(&scope);
    let row = changed["drafts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["id"] == draft.id)
        .unwrap();
    row.as_object_mut()
        .unwrap()
        .remove("sharedSources")
        .unwrap();
    assert_eq!(changed, old_index);
    assert_eq!(
        fs::read(managed_source(&scope, &registration)).unwrap(),
        first
    );
    check_no_write(&scope, original, "workflow changed");
    let fresh = input(&scope, &draft, &registration);
    let before = hashes(&scope.root);
    let duplicate = call(&scope, SUBMIT, fresh, None);
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["source"], candidate);
    assert_eq!(duplicate["workflowRevision"], reply["workflowRevision"]);
    assert_eq!(hashes(&scope.root), before);

    let mut next_import = import;
    next_import["expectedRevision"] = reply["workflowRevision"].clone();
    let second = put_model(&scope, &next_import, "other-props.glb", &two_props(6.0));
    assert_eq!(
        jobs::get(&scope.root, &scope.id, &draft.id).unwrap()["workflow"]["sharedSources"],
        json!([candidate])
    );
    let newer = call(&scope, SUBMIT, input(&scope, &draft, &second), None);
    assert_eq!(newer["duplicate"], false);
    assert_ne!(newer["source"]["id"], candidate["id"]);
    let all = json!([candidate, newer["source"]]);
    assert_eq!(
        jobs::get(&scope.root, &scope.id, &draft.id).unwrap()["workflow"]["sharedSources"],
        all
    );
    let backup_dir = temp.path().join("backups");
    fs::create_dir(&backup_dir).unwrap();
    let backup = project.backup(&backup_dir).unwrap();
    let restored = projects::Library::at(temp.path().join("restored"))
        .restore(&backup)
        .unwrap();
    let copy = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(copy.id, scope.id);
    assert!(!copy.root.join("production-model-inbox").exists());
    assert_eq!(
        jobs::backup_files(&copy.root).unwrap(),
        jobs::backup_files(&scope.root).unwrap()
    );
    assert_eq!(
        jobs::get(&copy.root, &copy.id, &draft.id).unwrap()["workflow"]["sharedSources"],
        all
    );
    assert_eq!(
        check_sheet(&copy, &sheet_args(&copy, &draft.id), None),
        json!([sheet])
    );
    let before = hashes(&copy.root);
    let restored_repeat = call(&copy, SUBMIT, input(&copy, &draft, &registration), None);
    assert_eq!(restored_repeat["duplicate"], true);
    assert_eq!(restored_repeat["source"], candidate);
    assert_eq!(hashes(&copy.root), before);
}

#[test]
#[ignore = "requires the local Blender 5.3 CLI"]
fn scoped_shared_submit_real_blender_refusal_keeps_registration_without_pending() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, _, draft, _, import) = shared_model_fixture(temp.path());
    let bytes = two_props(4.0);
    let mut container = gltf::binary::Glb::from_slice(&bytes).unwrap();
    let mut padded = container.json.to_vec();
    // Closed native GLB, but beyond the legacy Blender helper's explicit JSON
    // chunk bound. Registration must not imply verifier acceptance.
    padded.resize(16 * 1024 * 1024 + 4, b' ');
    container.json = padded.into();
    let registration = put_model(
        &scope,
        &import,
        "oversize-metadata.glb",
        &container.to_vec().unwrap(),
    );
    let request = input(&scope, &draft, &registration);
    check_no_write(
        &scope,
        request,
        "did not complete shared model verification",
    );
    assert!(
        jobs::get(&scope.root, &scope.id, &draft.id).unwrap()["workflow"]["sharedSources"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
