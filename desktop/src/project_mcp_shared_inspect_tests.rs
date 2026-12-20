use super::{
    shared_inventory_tests::textured_two_objects,
    shared_submit_tests::{index, input as submit_args, managed_source, put_model},
    *,
};
use crate::asset_studio_jobs::{
    self as jobs, Stage,
    catalog::{
        Decision,
        image_roles::{module_return, photo_export, readiness, shared_sheet},
    },
};

const RUN: &str = "asset_job_surface_run";

fn declines(scope: &Scope, request: J, reason: &str) {
    let before = hashes(&scope.root);
    call(scope, RUN, request, Some(reason));
    assert_eq!(hashes(&scope.root), before);
}

fn inspect_args(scope: &Scope, draft: &jobs::Draft, source: &J, op: &J, ids: &[J]) -> J {
    let mut req = sheet_args(scope, &draft.id);
    req["mode"] = json!("inspect");
    req["sharedSourceId"] = source["id"].clone();
    req["inventoryOperationId"] = op["operationId"].clone();
    req["componentIds"] = json!(ids);
    req
}

#[test]
fn scoped_shared_inspect_disallows_unbounded_components_arbitrary_paths_and_inventory_args() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, _, draft, _, _) = shared_model_fixture(tmp.path());
    let src = json!({"id":uuid::Uuid::new_v4()});
    let operation = json!({"operationId":uuid::Uuid::new_v4()});
    let id = json!("a".repeat(24));
    let req = inspect_args(&scope, &draft, &src, &operation, &[id.clone()]);
    declines(
        &scope,
        req.clone(),
        "does not belong to this exact shared source",
    );
    for (key, value, why) in [
        ("projectId", json!("foreign"), "does not match this session"),
        ("componentIds", json!([]), "one to eight distinct"),
        ("componentIds", json!([id, id]), "one to eight distinct"),
        (
            "componentIds",
            json!(vec![id.clone(); 9]),
            "one to eight distinct",
        ),
        (
            "componentIds",
            json!(["Z".repeat(24)]),
            "one to eight distinct",
        ),
        (
            "sharedSourceId",
            json!(uuid::Uuid::nil()),
            "canonical UUIDs",
        ),
        (
            "inventoryOperationId",
            json!(uuid::Uuid::nil()),
            "canonical UUIDs",
        ),
        ("path", json!("../raw.glb"), "Unknown argument"),
        (
            "destination",
            json!("/never/expose/inspection-output"),
            "Unknown argument",
        ),
        ("mode", json!("inventory"), "inventory mode only"),
    ] {
        let mut invalid = req.clone();
        invalid[key] = value;
        declines(&scope, invalid, why);
    }
    assert!(index(&scope).get("sharedInspections").is_none());
}

// Two packed triangles from the same small native GLB, one in glTF XY
// (visible in Blender's legacy -Y orthographic view), one in glTF XZ
// (exactly edge-on after glTF -> Blender axis conversion). No mock renderer.
fn visible_and_edge_on() -> Vec<u8> {
    let raw = readiness::textured_fixture(false);
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    let mut bin = glb.bin.take().unwrap().into_owned();
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let points = bin.len();
    for f in [0_f32, 0., 0., 1., 0., 0., 0., 0., 1.] {
        bin.extend_from_slice(&f.to_le_bytes());
    }
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    doc["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({"buffer":0,"byteOffset":points,"byteLength":36,"target":34962}));
    doc["accessors"].as_array_mut().unwrap().push(
        json!({"bufferView":3,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,0,1]})
    );
    let mut edge = doc["meshes"][0].clone();
    edge["name"] = json!("Edge Cut");
    edge["primitives"][0]["attributes"]["POSITION"] = json!(2);
    doc["meshes"][0]["name"] = json!("Visible Face");
    doc["meshes"].as_array_mut().unwrap().push(edge);
    doc["nodes"] = json!([{"name":"Visible Face","mesh":0},
        {"name":"Edge Cut","mesh":1,"translation":[3,0,0]}]);
    doc["scenes"] = json!([{"nodes":[0,1]}]);
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    glb.bin = Some(bin.into());
    glb.to_vec().unwrap()
}

