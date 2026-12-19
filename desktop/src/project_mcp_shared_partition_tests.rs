use super::{
    shared_submit_tests::{index, input as submit_args, managed_source, put_model},
    *,
};
use crate::asset_studio_jobs::{
    self as jobs,
    catalog::{
        Decision,
        image_roles::{module_return, photo_export, readiness, shared_sheet},
    },
};

const RUN: &str = "asset_job_surface_run";
const LIST: &str = "asset_job_components_list";
#[path = "project_mcp_asset_assembly_tests.rs"]
mod asset_assembly_tests;
#[path = "project_mcp_partition_desktop_texture_tests.rs"]
mod desktop_texture_tests;
#[path = "project_mcp_partition_material_return_tests.rs"]
mod material_return_tests;
#[path = "project_mcp_partition_material_review_tests.rs"]
mod material_review_tests;
#[path = "project_mcp_partition_prop_review_tests.rs"]
mod prop_review_tests;
#[path = "project_mcp_partition_texture_handoff_tests.rs"]
mod texture_handoff_tests;

fn args(scope: &Scope, job: &str, source: &J, op: &J, rows: J) -> J {
    let mut req = sheet_args(scope, job);
    req["mode"] = json!("partition");
    req["sharedSourceId"] = source.clone();
    req["inventoryOperationId"] = op.clone();
    req["assignments"] = rows;
    req
}

fn refuse(scope: &Scope, request: J, why: &str) {
    let before = hashes(&scope.root);
    call(scope, RUN, request, Some(why));
    assert_eq!(hashes(&scope.root), before);
}

#[test]
fn scoped_shared_partition_closed_request_and_bounded_wire_envelope() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, _, draft, _, _) = shared_model_fixture(tmp.path());
    let (other, _, foreign, _, _) = shared_model_fixture(&tmp.path().join("separate"));
    let native = || json!(uuid::Uuid::new_v4());
    let rows = json!([{"componentId":"a".repeat(24),"itemId":native(),"faceIndices":[0]}]);
    let req = args(&scope, &draft.id, &native(), &native(), rows);
    refuse(
        &scope,
        req.clone(),
        "does not belong to this exact shared source",
    );
    for (key, value, why) in [
        ("projectId", json!(other.id), "does not match this session"),
        ("id", json!(foreign.id), "not found"),
        (
            "expectedRevision",
            json!(req["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        ("mode", json!("inspect"), "component IDs for inspect"),
        (
            "inventoryOperationId",
            json!(uuid::Uuid::nil()),
            "exact canonical UUIDs",
        ),
        (
            "componentIds",
            json!(["a".repeat(24)]),
            "explicit componentId/itemId/faceIndices",
        ),
        (
            "assignments",
            json!([{"componentId":"a".repeat(24),"group":native(),"faceIndices":[0]}]),
            "explicit componentId/itemId/faceIndices",
        ),
        (
            "assignments",
            json!([{"componentId":"a".repeat(24),"itemId":native(),"faceIndices":[-1]}]),
            "explicit componentId/itemId/faceIndices",
        ),
        (
            "destination",
            json!("/never/expose/test-output"),
            "Unknown argument",
        ),
    ] {
        let mut bad = req.clone();
        bad[key] = value;
        refuse(&scope, bad, why);
    }
    let mut extended = req;
    extended["assignments"] = json!([
        {"componentId":"a".repeat(24),"itemId":native(),"faceIndices":(0..88_000u32).collect::<Vec<_>>()},
        {"componentId":"b".repeat(24),"itemId":native(),"faceIndices":(100_000..188_000u32).collect::<Vec<_>>()}
    ]);
    assert!(extended.to_string().len() > super::super::MAX_REQUEST as usize);
    refuse(
        &scope,
        extended.clone(),
        "does not belong to this exact shared source",
    );
    let message = |name: &str, body: &J| {
        format!(
            "{}\n",
            json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":body}
            })
        )
    };
    let mut inspect = extended.clone();
    inspect["mode"] = json!("inspect");
    for (name, body) in [(RUN, &inspect), (LIST, &extended)] {
        assert_eq!(
            super::super::run(
                scope.clone(),
                message(name, body).as_bytes(),
                &mut Vec::new()
            )
            .unwrap_err(),
            "MCP message exceeds 512 KiB."
        );
    }
    let giant = vec![b' '; super::super::MAX_PARTITION_REQUEST as usize + 1];
    assert!(
        super::super::run(scope.clone(), giant.as_slice(), &mut Vec::new())
            .unwrap_err()
            .contains("4 MiB")
    );
    assert!(index(&scope).get("sharedPartitions").is_none());
}

