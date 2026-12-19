use super::{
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
const LIST: &str = "asset_job_components_list";

fn reject(scope: &Scope, operation: &str, args: J, expected: &str) {
    let before = hashes(&scope.root);
    call(scope, operation, args, Some(expected));
    assert_eq!(hashes(&scope.root), before);
}

fn run_args(scope: &Scope, draft: &jobs::Draft, shared: &J) -> J {
    let mut args = sheet_args(scope, &draft.id);
    args["mode"] = json!("inventory");
    args["sharedSourceId"] = shared.clone();
    args
}

fn list_args(scope: &Scope, draft: &jobs::Draft, result: &J) -> J {
    let mut args = sheet_args(scope, &draft.id);
    args["operationId"] = result["operationId"].clone();
    args
}

fn receipt_path(draft: &jobs::Draft, result: &J) -> PathBuf {
    Path::new(shared_sheet::INVENTORY_STORE)
        .join(&draft.id)
        .join(format!("{}.json", result["operationId"].as_str().unwrap()))
}

fn without_blender(scope: &Scope, tool: &str, req: J) -> J {
    if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_none() {
        return call(scope, tool, req, None);
    }
    let response = rpc_with_worker(
        scope,
        "tools/call",
        json!({"name":tool,"arguments":req}),
        Some(&scope.root.join("unavailable-blender")),
    );
    assert_eq!(response["isError"], false, "{response}");
    let packed = response["content"][0]["text"].as_str().unwrap();
    assert!(!packed.contains(scope.root.to_str().unwrap()));
    serde_json::from_str::<J>(packed).unwrap()["data"].clone()
}

#[test]
fn scoped_shared_inventory_tools_refuse_unreviewed_source_other_modes_and_unbounded_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, _, draft, sheet, import) = shared_model_fixture(tmp.path());
    let registered = call(&scope, SHARED_IMPORT, import, None);
    let tools = rpc(&scope, "tools/list", json!({}));
    let tool = |name| {
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap()
    };
    assert_eq!(tool(RUN)["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        tool(RUN)["inputSchema"]["properties"]["mode"]["enum"],
        json!(["inventory", "inspect", "partition", "assemble", "foliage", "sheet", "crop", "normalize", "guide"])
    );
    assert_eq!(tool(RUN)["annotations"]["readOnlyHint"], false);
    assert_eq!(tool(LIST)["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool(LIST)["annotations"]["readOnlyHint"], true);
    let run = run_args(&scope, &draft, &registered["source"]["id"]);
    reject(&scope, RUN, run.clone(), "human-accepted");
    for (key, bad, why) in [
        ("projectId", json!("foreign"), "does not match this session"),
        ("id", json!("assetjob-absent"), "not found"),
        (
            "expectedRevision",
            json!(run["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        (
            "sharedSourceId",
            json!(uuid::Uuid::nil()),
            "canonical UUIDs",
        ),
        (
            "itemId",
            sheet["members"][0]["itemId"].clone(),
            "inventory mode only",
        ),
        (
            "path",
            json!("production-model-inbox/Stone wall.glb"),
            "Unknown argument",
        ),
        (
            "mode",
            json!("partition"),
            "Supply exact shared source and inventory scope and explicit componentId/itemId/faceIndices rows for partition.",
        ),
        (
            "mode",
            json!("assemble"),
            "Supply only the exact project, job, workflow revision and assemble mode",
        ),
        (
            "mode",
            json!("foliage"),
            "Supply only the exact project, Geometry job, workflow revision and foliage itemId",
        ),
        (
            "mode",
            json!("sheet"),
            "Supply the exact job scope, ordered accepted Front items and optional native 2048 size",
        ),
        ("mode", json!("surface-edit"), "inventory mode only"),
    ] {
        let mut invalid = run.clone();
        invalid[key] = bad;
        reject(&scope, RUN, invalid, why);
    }
    let mut list = sheet_args(&scope, &draft.id);
    list["operationId"] = json!(uuid::Uuid::new_v4());
    reject(&scope, LIST, list.clone(), "does not belong to this job");
    for (key, bad) in [
        ("offset", json!(8193)),
        ("limit", json!(101)),
        ("limit", json!(0)),
        ("componentId", json!("wrong")),
        ("componentId", json!("A".repeat(24))),
        ("faceOffset", json!(1)),
        ("faceLimit", json!(1001)),
    ] {
        let mut invalid = list.clone();
        invalid[key] = bad;
        reject(&scope, LIST, invalid, "bounded inventory pages");
    }
    assert!(index(&scope).get("sharedInventories").is_none());
    assert!(!scope.root.join(shared_sheet::INVENTORY_STORE).exists());
}

pub(super) fn textured_two_objects() -> Vec<u8> {
    let raw = readiness::textured_fixture(false);
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    let mut bin = glb.bin.take().unwrap().into_owned();
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let points = bin.len();
    for f in [
        0f32, 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0., 2., 0., 0., 3., 0., 0., 2., 1., 0.,
    ] {
        bin.extend_from_slice(&f.to_le_bytes());
    }
    let uvs = bin.len();
    for f in [0f32, 0., 1., 0., 1., 1., 0., 1., 0., 0., 1., 0., 0., 1.] {
        bin.extend_from_slice(&f.to_le_bytes());
    }
    let indices = bin.len();
    for vertex in [0u16, 1, 2, 0, 2, 3, 4, 5, 6] {
        bin.extend_from_slice(&vertex.to_le_bytes());
    }
    doc["bufferViews"].as_array_mut().unwrap().extend([
        json!({"buffer":0,"byteOffset":points,"byteLength":84,"target":34962}),
        json!({"buffer":0,"byteOffset":uvs,"byteLength":56,"target":34962}),
        json!({"buffer":0,"byteOffset":indices,"byteLength":18,"target":34963}),
    ]);
    doc["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":3,"componentType":5126,"count":7,"type":"VEC3","min":[0,0,0],"max":[3,1,0]}),
        json!({"bufferView":4,"componentType":5126,"count":7,"type":"VEC2"}),
        json!({"bufferView":5,"componentType":5123,"count":9,"type":"SCALAR"}),
    ]);
    doc["meshes"] = json!([
        {"name":"Лампа","primitives":[{"attributes":{"POSITION":2,"TEXCOORD_0":3},"indices":4,"material":0}]},
        {"name":"Barrel","primitives":[{"attributes":{"POSITION":2,"TEXCOORD_0":3},"indices":4,"material":0}]},
    ]);
    doc["nodes"] =
        json!([{"name":"Лампа","mesh":0},{"name":"Barrel","mesh":1,"translation":[5,0,2]}]);
    doc["scenes"] = json!([{"nodes":[0,1]}]);
    doc["materials"][0]["name"] = json!("Embedded paint");
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    glb.bin = Some(bin.into());
    glb.to_vec().unwrap()
}

#[test]
#[ignore = "requires the local Blender 5.3 CLI"]
fn scoped_shared_inventory_real_blender_pinned_faces_read_without_blender_and_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, project, geometry, sheet, mut original_import) = shared_model_fixture(tmp.path());
    let export = photo_export::export(&scope.root, &scope.id, &geometry).unwrap();
    let walls = module_return::rows(&scope.root, &scope.id, &geometry).unwrap();
    let wall = walls.iter().find_map(|row| row.binding.as_ref()).unwrap();
    let wall_file = scope
        .root
        .join(original_import["paths"][0].as_str().unwrap());
    module_return::import(&scope.root, &scope.id, &geometry, wall, &wall_file).unwrap();
    let live = |s: &Scope| {
        jobs::open_drafts(&s.root, &s.id)
            .unwrap()
            .into_iter()
            .find(|draft| draft.id == geometry.id)
            .unwrap()
    };
    let decide = |source: &J, action| {
        let draft = live(&scope);
        let id = uuid::Uuid::parse_str(source["id"].as_str().unwrap()).unwrap();
        let row = shared_sheet::review_rows(&scope.root, &scope.id, &draft)
            .unwrap()
            .into_iter()
            .find(|row| row.key.id == id)
            .unwrap();
        shared_sheet::review_source(&scope.root, &scope.id, &draft, &row.key, action).unwrap();
    };
    original_import["expectedRevision"] =
        sheet_args(&scope, &geometry.id)["expectedRevision"].clone();
    let registered = put_model(
        &scope,
        &original_import,
        "whole-mesh.glb",
        &textured_two_objects(),
    );
    let submitted = call(
        &scope,
        "asset_job_shared_submit",
        submit_args(&scope, &geometry, &registered),
        None,
    )["source"]
        .clone();
    reject(
        &scope,
        RUN,
        run_args(&scope, &geometry, &submitted["id"]),
        "human-accepted",
    );
    decide(&submitted, Decision::Accept);
    let stale = run_args(&scope, &geometry, &submitted["id"]);
    original_import["expectedRevision"] =
        sheet_args(&scope, &geometry.id)["expectedRevision"].clone();
    let alt_registered = call(&scope, SHARED_IMPORT, original_import, None);
    let alt = call(
        &scope,
        "asset_job_shared_submit",
        submit_args(&scope, &geometry, &alt_registered),
        None,
    )["source"]
        .clone();
    reject(
        &scope,
        RUN,
        run_args(&scope, &geometry, &alt["id"]),
        "human-accepted",
    );
    decide(&alt, Decision::Reject);
    reject(
        &scope,
        RUN,
        run_args(&scope, &geometry, &alt["id"]),
        "human-accepted",
    );
    reject(&scope, RUN, stale, "workflow changed");
    reject(
        &scope,
        RUN,
        run_args(&scope, &geometry, &registered["source"]["id"]),
        "human-accepted",
    );
    fs::remove_file(scope.root.join("production-model-inbox/whole-mesh.glb")).unwrap();
    let req = run_args(&scope, &geometry, &submitted["id"]);
    let sheet_file = scope
        .root
        .join(shared_sheet::STORE)
        .join(&geometry.id)
        .join(sheet["artifactId"].as_str().unwrap())
        .join("sheet-map.json");
    for (file, problem) in [
        (
            managed_source(&scope, &registered),
            "registered shared GLB failed verification",
        ),
        (sheet_file.clone(), "current verified accepted shared sheet"),
    ] {
        let saved = fs::read(&file).unwrap();
        let mut corrupt = saved.clone();
        corrupt[0] ^= 1;
        fs::write(&file, corrupt).unwrap();
        reject(&scope, RUN, req.clone(), problem);
        fs::write(file, saved).unwrap();
    }
    assert!(!scope.root.join(shared_sheet::INVENTORY_STORE).exists());
    let before = hashes(&scope.root);
    let old_index = index(&scope);
    let old_view = call(
        &scope,
        "asset_job_get",
        json!({"projectId":scope.id,"id":geometry.id}),
        None,
    );
    let result = call(&scope, RUN, req.clone(), None);
    assert_eq!(result["workflowRevision"], req["expectedRevision"]);
    assert_eq!(result["sharedSourceId"], submitted["id"]);
    assert_eq!(result["componentCount"], 4);
    assert_eq!(result["meshCount"], 2);
    assert_eq!(result["faceCount"], 6);
    assert_eq!(result["outputs"], json!([]));
    assert_eq!(result["checkpointId"], J::Null);
    let path = receipt_path(&geometry, &result);
    let receipt = fs::read(scope.root.join(&path)).unwrap();
    assert_eq!(
        result["receiptSha256"],
        format!("{:x}", Sha256::digest(&receipt))
    );
    let proof: J = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(proof["reportSha256"], result["reportSha256"]);
    assert_eq!(proof["binding"]["humanReview"]["reviewedBy"], "human");
    assert_eq!(proof["binding"]["sheetArtifactId"], sheet["artifactId"]);
    assert_eq!(
        proof["binding"]["sourceSha256"],
        registered["source"]["sha256"]
    );
    let new_index = index(&scope);
    let mut no_operations = new_index.clone();
    no_operations
        .as_object_mut()
        .unwrap()
        .remove("sharedInventories")
        .unwrap();
    assert_eq!(no_operations, old_index);
    assert_eq!(
        new_index["sharedInventories"][0]["operationId"],
        result["operationId"]
    );
    let mut now = hashes(&scope.root);
    now.retain(|key, _| !key.starts_with(shared_sheet::INVENTORY_STORE));
    now.insert(
        PathBuf::from(jobs::INDEX),
        before[Path::new(jobs::INDEX)].clone(),
    );
    assert_eq!(now, before);
    assert_eq!(
        call(
            &scope,
            "asset_job_get",
            json!({"projectId":scope.id,"id":geometry.id}),
            None
        ),
        old_view
    );
    let mut photo = sheet_args(&scope, &geometry.id);
    photo["operationId"] = json!(export.id.unwrap());
    assert_eq!(
        call(&scope, "asset_job_photos_read", photo, None)["current"],
        true
    );

    let query = list_args(&scope, &geometry, &result);
    let before = hashes(&scope.root);
    let list = without_blender(&scope, LIST, query.clone());
    assert_eq!(list["total"], 4);
    assert_eq!(list["offset"], 0);
    let components = list["components"].as_array().unwrap();
    assert!(
        components
            .iter()
            .all(|row| row.get("faceIndices").is_none() && row.get("vertices").is_none())
    );
    assert_eq!(
        components
            .iter()
            .filter(|row| row["object"] == "Лампа")
            .count(),
        2
    );
    assert_eq!(
        components
            .iter()
            .filter(|row| row["object"] == "Barrel")
            .count(),
        2
    );
    let mut one = query.clone();
    one["offset"] = json!(1);
    one["limit"] = json!(1);
    assert_eq!(
        without_blender(&scope, LIST, one)["components"],
        json!([components[1]])
    );
    let mut coverage: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for row in components {
        assert_eq!(row["materials"], json!(["Embedded paint"]));
        assert_eq!(row["componentId"].as_str().unwrap().len(), 24);
        let mut exact = query.clone();
        exact["componentId"] = row["componentId"].clone();
        exact["faceLimit"] = json!(1);
        let per_object = coverage
            .entry(row["object"].as_str().unwrap().to_owned())
            .or_default();
        for pos in 0..row["faceCount"].as_u64().unwrap() {
            exact["faceOffset"] = json!(pos);
            let result = without_blender(&scope, LIST, exact.clone());
            assert_eq!(result["total"], 1);
            assert_eq!(result["components"][0]["componentId"], row["componentId"]);
            assert_eq!(result["components"][0]["faceOffset"], pos);
            let faces = result["components"][0]["faceIndices"].as_array().unwrap();
            assert_eq!(faces.len(), 1);
            per_object.push(faces[0].as_u64().unwrap());
        }
    }
    for faces in coverage.values_mut() {
        faces.sort_unstable();
        assert_eq!(faces.as_slice(), [0, 1, 2]);
    }
    let mut wrong = query.clone();
    wrong["componentId"] = json!("f".repeat(24));
    assert_eq!(
        without_blender(&scope, LIST, wrong)["components"],
        json!([])
    );
    assert_eq!(hashes(&scope.root), before);
    let second = call(&scope, RUN, req, None);
    assert_ne!(second["operationId"], result["operationId"]);
    assert_eq!(second["workflowRevision"], result["workflowRevision"]);
    assert_eq!(without_blender(&scope, LIST, query.clone()), list);

    let backups = tmp.path().join("inventory-backups");
    fs::create_dir(&backups).unwrap();
    let backup = project.backup(&backups).unwrap();
    let restored = projects::Library::at(tmp.path().join("inventory-restored"))
        .restore(&backup)
        .unwrap();
    let copy = Scope {
        root: restored.root,
        id: restored.info.id,
    };
    let restored_query = list_args(&copy, &live(&copy), &result);
    assert_ne!(
        restored_query["expectedRevision"],
        query["expectedRevision"]
    );
    let before_copy = hashes(&copy.root);
    assert_eq!(without_blender(&copy, LIST, restored_query), list);
    assert_eq!(hashes(&copy.root), before_copy);
    assert_eq!(fs::read(copy.root.join(&path)).unwrap(), receipt);
    for (file, failure) in [
        (
            scope.root.join(&path),
            "inventory receipt failed verification",
        ),
        (
            managed_source(&scope, &registered),
            "registered shared GLB failed verification",
        ),
        (sheet_file, "current verified accepted shared sheet"),
    ] {
        let good = fs::read(&file).unwrap();
        let mut broken = good.clone();
        broken[0] ^= 1;
        fs::write(&file, broken).unwrap();
        reject(&scope, LIST, query.clone(), failure);
        if file == scope.root.join(&path) {
            assert!(project.backup(&backups).is_err());
        }
        fs::write(file, good).unwrap();
    }
    let images = jobs::set_stage(&scope.root, &scope.id, &live(&scope), Stage::Images).unwrap();
    let (pending, view, _) = shared_sheet::build(&scope.root, &scope.id, &images).unwrap();
    let (approved, _) = shared_sheet::review_pending(
        &scope.root,
        &scope.id,
        &pending,
        &view.pending.unwrap().key,
        Decision::Accept,
    )
    .unwrap();
    let fresh = jobs::set_stage(&scope.root, &scope.id, &approved, Stage::Geometry).unwrap();
    let current = check_sheet(&scope, &sheet_args(&scope, &fresh.id), None);
    assert_eq!(current[0]["hash"], sheet["hash"]);
    assert_ne!(current[0]["artifactId"], sheet["artifactId"]);
    reject(&scope, LIST, query, "workflow changed");
    reject(
        &scope,
        LIST,
        list_args(&scope, &fresh, &result),
        "current verified accepted shared sheet",
    );
    assert_eq!(fs::read(scope.root.join(path)).unwrap(), receipt);
}