#[test]
#[ignore = "requires the local Blender 5.3 CLI with headless Workbench rendering"]
fn scoped_shared_inspect_real_blender_checked_output_and_blank_batch_is_atomic() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, project, geometry, sheet, mut import) = shared_model_fixture(tmp.path());
    let export = photo_export::export(&scope.root, &scope.id, &geometry).unwrap();
    let ordinary = module_return::rows(&scope.root, &scope.id, &geometry).unwrap();
    let wall = ordinary
        .iter()
        .find_map(|row| row.binding.as_ref())
        .unwrap();
    let wall_file = scope.root.join(import["paths"][0].as_str().unwrap());
    module_return::import(&scope.root, &scope.id, &geometry, wall, &wall_file).unwrap();
    let live = |s: &Scope| {
        jobs::open_drafts(&s.root, &s.id)
            .unwrap()
            .into_iter()
            .find(|draft| draft.id == geometry.id)
            .unwrap()
    };
    let mut stage = |bytes: Vec<u8>, name: &str| {
        import["expectedRevision"] = sheet_args(&scope, &geometry.id)["expectedRevision"].clone();
        let model = put_model(&scope, &import, name, &bytes);
        fs::remove_file(scope.root.join("production-model-inbox").join(name)).unwrap();
        let candidate = call(
            &scope,
            "asset_job_shared_submit",
            submit_args(&scope, &geometry, &model),
            None,
        )["source"]
            .clone();
        let draft = live(&scope);
        let id = uuid::Uuid::parse_str(candidate["id"].as_str().unwrap()).unwrap();
        let shown = shared_sheet::review_rows(&scope.root, &scope.id, &draft)
            .unwrap()
            .into_iter()
            .find(|r| r.key.id == id)
            .unwrap();
        shared_sheet::review_source(&scope.root, &scope.id, &draft, &shown.key, Decision::Accept)
            .unwrap();
        let mut req = sheet_args(&scope, &geometry.id);
        req["mode"] = json!("inventory");
        req["sharedSourceId"] = candidate["id"].clone();
        let operation = call(&scope, RUN, req, None);
        let mut req = sheet_args(&scope, &geometry.id);
        req["operationId"] = operation["operationId"].clone();
        let parts = call(&scope, "asset_job_components_list", req, None)["components"].clone();
        (model, candidate, operation, parts)
    };
    let (c_model, c, c_inventory, c_parts) = stage(textured_two_objects(), "renderable-props.glb");
    let (a_model, a, a_inventory, a_parts) = stage(visible_and_edge_on(), "edge-and-visible.glb");
    assert_eq!(a_parts.as_array().unwrap().len(), 2);
    let by_name = |parts: &J, name: &str| {
        parts
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["object"] == name)
            .unwrap()["componentId"]
            .clone()
    };
    let good = by_name(&a_parts, "Visible Face");
    let edge = by_name(&a_parts, "Edge Cut");
    let before_blank = hashes(&scope.root);
    declines(
        &scope,
        inspect_args(
            &scope,
            &geometry,
            &a,
            &a_inventory,
            &[good.clone(), edge.clone()],
        ),
        "is not visible from the orthographic view",
    );
    assert_eq!(hashes(&scope.root), before_blank);
    assert!(index(&scope).get("sharedInspections").is_none());
    assert!(!scope.root.join(shared_sheet::INSPECTION_STORE).exists());

    let ids = [by_name(&c_parts, "Barrel"), by_name(&c_parts, "Лампа")];
    let request = inspect_args(&scope, &geometry, &c, &c_inventory, &ids);
    declines(
        &scope,
        inspect_args(&scope, &geometry, &a, &c_inventory, &ids),
        "does not belong to this exact shared source",
    );
    declines(
        &scope,
        inspect_args(&scope, &geometry, &c, &c_inventory, &[good.clone()]),
        "exact components from this saved inventory",
    );
    let mut stale = request.clone();
    stale["expectedRevision"] = json!(request["expectedRevision"].as_u64().unwrap() ^ 1);
    declines(&scope, stale, "workflow changed");
    let mut registered = request.clone();
    registered["sharedSourceId"] = c_model["source"]["id"].clone();
    declines(
        &scope,
        registered,
        "does not belong to this exact shared source",
    );
    let inventory_path = scope
        .root
        .join(shared_sheet::INVENTORY_STORE)
        .join(&geometry.id)
        .join(format!(
            "{}.json",
            c_inventory["operationId"].as_str().unwrap()
        ));
    for (path, message) in [
        (
            inventory_path.clone(),
            "inventory receipt failed verification",
        ),
        (
            managed_source(&scope, &c_model),
            "registered shared GLB failed verification",
        ),
    ] {
        let canonical = fs::read(&path).unwrap();
        let mut corrupt = canonical.clone();
        corrupt[0] ^= 1;
        fs::write(&path, corrupt).unwrap();
        declines(&scope, request.clone(), message);
        fs::write(path, canonical).unwrap();
    }

    let store = scope.root.join(shared_sheet::INSPECTION_STORE);
    let bad_parent = store.join(&geometry.id);
    fs::create_dir(&store).unwrap();
    // Reject substituted parents without a path-bearing diagnostic or any
    // changes within or beyond this disposable project.
    fs::write(&bad_parent, b"this is not a directory").unwrap();
    declines(
        &scope,
        request.clone(),
        "Unsafe inspection project storage.",
    );
    fs::remove_file(&bad_parent).unwrap();
    #[cfg(unix)]
    {
        let elsewhere = tmp.path().join("untouched-inspection-neighbour");
        fs::create_dir(&elsewhere).unwrap();
        let sentinel = elsewhere.join("control.txt");
        fs::write(&sentinel, b"unaltered").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &bad_parent).unwrap();
        declines(
            &scope,
            request.clone(),
            "Unsafe inspection project storage.",
        );
        assert_eq!(fs::read(sentinel).unwrap(), b"unaltered");
        assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 1);
        fs::remove_file(&bad_parent).unwrap();
    }
    fs::remove_dir(&store).unwrap();

    let before = hashes(&scope.root);
    let old_index = index(&scope);
    let current_job = call(
        &scope,
        "asset_job_get",
        json!({"projectId":scope.id,"id":geometry.id}),
        None,
    );
    let output = call(&scope, RUN, request.clone(), None);
    assert_eq!(output["workflowRevision"], request["expectedRevision"]);
    assert_eq!(output["inventoryOperationId"], c_inventory["operationId"]);
    assert_eq!(
        output["inventoryReceiptSha256"],
        c_inventory["receiptSha256"]
    );
    assert_eq!(output["sharedSourceId"], c["id"]);
    assert_eq!(output["mode"], "inspect");
    let folder = Path::new(shared_sheet::INSPECTION_STORE)
        .join(&geometry.id)
        .join(output["operationId"].as_str().unwrap());
    let manifest = folder.join("receipt.json");
    let receipt = fs::read(scope.root.join(&manifest)).unwrap();
    assert_eq!(
        output["receiptSha256"],
        format!("{:x}", Sha256::digest(&receipt))
    );
    let proof: J = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(proof["binding"]["humanReview"]["reviewedBy"], "human");
    assert_eq!(proof["binding"]["sheetArtifactId"], sheet["artifactId"]);
    assert_eq!(
        proof["binding"]["sourceSha256"],
        c_model["source"]["sha256"]
    );
    assert_eq!(proof["reportSha256"], output["reportSha256"]);
    assert_eq!(proof["images"].as_array().unwrap().len(), 2);
    let mut copies = vec![(manifest.clone(), receipt.clone())];
    let outputs = output["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 2);
    for (i, (id, answer)) in ids.iter().zip(outputs).enumerate() {
        assert_eq!(answer["componentId"], *id);
        let path = folder.join(format!("inspect-{}.png", id.as_str().unwrap()));
        assert_eq!(Path::new(answer["path"].as_str().unwrap()), path);
        assert_eq!(answer["width"], 512);
        assert_eq!(answer["height"], 512);
        assert_eq!(answer["sha256"], proof["images"][i]["sha256"]);
        let image = fs::read(scope.root.join(&path)).unwrap();
        assert_eq!(answer["bytes"], image.len());
        assert_eq!(answer["sha256"], format!("{:x}", Sha256::digest(&image)));
        let actual =
            crate::production::verify_inspection_png(&image, id.as_str().unwrap()).unwrap();
        assert_eq!(answer["foregroundPixels"], actual);
        copies.push((path, image));
    }
    let mut after = hashes(&scope.root);
    after.retain(|path, _| !path.starts_with(shared_sheet::INSPECTION_STORE));
    after.insert(
        PathBuf::from(jobs::INDEX),
        before[Path::new(jobs::INDEX)].clone(),
    );
    assert_eq!(before, after);
    let mut after_index = index(&scope);
    let added = after_index
        .as_object_mut()
        .unwrap()
        .remove("sharedInspections")
        .unwrap();
    assert_eq!(added.as_array().unwrap().len(), 1);
    assert_eq!(added[0]["operationId"], output["operationId"]);
    assert_eq!(after_index, old_index);
    assert_eq!(
        call(
            &scope,
            "asset_job_get",
            json!({"projectId":scope.id,"id":geometry.id}),
            None
        ),
        current_job
    );
    let mut photo = sheet_args(&scope, &geometry.id);
    photo["operationId"] = json!(export.id.unwrap());
    assert_eq!(
        call(&scope, "asset_job_photos_read", photo, None)["current"],
        true
    );

    let repeated = call(&scope, RUN, request.clone(), None);
    assert_eq!(repeated["workflowRevision"], output["workflowRevision"]);
    assert_ne!(repeated["operationId"], output["operationId"]);
    let tiny = call(
        &scope,
        RUN,
        inspect_args(&scope, &geometry, &a, &a_inventory, &[good]),
        None,
    );
    assert_eq!(tiny["outputs"].as_array().unwrap().len(), 1);
    assert_eq!(tiny["workflowRevision"], output["workflowRevision"]);
    assert!(fs::read(managed_source(&scope, &a_model)).is_ok());

    let backup_root = tmp.path().join("inspection-backups");
    fs::create_dir(&backup_root).unwrap();
    let (last, last_bytes) = copies.last().unwrap();
    let absolute = scope.root.join(last);
    fs::remove_file(&absolute).unwrap();
    assert!(project.backup(&backup_root).is_err());
    let mut tampered = last_bytes.clone();
    tampered[0] ^= 1;
    fs::write(&absolute, tampered).unwrap();
    assert!(project.backup(&backup_root).is_err());
    fs::write(absolute, last_bytes).unwrap();
    let ignored = Path::new(shared_sheet::INSPECTION_STORE)
        .join(&geometry.id)
        .join(uuid::Uuid::new_v4().to_string())
        .join("receipt.json");
    fs::create_dir(scope.root.join(ignored.parent().unwrap())).unwrap();
    fs::write(scope.root.join(&ignored), b"unindexed neighbour").unwrap();
    let backup = project.backup(&backup_root).unwrap();
    let restored = projects::Library::at(tmp.path().join("inspect-restored"))
        .restore(&backup)
        .unwrap();
    assert_ne!(restored.info.id, scope.id);
    assert!(!restored.root.join(ignored).exists());
    for (path, bytes) in copies {
        assert_eq!(fs::read(restored.root.join(&path)).unwrap(), bytes);
        assert_eq!(fs::read(scope.root.join(&path)).unwrap(), bytes);
    }

    let images = jobs::set_stage(&scope.root, &scope.id, &live(&scope), Stage::Images).unwrap();
    let (pending, view, _) = shared_sheet::build(&scope.root, &scope.id, &images).unwrap();
    let (new, _) = shared_sheet::review_pending(
        &scope.root,
        &scope.id,
        &pending,
        &view.pending.unwrap().key,
        Decision::Accept,
    )
    .unwrap();
    let now = jobs::set_stage(&scope.root, &scope.id, &new, Stage::Geometry).unwrap();
    declines(&scope, request, "workflow changed");
    declines(
        &scope,
        inspect_args(&scope, &now, &c, &c_inventory, &ids),
        "current verified accepted shared sheet",
    );
}