// One connected two-face planar surface and a disconnected textured object.
// Splitting the planar component in half preserves its original corner normals;
// two separate, offset objects make offset/axis fallback detectable.
fn planar_partition_source() -> Vec<u8> {
    let raw = readiness::textured_fixture(false);
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    let mut bin = glb.bin.take().unwrap().into_owned();
    let mut append = |doc: &mut J, payload: &[u8], target: u32| {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let start = bin.len();
        bin.extend_from_slice(payload);
        let views = doc["bufferViews"].as_array_mut().unwrap();
        let idx = views.len();
        views.push(
            json!({"buffer":0,"byteOffset":start,"byteLength":payload.len(),"target":target}),
        );
        idx
    };
    let x = [0f32, 0., 0., 2., 0., 0., 2., 1., 0., 0., 1., 0.];
    let uv = [0f32, 0., 1., 0., 1., 1., 0., 1.];
    let faces = [0u16, 1, 2, 0, 2, 3];
    let points = append(
        &mut doc,
        &x.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>(),
        34962,
    );
    let tex = append(
        &mut doc,
        &uv.into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>(),
        34962,
    );
    let indices = append(
        &mut doc,
        &faces
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
        34963,
    );
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    let accessors = doc["accessors"].as_array_mut().unwrap();
    let point_idx = accessors.len();
    accessors.extend([
        json!({"bufferView":points,"componentType":5126,"count":4,"type":"VEC3","min":[0,0,0],"max":[2,1,0]}),
        json!({"bufferView":tex,"componentType":5126,"count":4,"type":"VEC2"}),
        json!({"bufferView":indices,"componentType":5123,"count":6,"type":"SCALAR"}),
    ]);
    doc["meshes"][0]["name"] = json!("Other prop");
    doc["meshes"].as_array_mut().unwrap().push(json!({"name":"Planar panel","primitives":[{
        "attributes":{"POSITION":point_idx,"TEXCOORD_0":point_idx+1},"indices":point_idx+2,"material":0
    }]}));
    doc["nodes"] = json!([
        {"mesh":0,"name":"Other prop","translation":[3,2,1]},
        {"mesh":1,"name":"Planar panel","translation":[-2,0,4]}
    ]);
    doc["scenes"] = json!([{"nodes":[0,1]}]);
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    glb.bin = Some(bin.into());
    glb.to_vec().unwrap()
}