#[test]
#[ignore = "requires stock Blender 5.3 with a headless Workbench renderer"]
fn scoped_shared_guide_preserves_exact_source_receipt_and_portable_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, project, draft, _, mut import) = shared_model_fixture(tmp.path());
    import["expectedRevision"] = sheet_args(&scope, &draft.id)["expectedRevision"].clone();
    let mut fake = sheet_args(&scope, &draft.id);
    fake["mode"] = json!("guide");
    fake["sharedSourceId"] = json!(uuid::Uuid::new_v4());
    declines(&scope, fake, "exact human-accepted shared model");

    let model = put_model(&scope, &import, "guide-source.glb", &textured_two_objects());
    let source_path = managed_source(&scope, &model);
    let source_bytes = fs::read(&source_path).unwrap();
    let source_sha = format!("{:x}", Sha256::digest(&source_bytes));
    let pending = call(&scope, "asset_job_shared_submit", submit_args(&scope, &draft, &model), None)["source"].clone();
    let mut req = sheet_args(&scope, &draft.id);
    req["mode"] = json!("guide");
    req["sharedSourceId"] = pending["id"].clone();
    declines(&scope, req, "exact human-accepted shared model");
    let own = jobs::open_drafts(&scope.root, &scope.id).unwrap().remove(0);
    let pending_id = uuid::Uuid::parse_str(pending["id"].as_str().unwrap()).unwrap();
    let visible = shared_sheet::review_rows(&scope.root, &scope.id, &own).unwrap()
        .into_iter().find(|r| r.key.id == pending_id).unwrap();
    shared_sheet::review_source(&scope.root, &scope.id, &own, &visible.key, Decision::Accept).unwrap();

    let mut req = sheet_args(&scope, &draft.id);
    req["mode"] = json!("guide");
    req["sharedSourceId"] = pending["id"].clone();
    let mut stale = req.clone();
    stale["expectedRevision"] = json!(req["expectedRevision"].as_u64().unwrap() ^ 1);
    declines(&scope, stale, "workflow changed");
    let mut wrong = req.clone();
    wrong["sourcePath"] = json!("arbitrary.glb");
    declines(&scope, wrong, "Unknown argument: sourcePath");
    let before = hashes(&scope.root);
    let result = call(&scope, RUN, req.clone(), None);
    assert_eq!(result["mode"], "guide");
    assert_eq!(result["sourceSha256"], source_sha);
    assert_eq!(result["workflowRevision"], req["expectedRevision"]);
    assert_eq!(result["reused"], false);
    assert_eq!(result["outputs"].as_array().unwrap().len(), 1);
    let info = &result["outputs"][0];
    let path = PathBuf::from(info["path"].as_str().unwrap());
    assert!(path.starts_with(shared_sheet::GUIDE_STORE));
    assert!(!path.is_absolute());
    let png = fs::read(scope.root.join(&path)).unwrap();
    assert_eq!(info["sha256"], format!("{:x}", Sha256::digest(&png)));
    assert_eq!(info["foregroundPixels"], crate::production::verify_orthographic_png(&png, "guide").unwrap());
    let receipt_path = path.with_file_name("receipt.json");
    let receipt = fs::read(scope.root.join(&receipt_path)).unwrap();
    assert_eq!(result["receiptSha256"], format!("{:x}", Sha256::digest(&receipt)));
    let proof: J = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(proof["binding"]["sourceSha256"], source_sha);
    assert_eq!(proof["binding"]["sharedSourceId"], pending["id"]);
    assert_eq!(proof["pngSha256"], info["sha256"]);
    let after = hashes(&scope.root);
    let mut unrelated = after.clone();
    unrelated.retain(|p,_| !p.starts_with(shared_sheet::GUIDE_STORE));
    unrelated.insert(PathBuf::from(jobs::INDEX), before[Path::new(jobs::INDEX)].clone());
    assert_eq!(unrelated, before);
    let replayed = call(&scope, RUN, req.clone(), None);
    assert_eq!(replayed["operationId"], result["operationId"]);
    assert_eq!(replayed["reused"], true);
    assert_eq!(hashes(&scope.root), after);

    let backup_root = tmp.path().join("guide-backup");
    fs::create_dir(&backup_root).unwrap();
    let mut damaged = png.clone();
    damaged[0] ^= 1;
    fs::write(scope.root.join(&path), damaged).unwrap();
    declines(&scope, req, "failed its size or SHA-256");
    assert!(project.backup(&backup_root).is_err());
    fs::write(scope.root.join(&path), &png).unwrap();
    let zip = project.backup(&backup_root).unwrap();
    let restored = projects::Library::at(tmp.path().join("guide-restored")).restore(&zip).unwrap();
    assert_eq!(fs::read(restored.root.join(path)).unwrap(), png);
    assert_eq!(fs::read(restored.root.join(receipt_path)).unwrap(), receipt);
    assert_eq!(fs::read(source_path).unwrap(), source_bytes);
}

#[test]
#[ignore = "requires stock Blender 5.3 with a headless Workbench renderer"]
fn scoped_module_guide_uses_exact_approved_geometry_and_preserves_every_original() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, geometry, glb) = readiness::module_fixture(tmp.path());
    let scope = Scope { root: project.root.clone(), id: project.info.id.clone() };
    photo_export::export(&scope.root, &scope.id, &geometry).unwrap();
    let rows = module_return::rows(&scope.root, &scope.id, &geometry).unwrap();
    let binding = rows.iter().find_map(|r| r.binding.as_ref()).unwrap();
    let (pending, _) = module_return::import(&scope.root, &scope.id, &geometry, binding, &glb).unwrap();
    let stored = index(&scope);
    let source = &stored["drafts"][0]["moduleReturns"][0];
    let mut args = sheet_args(&scope, &geometry.id);
    args["mode"] = json!("guide");
    args["itemId"] = source["itemId"].clone();
    args["sourceArtifactId"] = source["id"].clone();
    args["expectedSourceSha256"] = source["sha256"].clone();
    declines(&scope, args.clone(), "Review the pending Module");

    let rows = module_return::rows(&scope.root, &scope.id, &pending).unwrap();
    let key = rows.iter().find_map(|r| r.review.as_ref()).unwrap();
    module_return::review_pending(&scope.root, &scope.id, &pending, key, Decision::Accept).unwrap();
    args["expectedRevision"] = sheet_args(&scope, &geometry.id)["expectedRevision"].clone();
    let mut wrong = args.clone();
    wrong["sourceArtifactId"] = json!(uuid::Uuid::new_v4());
    declines(&scope, wrong, "exact current accepted Module geometry ID");
    let mut wrong = args.clone();
    wrong["expectedSourceSha256"] = json!("c".repeat(64));
    declines(&scope, wrong, "exact current accepted Module geometry ID");
    let mut wrong = args.clone();
    wrong["itemId"] = json!(uuid::Uuid::new_v4());
    declines(&scope, wrong, "Module with current verified Geometry references");

    let before = hashes(&scope.root);
    let guide = call(&scope, RUN, args.clone(), None);
    assert_eq!(guide["itemId"], args["itemId"]);
    assert_eq!(guide["sourceArtifactId"], args["sourceArtifactId"]);
    assert_eq!(guide["sourceSha256"], args["expectedSourceSha256"]);
    assert_eq!(guide["workflowRevision"], args["expectedRevision"]);
    assert!(guide.get("sharedSourceId").is_none());
    let output = &guide["outputs"][0];
    let path = PathBuf::from(output["path"].as_str().unwrap());
    assert!(path.starts_with(shared_sheet::GUIDE_STORE));
    let bytes = fs::read(scope.root.join(&path)).unwrap();
    assert_eq!(output["sha256"], format!("{:x}", Sha256::digest(&bytes)));
    assert_eq!(output["foregroundPixels"], crate::production::verify_orthographic_png(&bytes, "guide").unwrap());
    let receipt_path = path.with_file_name("receipt.json");
    let receipt = fs::read(scope.root.join(&receipt_path)).unwrap();
    let proof: J = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(proof["binding"]["geometryId"], args["sourceArtifactId"]);
    assert_eq!(proof["binding"]["humanReview"]["reviewedBy"], "human");
    let after = hashes(&scope.root);
    let mut unrelated = after.clone();
    unrelated.retain(|p,_| !p.starts_with(shared_sheet::GUIDE_STORE));
    unrelated.insert(PathBuf::from(jobs::INDEX), before[Path::new(jobs::INDEX)].clone());
    assert_eq!(unrelated, before);
    assert_eq!(call(&scope, RUN, args, None)["operationId"], guide["operationId"]);
    assert_eq!(after, hashes(&scope.root));
    let draft = jobs::open_drafts(&scope.root, &scope.id).unwrap().remove(0);
    let list = shared_sheet::guide_review_targets(&scope.root, &scope.id, &draft).unwrap();
    assert_eq!(list.len(), 1);
    let target = &list[0];
    assert!(target.decision.is_none());
    assert_eq!(target.item_name.as_deref(), Some("North wall"));
    assert_eq!(json!(target.operation_id), guide["operationId"]);
    assert_eq!(target.receipt_sha256, guide["receiptSha256"].as_str().unwrap());
    assert!(shared_sheet::preview_guide(
        &scope.root, &scope.id, &draft, target.operation_id, &"1".repeat(64),
    ).is_err());
    let shown = shared_sheet::preview_guide(
        &scope.root, &scope.id, &draft, target.operation_id, &target.receipt_sha256,
    ).unwrap();
    assert_eq!(shown.target.operation_id, target.operation_id);
    assert_eq!(shown.target.item_name, target.item_name);
    assert!(shown.png == image::load_from_memory(&bytes).unwrap().into_rgba8());
    let accept = shared_sheet::GuideDecision::Accept;
    let reject = shared_sheet::GuideDecision::Reject;
    let decide = |decision| shared_sheet::decide_guide(
        &scope.root, &scope.id, &draft, target.operation_id, &target.receipt_sha256, decision);
    let mut damaged = bytes.clone();
    damaged[0] ^= 0x40;
    fs::write(scope.root.join(&path), damaged).unwrap();
    let changed = hashes(&scope.root);
    assert!(decide(accept).is_err());
    assert_eq!(hashes(&scope.root), changed);
    fs::write(scope.root.join(&path), &bytes).unwrap();
    assert_eq!(hashes(&scope.root), after);
    #[cfg(target_os = "linux")]
    if let Some(captures) = std::env::var_os("AETHERFLOW_QA_GUIDE_SCREENSHOTS") {
        let home = tmp.path().join("guide-screen");
        let base = home.join("backups");
        fs::create_dir_all(&base).unwrap();
        let data = home.join("data");
        let library = projects::Library::at(data.join("aetherflow-native"));
        let screen = library.restore(&project.backup(&base).unwrap()).unwrap();
        library.remember(&screen.root).unwrap();
        let root = screen.root.clone();
        let project_id = screen.info.id.clone();
        drop(screen); // The real GUI must acquire the exclusive workspace lease.
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/smoke_geometry_guides.sh");
        let exe = std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").expect("real native QA binary");
        let status = std::process::Command::new("bash").arg(script).arg(exe)
            .arg(&home).arg(captures).arg(&root).status().unwrap();
        assert!(status.success(), "native Geometry guide click through failed");
        let screen_draft = jobs::open_drafts(&root, &project_id).unwrap().remove(0);
        let actual = shared_sheet::guide_review_targets(&root, &project_id, &screen_draft).unwrap();
        assert_eq!(actual[0].operation_id, target.operation_id);
        assert!(actual[0].decision == Some(accept));
        assert_eq!(fs::read(root.join(&path)).unwrap(), bytes);
        assert_eq!(fs::read(root.join(&receipt_path)).unwrap(), receipt);
    }
    decide(accept).unwrap();
    let accepted = shared_sheet::guide_review_targets(&scope.root, &scope.id, &draft).unwrap();
    assert!(accepted[0].decision == Some(accept));
    let reviewed = hashes(&scope.root);
    assert!(decide(reject).is_err());
    assert_eq!(hashes(&scope.root), reviewed);
    let mut unchanged = reviewed;
    unchanged.insert(PathBuf::from(jobs::INDEX), after[Path::new(jobs::INDEX)].clone());
    assert_eq!(unchanged, after);
    assert!(jobs::open_drafts(&scope.root, &scope.id).unwrap()[0] == draft);
    let backups = tmp.path().join("module-guide-backup");
    fs::create_dir(&backups).unwrap();
    let zip = project.backup(&backups).unwrap();
    let restored = projects::Library::at(tmp.path().join("module-guide-restored")).restore(&zip).unwrap();
    assert_eq!(fs::read(restored.root.join(path)).unwrap(), bytes);
    assert_eq!(fs::read(restored.root.join(receipt_path)).unwrap(), receipt);
    let draft = jobs::open_drafts(&restored.root, &restored.info.id).unwrap().remove(0);
    let copied = shared_sheet::guide_review_targets(&restored.root, &restored.info.id, &draft).unwrap();
    assert_eq!(copied[0].operation_id, target.operation_id);
    assert!(copied[0].decision == Some(accept));
}