#[test]
#[ignore = "requires genuine local Blender 5.3 CLI"]
fn scoped_shared_partition_real_blender_exact_split_pending_and_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, images, foreign, color, _) = readiness::three_prop_sheet_fixture(tmp.path());
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let first = readiness::finish_shared_geometry(&scope.root, &scope.id, images, &color);
    let live = || {
        jobs::open_drafts(&scope.root, &scope.id)
            .unwrap()
            .into_iter()
            .find(|d| d.id == first.id)
            .unwrap()
    };
    photo_export::export(&scope.root, &scope.id, &first).unwrap();
    let sheet = check_sheet(&scope, &sheet_args(&scope, &first.id), None)[0].clone();
    let mut members: Vec<_> = sheet["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["itemId"].clone())
        .collect();
    assert_eq!(members.len(), 3);
    let omitted = job_get(&scope, &first.id)["workflow"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "Omitted Still")
        .unwrap()["id"]
        .clone();
    members.retain(|id| *id != omitted);
    let detail = job_get(&scope, &first.id);
    let wall_id = detail["workflow"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["route"] == "module")
        .unwrap()["id"]
        .clone();
    let wall_file = tmp.path().join("wall.glb");
    fs::write(&wall_file, readiness::textured_fixture(false)).unwrap();
    let modules = module_return::rows(&scope.root, &scope.id, &live()).unwrap();
    let wall = modules.iter().find_map(|row| row.binding.as_ref()).unwrap();
    module_return::import(&scope.root, &scope.id, &live(), wall, &wall_file).unwrap();
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let mut import = sheet_args(&scope, &first.id);
    import["sheetArtifactId"] = sheet["artifactId"].clone();
    let reg = put_model(
        &scope,
        &import,
        "partition-planar-source.glb",
        &planar_partition_source(),
    );
    fs::remove_file(
        scope
            .root
            .join("production-model-inbox/partition-planar-source.glb"),
    )
    .unwrap();
    let source = call(
        &scope,
        "asset_job_shared_submit",
        submit_args(&scope, &first, &reg),
        None,
    )["source"]["id"]
        .clone();
    let candidate = uuid::Uuid::parse_str(source.as_str().unwrap()).unwrap();
    let pending = shared_sheet::review_rows(&scope.root, &scope.id, &live())
        .unwrap()
        .into_iter()
        .find(|r| r.key.id == candidate)
        .unwrap();
    let before = hashes(&scope.root);
    let pending_error = shared_sheet::desktop_mapping_request(&scope.root, &scope.id, &live(), &pending.key)
        .err().unwrap();
    assert!(pending_error.contains("Accept this exact shared model"));
    assert_eq!(hashes(&scope.root), before);
    shared_sheet::review_source(
        &scope.root,
        &scope.id,
        &live(),
        &pending.key,
        Decision::Accept,
    )
    .unwrap();
    let shown = live();
    let accepted = shared_sheet::review_rows(&scope.root, &scope.id, &shown)
        .unwrap().into_iter().find(|row| row.key.id == candidate).unwrap();
    assert!(!accepted.partitioned);
    let prepare = || shared_sheet::desktop_mapping_request(&scope.root, &scope.id, &shown, &accepted.key);
    let before = hashes(&scope.root);
    let prepared = prepare().unwrap();
    let checked_again = prepare().unwrap();
    prepared.recheck(&scope.root).unwrap();
    checked_again.recheck(&scope.root).unwrap();
    assert_eq!(prepared.request, checked_again.request);
    assert_eq!(hashes(&scope.root), before);

    let (_, payload) = prepared.request.text.split_once("Verified source data (JSON):\n").unwrap();
    let data: J = serde_json::from_str(payload).unwrap();
    assert_eq!(data["projectId"], scope.id);
    assert_eq!(data["id"], first.id);
    assert_eq!(data["expectedRevision"], sheet_args(&scope, &first.id)["expectedRevision"]);
    assert_eq!(data["sharedSourceId"], source);
    assert_eq!(data["registeredArtifactId"], reg["source"]["id"]);
    assert_eq!(data["sourceSha256"], reg["source"]["sha256"]);
    assert_eq!(data["sheetArtifactId"], sheet["artifactId"]);
    assert_eq!(data["sheetSha256"], sheet["hash"]);
    assert_eq!(data["sheetInputFingerprint"], sheet["sheetInputFingerprint"]);
    assert_eq!(data["members"], sheet["members"]);
    assert!(!prepared.request.text.contains(scope.root.to_str().unwrap()));
    let map = scope.root.join(shared_sheet::STORE).join(&first.id)
        .join(sheet["artifactId"].as_str().unwrap()).join("sheet-map.json");
    let map_sha = format!("{:x}", Sha256::digest(fs::read(&map).unwrap()));
    assert_eq!(data["sheetMapSha256"], map_sha);
    let verify_paths = [
        (map, "accepted shared sheet"),
        (managed_source(&scope, &reg), "original shared GLB"),
        (scope.root.join("aetherflow-project.json"), "inputs changed"),
    ];
    for (path, message) in verify_paths {
        let current = prepare().unwrap();
        let exact = fs::read(&path).unwrap();
        let mut bad = exact.clone();
        bad[0] ^= 0x40;
        fs::write(&path, bad).unwrap();
        let tampered = hashes(&scope.root);
        assert!(current.recheck(&scope.root).unwrap_err().contains("Mapping inputs changed"));
        let error = prepare().err().unwrap();
        assert!(error.contains(message), "{error}");
        assert!(!error.contains(scope.root.to_str().unwrap()));
        assert_eq!(hashes(&scope.root), tampered);
        fs::write(path, exact).unwrap();
    }
    assert_eq!(hashes(&scope.root), before);
    let pinned = prepare().unwrap();
    let mut inventory = json!({
        "projectId": data["projectId"], "id": data["id"], "expectedRevision": data["expectedRevision"],
    });
    inventory["mode"] = json!("inventory");
    inventory["sharedSourceId"] = data["sharedSourceId"].clone();
    let inventory = call(&scope, RUN, inventory, None);
    assert_eq!(inventory["faceCount"], 3);
    let page = |component: Option<&J>| {
        let mut req = sheet_args(&scope, &first.id);
        req["operationId"] = inventory["operationId"].clone();
        if let Some(id) = component {
            req["componentId"] = id.clone();
        }
        call(&scope, LIST, req, None)["components"].clone()
    };
    let components = page(None);
    assert_eq!(components.as_array().unwrap().len(), 2);
    let id = |label| {
        components
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["object"] == label)
            .unwrap()["componentId"]
            .clone()
    };
    let panel = id("Planar panel");
    let other = id("Other prop");
    assert_eq!(page(Some(&panel))[0]["faceIndices"], json!([0, 1]));
    assert_eq!(page(Some(&other))[0]["faceIndices"], json!([0]));
    let artifacts = |rows| args(&scope, &first.id, &source, &inventory["operationId"], rows);
    let requested = json!([
        {"componentId":panel,"itemId":members[1],"faceIndices":[1]},
        {"componentId":other,"itemId":members[0],"faceIndices":[0]},
        {"componentId":panel,"itemId":members[0],"faceIndices":[0]},
    ]);
    let req = artifacts(requested.clone());
    let mut invalid = requested.clone();
    invalid.as_array_mut().unwrap().remove(0);
    refuse(&scope, artifacts(invalid), "some faces are missing");
    for (index, key, value, error) in [
        (0, "faceIndices", json!([0]), "assigned more than once"),
        (
            0,
            "faceIndices",
            json!([2]),
            "not owned by its exact component",
        ),
        (
            0,
            "componentId",
            json!("a".repeat(24)),
            "exact component IDs",
        ),
        (0, "itemId", wall_id, "not an exact member"),
        (0, "itemId", json!(uuid::Uuid::nil()), "not an exact member"),
        (
            0,
            "faceIndices",
            json!(vec![0; 100_001]),
            "row, face or target limit",
        ),
    ] {
        let mut invalid = requested.clone();
        invalid[index][key] = value;
        refuse(&scope, artifacts(invalid), error);
    }
    let mut stale = req.clone();
    stale["expectedRevision"] = json!(req["expectedRevision"].as_u64().unwrap() ^ 1);
    refuse(&scope, stale, "workflow changed");
    let mut foreign_job = req.clone();
    foreign_job["id"] = json!(foreign.id);
    foreign_job["expectedRevision"] = sheet_args(&scope, &foreign.id)["expectedRevision"].clone();
    refuse(&scope, foreign_job, "Open Geometry");
    let source_file = managed_source(&scope, &reg);
    let pristine = fs::read(&source_file).unwrap();
    let mut tampered = pristine.clone();
    tampered[0] ^= 0x40;
    fs::write(&source_file, &tampered).unwrap();
    refuse(&scope, req.clone(), "failed verification");
    fs::write(&source_file, &pristine).unwrap();
    let store = scope.root.join(shared_sheet::PARTITION_STORE);
    fs::write(&store, b"isolated sentinel").unwrap();
    refuse(&scope, req.clone(), "Unsafe partition project storage.");
    fs::remove_file(&store).unwrap();
    assert!(index(&scope).get("sharedPartitions").is_none());
    let before = hashes(&scope.root);
    let old = job_get(&scope, &first.id);
    let result = call(&scope, RUN, req.clone(), None);
    assert_eq!(result["mode"], "partition");
    assert_eq!(result["componentCount"], 2);
    assert_eq!(
        result["conservation"],
        json!({"sourceFaces":3,"assignedFaces":3,"duplicates":0,"omitted":0})
    );
    let outputs = result["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 5);
    for output in outputs {
        let path = Path::new(output["path"].as_str().unwrap());
        assert!(path.starts_with(shared_sheet::PARTITION_STORE) && !path.is_absolute());
        let bytes = fs::read(scope.root.join(path)).unwrap();
        assert_eq!(output["bytes"], bytes.len());
        assert_eq!(output["sha256"], format!("{:x}", Sha256::digest(&bytes)));
        if output["format"] == "glb" {
            let model = crate::glb::parse_staged_bytes(path.into(), bytes).unwrap();
            assert_eq!(
                model.triangles,
                if output["itemId"] == members[0] { 2 } else { 1 }
            );
            assert_eq!(model.images.len(), 1);
        }
    }
    let job = job_get(&scope, &first.id);
    let rows = &job["workflow"]["sharedGeometryReturns"];
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["status"], "pending");
        assert_eq!(row["role"], "geometry");
        assert_eq!(row["operationId"], result["operationId"]);
        assert_eq!(row["sheetArtifactId"], sheet["artifactId"]);
        assert_ne!(row["itemId"], omitted);
    }
    assert_eq!(
        result["candidateIds"],
        json!(rows.iter().map(|row| &row["id"]).collect::<Vec<_>>())
    );
    assert_eq!(job["job"]["stage"], old["job"]["stage"]);
    for key in [
        "sharedSources",
        "acceptedCatalogCurrent",
        "items",
        "photoExport",
    ] {
        assert_eq!(job["workflow"][key], old["workflow"][key]);
    }
    assert_ne!(job["workflow"]["revision"], old["workflow"]["revision"]);
    assert_eq!(job["workflow"]["revision"], result["workflowRevision"]);
    assert_eq!(
        check_sheet(&scope, &sheet_args(&scope, &first.id), None)[0],
        sheet
    );
    for (path, hash) in before {
        if path != Path::new(jobs::INDEX) {
            assert_eq!(hashes(&scope.root).get(&path), Some(&hash), "{path:?}");
        }
    }
    let partition = store
        .join(&first.id)
        .join(result["operationId"].as_str().unwrap());
    let receipt = fs::read(partition.join("receipt.json")).unwrap();
    let saved: J = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(
        result["receiptSha256"],
        format!("{:x}", Sha256::digest(&receipt))
    );
    assert!(
        !String::from_utf8(receipt)
            .unwrap()
            .contains(scope.root.to_str().unwrap())
    );
    assert_eq!(saved["evidence"]["conservation"], result["conservation"]);
    assert_eq!(saved["assignments"].as_array().unwrap().len(), 3);
    refuse(&scope, req, "workflow changed");
    let repeat = artifacts(requested);
    refuse(&scope, repeat.clone(), "already been partitioned");
    assert!(pinned.recheck(&scope.root).is_err());
    let latest = live();
    let completed = shared_sheet::review_rows(&scope.root, &scope.id, &latest)
        .unwrap().into_iter().find(|row| row.key.id == candidate).unwrap();
    assert!(completed.partitioned);
    let before = hashes(&scope.root);
    let error = shared_sheet::desktop_mapping_request(&scope.root, &scope.id, &latest, &completed.key)
        .err().unwrap();
    assert!(error.contains("already separated"), "{error}");
    assert_eq!(hashes(&scope.root), before);

    // The local guide must use the explicitly approved per-prop output,
    // not its shared ancestor or the other pending prop in the partition.
    let chosen = &rows[1];
    let mut guide = sheet_args(&scope, &first.id);
    guide["mode"] = json!("guide");
    guide["itemId"] = chosen["itemId"].clone();
    guide["sourceArtifactId"] = chosen["id"].clone();
    guide["expectedSourceSha256"] = chosen["glbSha256"].clone();
    refuse(&scope, guide.clone(), "current human-accepted separated prop geometry");
    let chosen_id = uuid::Uuid::parse_str(chosen["id"].as_str().unwrap()).unwrap();
    let review = shared_sheet::partition_review_rows(&scope.root, &scope.id, &latest)
        .unwrap().into_iter().flat_map(|row| row.pending)
        .find(|row| row.id == chosen_id).unwrap();
    shared_sheet::review_partition_prop(&scope.root, &scope.id, &latest, &review, Decision::Accept).unwrap();
    guide["expectedRevision"] = sheet_args(&scope, &first.id)["expectedRevision"].clone();
    let mut wrong = guide.clone();
    wrong["itemId"] = rows[0]["itemId"].clone();
    refuse(&scope, wrong, "current human-accepted separated prop geometry");
    let mut wrong = guide.clone();
    wrong["expectedSourceSha256"] = rows[0]["glbSha256"].clone();
    refuse(&scope, wrong, "current human-accepted separated prop geometry");
    let mut wrong = guide.clone();
    wrong["sharedSourceId"] = source.clone();
    refuse(&scope, wrong, "Supply either");
    let before_guide = hashes(&scope.root);
    let output = call(&scope, RUN, guide.clone(), None);
    assert_eq!(output["sourceArtifactId"], chosen["id"]);
    assert_eq!(output["sourceSha256"], chosen["glbSha256"]);
    let guide_path = PathBuf::from(output["outputs"][0]["path"].as_str().unwrap());
    let guide_receipt = guide_path.with_file_name("receipt.json");
    let proof: J = serde_json::from_slice(&fs::read(scope.root.join(&guide_receipt)).unwrap()).unwrap();
    assert_eq!(proof["binding"]["partitionGeometryId"], chosen["id"]);
    assert_eq!(proof["binding"]["partitionReceiptSha256"], result["receiptSha256"]);
    let image = fs::read(scope.root.join(&guide_path)).unwrap();
    assert_eq!(output["outputs"][0]["sha256"], format!("{:x}", Sha256::digest(&image)));
    assert!(crate::production::verify_orthographic_png(&image, "guide").is_ok());
    let guide_after = hashes(&scope.root);
    let mut unmodified = guide_after.clone();
    unmodified.retain(|p, _| !p.starts_with(shared_sheet::GUIDE_STORE));
    unmodified.insert(PathBuf::from(jobs::INDEX), before_guide[Path::new(jobs::INDEX)].clone());
    assert_eq!(unmodified, before_guide);
    let replay = call(&scope, RUN, guide.clone(), None);
    assert_eq!(replay["operationId"], output["operationId"]);
    assert_eq!(replay["reused"], true);
    assert_eq!(hashes(&scope.root), guide_after);
    // Refresh partition's revision following the separate native approval.
    let mut repeat = repeat;
    repeat["expectedRevision"] = guide["expectedRevision"].clone();

    let glb = scope.root.join(outputs[3]["path"].as_str().unwrap());
    let bytes = fs::read(&glb).unwrap();
    let mut bad = bytes.clone();
    bad[4] ^= 0x40;
    fs::write(&glb, &bad).unwrap();
    refuse(&scope, repeat.clone(), "artifact failed verification");
    let backups = tmp.path().join("backup");
    fs::create_dir(&backups).unwrap();
    assert!(
        project
            .backup(&backups)
            .unwrap_err()
            .contains("artifact failed verification")
    );
    fs::write(&glb, &bytes).unwrap();
    let neighbor = store.join(&first.id).join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&neighbor).unwrap();
    fs::write(neighbor.join("part-0.fbx"), b"not indexed").unwrap();
    let archive = project.backup(&backups).unwrap();
    let library = projects::Library::at(tmp.path().join("restored"));
    let restored = library.restore(&archive).unwrap();
    let copy = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(scope.id, copy.id);
    assert!(
        !copy
            .root
            .join(neighbor.strip_prefix(&scope.root).unwrap())
            .exists()
    );
    assert_eq!(
        &job_get(&copy, &first.id)["workflow"]["sharedGeometryReturns"],
        &job_get(&scope, &first.id)["workflow"]["sharedGeometryReturns"]
    );
    for row in outputs {
        let file = Path::new(row["path"].as_str().unwrap());
        assert_eq!(
            fs::read(scope.root.join(file)).unwrap(),
            fs::read(copy.root.join(file)).unwrap()
        );
    }
    for file in [guide_path, guide_receipt] {
        assert_eq!(fs::read(scope.root.join(&file)).unwrap(), fs::read(copy.root.join(&file)).unwrap());
    }
    let mut req = repeat;
    req["projectId"] = json!(copy.id);
    req["expectedRevision"] = sheet_args(&copy, &first.id)["expectedRevision"].clone();
    if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_some() {
        let stable = hashes(&copy.root);
        let response = rpc_with_worker(
            &copy,
            "tools/call",
            json!({"name":RUN,"arguments":req}),
            Some(&copy.root.join("unavailable-blender")),
        );
        assert_eq!(response["isError"], true);
        assert!(
            response["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("already been partitioned")
        );
        assert_eq!(hashes(&copy.root), stable);
    } else {
        refuse(&copy, req, "already been partitioned");
    }
}

fn job_get(scope: &Scope, id: &str) -> J {
    call(
        scope,
        "asset_job_get",
        json!({"projectId":scope.id,"id":id}),
        None,
    )
}