#[test]
fn geometry_handoff_registers_bounded_manifest_and_recreates_exact_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, geometry, _) = readiness::module_fixture(tmp.path());
    let scope = Scope { root: project.root.clone(), id: project.info.id.clone() };
    let index_before = fs::read(scope.root.join(jobs::INDEX)).unwrap();
    let args = sheet_args(&scope,&geometry.id);
    let old=call(&scope,"asset_job_photos_export",args.clone(),None);
    let mut request=args.clone();
    request["kind"]=json!("geometry");
    let mut refused=request.clone();
    refused["path"]=json!("../unsafe");
    let before=hashes(&scope.root);
    call(&scope,"asset_job_handoff_prepare",refused,Some("Unknown argument"));
    assert_eq!(hashes(&scope.root),before);

    let reply=call(&scope,"asset_job_handoff_prepare",request,None);
    assert_eq!(reply["status"],"ready");
    assert_eq!(reply["kind"],"geometry");
    assert_ne!(reply["operationId"],old["operationId"]);
    let directory=scope.root.join(reply["directory"].as_str().unwrap());
    let path=directory.join("handoff.json");
    let raw=fs::read(&path).unwrap();
    let digest=format!("{:x}",Sha256::digest(&raw));
    assert_eq!(reply["manifest"]["sha256"],digest);
    let manifest:J=serde_json::from_slice(&raw).unwrap();
    assert_eq!(manifest["operationId"],reply["operationId"]);
    assert_eq!(manifest["workflowRevision"],args["expectedRevision"]);
    assert_eq!(manifest["entries"],reply["entries"]);
    let rows=manifest["entries"].as_array().unwrap();
    assert_eq!(rows.len(),2);
    for entry in rows {
        let source=fs::read(directory.join(entry["path"].as_str().unwrap())).unwrap();
        assert_eq!(entry["hash"],format!("{:x}",Sha256::digest(&source)));
        assert!(entry["dependencies"].as_array().unwrap().is_empty());
    }
    let mut read=args.clone();
    read["operationId"]=reply["operationId"].clone();
    let retained=call(&scope,"asset_job_photos_read",read.clone(),None);
    assert_eq!(retained["receipt"]["geometryHandoffSha256"],digest);
    let mut older=args.clone();
    older["operationId"]=old["operationId"].clone();
    fs::write(&path,b"changed").unwrap();
    call(&scope,"asset_job_photos_read",read.clone(),Some("verification failed"));
    let untouched=call(&scope,"asset_job_photos_read",older,None);
    assert!(untouched["receipt"]["geometryHandoffSha256"].is_null());
    assert_eq!(fs::read(&path).unwrap(),b"changed");
    call(&scope,"asset_job_photos_recreate",read.clone(),Some("not overwritten"));
    fs::remove_dir_all(&directory).unwrap();
    assert_eq!(call(&scope,"asset_job_photos_recreate",read,None)["status"],"recreated");
    assert_eq!(fs::read(path).unwrap(),raw);
    assert_eq!(fs::read(scope.root.join(jobs::INDEX)).unwrap(),index_before);
}

#[test]
fn geometry_handoff_shared_sheet_keeps_its_exact_map_and_lineage() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, _, draft, sheet, _) = shared_model_fixture(tmp.path());
    let mut args = sheet_args(&scope, &draft.id);
    args["kind"] = json!("geometry");
    let reply = call(&scope, "asset_job_handoff_prepare", args, None);
    let entries = reply["entries"].as_array().unwrap();
    let sheets: Vec<_> = entries.iter().filter(|row| row["role"] == "sheet").collect();
    // One physical accepted sheet is indexed once per shared member.
    assert_eq!(sheets.len(), sheet["members"].as_array().unwrap().len());
    let row = sheets[0];
    let ids: std::collections::BTreeSet<_> = sheets.iter()
        .map(|entry| entry["itemId"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), sheets.len());
    for shared in &sheets {
        for field in ["artifactId", "hash", "path", "dependencies"] {
            assert_eq!(shared[field], row[field]);
        }
    }
    assert_eq!(row["artifactId"], sheet["artifactId"]);
    assert_eq!(row["hash"], sheet["hash"]);
    let package = scope.root.join(reply["directory"].as_str().unwrap());
    let png = fs::read(package.join(row["path"].as_str().unwrap())).unwrap();
    assert_eq!(row["hash"], format!("{:x}", Sha256::digest(&png)));

    let map_path = package.join("sheet-map.json");
    let map = fs::read(&map_path).unwrap();
    let hash = format!("{:x}", Sha256::digest(&map));
    assert_eq!(row["dependencies"], json!([{"path":"sheet-map.json","hash":hash}]));
    let manifest = fs::read(package.join("handoff.json")).unwrap();
    let decoded: J = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(decoded["entries"], reply["entries"]);
    let mut read = sheet_args(&scope, &draft.id);
    read["operationId"] = reply["operationId"].clone();
    let verified = call(&scope, "asset_job_photos_read", read.clone(), None);
    assert_eq!(verified["receipt"]["sheetMapInputFingerprint"], sheet["sheetInputFingerprint"]);
    assert_eq!(verified["receipt"]["sheetMapSha256"], hash);

    fs::write(&map_path, b"not the accepted sheet map").unwrap();
    let tampered = hashes(&scope.root);
    call(&scope, "asset_job_photos_read", read.clone(), Some("Photo export verification failed"));
    call(&scope, "asset_job_photos_recreate", read.clone(), Some("not overwritten"));
    assert_eq!(hashes(&scope.root), tampered);
    fs::remove_dir_all(&package).unwrap();
    assert_eq!(call(&scope, "asset_job_photos_recreate", read, None)["status"], "recreated");
    assert_eq!(fs::read(map_path).unwrap(), map);
    assert_eq!(fs::read(package.join("handoff.json")).unwrap(), manifest);
}

#[test]
fn geometry_handoff_history_returns_only_the_verified_selected_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, geometry, _) = readiness::module_fixture(tmp.path());
    let scope = Scope { root: project.root.clone(), id: project.info.id.clone() };
    let mut args = sheet_args(&scope, &geometry.id);
    let mut prepared = args.clone();
    prepared["kind"] = json!("geometry");
    let old = call(&scope, "asset_job_handoff_prepare", prepared, None);
    let latest = call(&scope, "asset_job_photos_export", args.clone(), None);
    let frozen = hashes(&scope.root);
    args["operationId"] = old["operationId"].clone();
    let kept = call(&scope, "asset_job_photos_read", args.clone(), None);
    assert_eq!(kept["status"], "outdated");
    let read = &kept["receipt"]["geometryHandoff"];
    assert_eq!(read["entries"], old["entries"]);
    assert_eq!(read["workflowRevision"], old["workflowRevision"]);
    assert_eq!(read["sha256"], old["manifest"]["sha256"]);
    assert_eq!(read["bytes"], old["manifest"]["bytes"]);
    assert!(!read.to_string().contains(scope.root.to_str().unwrap()));
    args["operationId"] = latest["operationId"].clone();
    let other = call(&scope, "asset_job_photos_read", args, None);
    assert!(other["receipt"]["geometryHandoff"].is_null());
    assert_eq!(hashes(&scope.root), frozen);
}

#[test]
fn assembly_can_read_exact_geometry_history_but_cannot_reexport_or_recreate_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, geometry, _) = readiness::module_fixture(tmp.path());
    let scope = Scope { root: project.root.clone(), id: project.info.id.clone() };
    let mut previous = sheet_args(&scope, &geometry.id);
    previous["kind"] = json!("geometry");
    let export = call(&scope, "asset_job_handoff_prepare", previous.clone(), None);
    jobs::set_stage(&scope.root, &scope.id, &geometry, Stage::Assembly).unwrap();
    let mut params = sheet_args(&scope, &geometry.id);
    let snapshot = hashes(&scope.root);
    let details = jobs::get(&scope.root, &scope.id, &geometry.id).unwrap();
    assert_eq!(details["workflow"]["photoExportHistory"], json!([export["operationId"]]));
    params["operationId"] = export["operationId"].clone();
    let read = call(&scope, "asset_job_photos_read", params.clone(), None);
    assert_eq!(read["status"], "outdated");
    assert_eq!(read["current"], false);
    assert_eq!(read["receipt"]["geometryHandoff"]["entries"], export["entries"]);
    assert_eq!(read["workflowRevision"], params["expectedRevision"]);
    assert_ne!(read["workflowRevision"], export["workflowRevision"]);
    assert_eq!(read["receipt"]["geometryHandoff"]["workflowRevision"], export["workflowRevision"]);
    let mut stale = params.clone();
    stale["expectedRevision"] = previous["expectedRevision"].clone();
    call(&scope, "asset_job_photos_read", stale, Some("workflow changed"));
    call(&scope, "asset_job_photos_recreate", params, Some("Open Geometry"));
    let args=sheet_args(&scope, &geometry.id);
    call(&scope, "asset_job_photos_export", args, Some("Open Geometry"));
    assert_eq!(hashes(&scope.root), snapshot);
}
