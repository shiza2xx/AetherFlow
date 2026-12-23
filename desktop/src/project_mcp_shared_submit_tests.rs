use super::*;
use crate::asset_studio_jobs::{
    self as jobs, Stage,
    catalog::{
        Decision,
        image_roles::{module_return, photo_export, readiness, shared_sheet},
    },
};

const SUBMIT: &str = "asset_job_shared_submit";

#[path = "project_mcp_shared_local_tests.rs"]
mod shared_local_tests;

pub(super) fn input(scope: &Scope, draft: &jobs::Draft, registration: &J) -> J {
    let mut request = sheet_args(scope, &draft.id);
    request["sheetArtifactId"] = registration["sheetArtifactId"].clone();
    request["artifactId"] = registration["source"]["id"].clone();
    request
}

pub(super) fn managed_source(scope: &Scope, registration: &J) -> PathBuf {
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

pub(super) fn put_model(scope: &Scope, args: &J, file: &str, bytes: &[u8]) -> J {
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

pub(super) fn index(scope: &Scope) -> J {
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
    verify_whole_sheet_fbx_original_and_working_copy();
    verify_whole_sheet_obj_complete_bundle_and_restore();
}

fn verify_whole_sheet_obj_complete_bundle_and_restore() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, project, draft, sheet, mut request) = shared_model_fixture(temp.path());
    let inbox = scope.root.join("production-model-inbox");
    fs::create_dir_all(inbox.join("maps")).unwrap();
    let obj = b"mtllib whole.mtl\no Lantern\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl Painted\nf 1/1 2/2 3/3\no Barrel\nv 3 0 0\nv 4 0 0\nv 3 1 0\nusemtl Painted\nf 4/1 5/2 6/3\n";
    let mtl = b"newmtl Painted\nKd 1 1 1\nmap_Kd maps/albedo.png\n";
    let png = inbox.join("maps/albedo.png");
    image::RgbaImage::from_pixel(4,4,image::Rgba([29,131,217,255])).save(&png).unwrap();
    let png = fs::read(png).unwrap();
    fs::write(inbox.join("whole.obj"),obj).unwrap();
    fs::write(inbox.join("whole.mtl"),mtl).unwrap();
    let hash = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    request["paths"] = json!(["production-model-inbox/whole.obj"]);
    request["expectedSha256"] = json!(hash(obj));
    request["expectedSidecars"] = json!([
        {"relativePath":"whole.mtl","expectedSha256":hash(mtl)},
        {"relativePath":"maps/albedo.png","expectedSha256":hash(&png)}
    ]);
    let mut missing=request.clone();
    missing.as_object_mut().unwrap().remove("expectedSidecars");
    let before=hashes(&scope.root);
    call(&scope, SHARED_IMPORT, missing, Some("OBJ needs exact expectedSidecars"));
    assert_eq!(hashes(&scope.root),before);
    let mut wrong=request.clone();
    wrong["expectedSidecars"][1]["expectedSha256"]=json!("1".repeat(64));
    let failed = rpc(&scope, "tools/call", json!({"name":SHARED_IMPORT,"arguments":wrong}));
    assert_eq!(failed.get("isError").and_then(J::as_bool),Some(true),"{failed}");
    assert_eq!(hashes(&scope.root),before);
    let registered=call(&scope, SHARED_IMPORT, request.clone(), None);
    assert_eq!(registered["sheetArtifactId"],sheet["artifactId"]);
    assert_eq!(registered["source"]["sourceFormat"],"obj");
    assert_eq!(registered["source"]["originalFiles"],3);
    assert_eq!(registered["pending"],false);
    let working=managed_source(&scope,&registered);
    let working_bytes=fs::read(&working).unwrap();
    assert_eq!(registered["source"]["sha256"],hash(&working_bytes));
    let before=hashes(&scope.root);
    let replay=call(&scope,SHARED_IMPORT,request,None);
    assert_eq!(replay["created"],false);
    assert_eq!(replay["source"],registered["source"]);
    assert_eq!(hashes(&scope.root),before);
    let script=temp.path().join("write-shared-zip.py");
    let archive=inbox.join("whole.zip");
    let incomplete=inbox.join("incomplete.zip");
    fs::write(&script,r#"
import sys, zipfile
src, mtl, png, complete, incomplete = sys.argv[sys.argv.index("--")+1:]
for destination in (complete, incomplete):
    with zipfile.ZipFile(destination, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.write(src, "nested/whole.obj")
        archive.write(mtl, "nested/whole.mtl")
        if destination == complete:
            archive.write(png, "nested/maps/albedo.png")
"#).unwrap();
    let output=std::process::Command::new(std::env::var_os("AETHERFLOW_BLENDER").unwrap())
        .args(["--background","--factory-startup","--disable-autoexec","--python-exit-code","9","--python"])
        .arg(script).arg("--").arg(inbox.join("whole.obj")).arg(inbox.join("whole.mtl"))
        .arg(inbox.join("maps/albedo.png")).arg(&archive).arg(&incomplete).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
    let archive_bytes=fs::read(&archive).unwrap();
    let zip_request=|name:&str,sha:String| {
        let mut req=sheet_args(&scope,&draft.id);
        req["sheetArtifactId"]=sheet["artifactId"].clone();
        req["paths"]=json!([format!("production-model-inbox/{name}")]);
        req["expectedSha256"]=json!(sha);
        req
    };
    let before=hashes(&scope.root);
    let bad=zip_request("incomplete.zip",hash(&fs::read(&incomplete).unwrap()));
    let failed=rpc(&scope,"tools/call",json!({"name":SHARED_IMPORT,"arguments":bad}));
    assert_eq!(failed["isError"],true,"{failed}");
    assert_eq!(hashes(&scope.root),before);
    let zip_req=zip_request("whole.zip",hash(&archive_bytes));
    let from_zip=call(&scope,SHARED_IMPORT,zip_req.clone(),None);
    assert_eq!(from_zip["source"]["sourceFormat"],"zip");
    assert_eq!(from_zip["source"]["memberFormat"],"OBJ");
    assert_eq!(from_zip["source"]["memberSha256"],hash(obj));
    assert_eq!(from_zip["pending"],false);
    let before=hashes(&scope.root);
    let repeat_zip=call(&scope,SHARED_IMPORT,zip_req,None);
    assert_eq!(repeat_zip["created"],false);
    assert_eq!(repeat_zip["source"],from_zip["source"]);
    assert_eq!(hashes(&scope.root),before);
    let zip_working=managed_source(&scope,&from_zip);
    let backups=temp.path().join("obj-backups");
    fs::create_dir(&backups).unwrap();
    let backup=project.backup(&backups).unwrap();
    let restored=projects::Library::at(temp.path().join("obj-restore")).restore(&backup).unwrap();
    let copy=Scope{root:restored.root.clone(),id:restored.info.id.clone()};
    let restored_working=managed_source(&copy,&registered);
    assert_eq!(fs::read(&restored_working).unwrap(),working_bytes);
    for (ext,raw) in [("obj",&obj[..]),("mtl",&mtl[..]),("png",png.as_slice())] {
        let file=format!("{}.{}",hash(raw),ext);
        assert_eq!(fs::read(working.with_extension("").join(&file)).unwrap(),raw);
        assert_eq!(fs::read(restored_working.with_extension("").join(&file)).unwrap(),raw);
    }
    let staged=call(&copy,SUBMIT,input(&copy,&draft,&registered),None);
    assert_eq!(staged["source"]["sha256"],registered["source"]["sha256"]);
    assert_eq!(staged["source"]["verification"]["meshCount"],2);
    assert_eq!(staged["source"]["status"],"pending");
    eprintln!("whole_sheet_obj_complete_bundle_and_restore_verified");
    let restored_zip=managed_source(&copy,&from_zip);
    assert_eq!(fs::read(restored_zip.with_extension("zip")).unwrap(),archive_bytes);
    assert_eq!(fs::read(&restored_zip).unwrap(),fs::read(&zip_working).unwrap());
    for (ext,raw) in [("obj",&obj[..]),("mtl",&mtl[..]),("png",png.as_slice())] {
        let file=format!("{}.{}",hash(raw),ext);
        assert_eq!(fs::read(restored_zip.with_extension("").join(&file)).unwrap(),raw);
    }
    let zip_staged=call(&copy,SUBMIT,input(&copy,&draft,&from_zip),None);
    assert_eq!(zip_staged["source"]["artifactId"],from_zip["source"]["id"]);
    assert_eq!(zip_staged["source"]["verification"]["meshCount"],2);
    assert_eq!(zip_staged["source"]["status"],"pending");
    eprintln!("whole_sheet_zip_archive_and_nested_obj_restore_verified");

    let (native, native_project, native_draft, native_sheet, wire) =
        shared_model_fixture(&temp.path().join("native-obj"));
    let native_inbox = native.root.join("production-model-inbox");
    fs::remove_file(native.root.join(wire["paths"][0].as_str().unwrap())).unwrap();
    fs::remove_dir(&native_inbox).unwrap();
    let local = temp.path().join("selected-obj");
    fs::create_dir_all(local.join("maps")).unwrap();
    let selected = local.join("whole.obj");
    fs::write(&selected,obj).unwrap();
    fs::write(local.join("whole.mtl"),mtl).unwrap();
    let intake = |d: &jobs::Draft, active: bool| {
        let key = shared_sheet::desktop_shared_model_intake(&native.root, &native.id, d).unwrap().unwrap();
        shared_sheet::intake_local_shared_model(
            &native.root, &native.id, d, &key, &selected, &std::sync::atomic::AtomicBool::new(active))
    };
    let before = hashes(&native.root);
    assert!(intake(&native_draft,true).is_err(), "Missing texture should refuse native OBJ");
    assert_eq!(hashes(&native.root),before);
    fs::write(local.join("maps/albedo.png"),&png).unwrap();
    assert!(intake(&native_draft,false).is_err());
    assert_eq!(hashes(&native.root),before);
    let shared_sheet::LocalSharedResult::Submitted{draft:current,candidate,status,reused} =
        intake(&native_draft,true).unwrap() else { panic!("Native OBJ did not queue Pending"); };
    assert_eq!(status,shared_sheet::ReturnStatus::Pending);
    assert!(!reused);
    assert_eq!(current.stage,Stage::Geometry);
    let detail = jobs::get(&native.root,&native.id,&current.id).unwrap();
    let row = &detail["workflow"]["sharedSources"][0];
    assert_eq!(row["id"],candidate.to_string());
    assert_eq!(row["verification"]["meshCount"],2);
    let local_glb = native.root.join(shared_sheet::MODEL_STORE).join(&current.id)
        .join(native_sheet["artifactId"].as_str().unwrap())
        .join(format!("{}.glb",row["artifactId"].as_str().unwrap()));
    let before = hashes(&native.root);
    assert!(matches!(intake(&current,true).unwrap(),
        shared_sheet::LocalSharedResult::Submitted{candidate:id,reused:true,..} if id==candidate));
    assert_eq!(hashes(&native.root),before);
    assert!(!native_inbox.exists());
    assert_eq!(fs::read(&selected).unwrap(),obj);
    assert_eq!(fs::read(local.join("whole.mtl")).unwrap(),mtl);
    assert_eq!(fs::read(local.join("maps/albedo.png")).unwrap(),png);
    let backup = native_project.backup(&backups).unwrap();
    let restored = projects::Library::at(temp.path().join("native-obj-restored")).restore(&backup).unwrap();
    let relative = local_glb.strip_prefix(&native.root).unwrap();
    assert_eq!(fs::read(restored.root.join(relative)).unwrap(),fs::read(&local_glb).unwrap());
    for (ext,raw) in [("obj",&obj[..]),("mtl",&mtl[..]),("png",png.as_slice())] {
        let member = relative.with_extension("").join(format!("{}.{}",hash(raw),ext));
        assert_eq!(fs::read(restored.root.join(member)).unwrap(),raw);
    }
    eprintln!("native_whole_sheet_obj_dependencies_pending_and_restore_verified");

    let (native, native_project, native_draft, native_sheet, wire) =
        shared_model_fixture(&temp.path().join("native-zip"));
    let native_inbox = native.root.join("production-model-inbox");
    fs::remove_file(native.root.join(wire["paths"][0].as_str().unwrap())).unwrap();
    fs::remove_dir(&native_inbox).unwrap();
    let selected = temp.path().join("whole.zip");
    fs::write(&selected,b"not a ZIP archive").unwrap();
    let intake = |d: &jobs::Draft, active: bool| {
        let key = shared_sheet::desktop_shared_model_intake(&native.root, &native.id, d).unwrap().unwrap();
        shared_sheet::intake_local_shared_model(
            &native.root, &native.id, d, &key, &selected, &std::sync::atomic::AtomicBool::new(active))
    };
    let before = hashes(&native.root);
    assert!(intake(&native_draft,true).is_err(), "Malformed archive should refuse native ZIP");
    assert_eq!(hashes(&native.root),before);
    fs::write(&selected,&archive_bytes).unwrap();
    assert!(intake(&native_draft,false).is_err());
    assert_eq!(hashes(&native.root),before);
    let shared_sheet::LocalSharedResult::Submitted{draft:current,candidate,status,reused} =
        intake(&native_draft,true).unwrap() else { panic!("Native ZIP did not queue Pending"); };
    assert_eq!(status,shared_sheet::ReturnStatus::Pending);
    assert!(!reused);
    assert_eq!(current.stage,Stage::Geometry);
    let detail = jobs::get(&native.root,&native.id,&current.id).unwrap();
    let row = &detail["workflow"]["sharedSources"][0];
    assert_eq!(row["id"],candidate.to_string());
    assert_eq!(row["verification"]["meshCount"],2);
    let local_glb = native.root.join(shared_sheet::MODEL_STORE).join(&current.id)
        .join(native_sheet["artifactId"].as_str().unwrap())
        .join(format!("{}.glb",row["artifactId"].as_str().unwrap()));
    let before = hashes(&native.root);
    assert!(matches!(intake(&current,true).unwrap(),
        shared_sheet::LocalSharedResult::Submitted{candidate:id,reused:true,..} if id==candidate));
    assert_eq!(hashes(&native.root),before);
    assert!(!native_inbox.exists());
    assert_eq!(fs::read(&selected).unwrap(),archive_bytes);
    let backup = native_project.backup(&backups).unwrap();
    let restored = projects::Library::at(temp.path().join("native-zip-restored")).restore(&backup).unwrap();
    let relative = local_glb.strip_prefix(&native.root).unwrap();
    assert_eq!(fs::read(restored.root.join(relative.with_extension("zip"))).unwrap(),archive_bytes);
    assert_eq!(fs::read(restored.root.join(relative)).unwrap(),fs::read(&local_glb).unwrap());
    for (ext,raw) in [("obj",&obj[..]),("mtl",&mtl[..]),("png",png.as_slice())] {
        let member = relative.with_extension("").join(format!("{}.{}",hash(raw),ext));
        assert_eq!(fs::read(restored.root.join(member)).unwrap(),raw);
    }
    eprintln!("native_whole_sheet_zip_exact_archive_pending_and_restore_verified");
}

fn verify_whole_sheet_fbx_original_and_working_copy() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, project, draft, sheet, import) = shared_model_fixture(temp.path());
    let output = temp.path().join("whole-sheet.fbx");
    let script = temp.path().join("whole-sheet.py");
    fs::write(&script, r#"
import sys
import bpy
bpy.ops.wm.read_factory_settings(use_empty=True)
for name, x in [("Lantern", 0), ("Barrel", 3)]:
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=(x, 0, 0))
    bpy.context.object.name=name
bpy.ops.export_scene.fbx(filepath=sys.argv[sys.argv.index("--")+1])
"#).unwrap();
    let blender = std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let result = std::process::Command::new(blender)
        .args(["--background", "--factory-startup", "--disable-autoexec", "--python-exit-code", "9", "--python"])
        .arg(script).arg("--").arg(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
    let bytes = fs::read(&output).unwrap();
    let registration = put_model(&scope, &import, "whole-sheet.fbx", &bytes);
    assert_eq!(registration["source"]["sourceFormat"], "fbx");
    assert_eq!(registration["source"]["originalSha256"], json!(format!("{:x}", Sha256::digest(&bytes))));
    assert_ne!(registration["source"]["originalSha256"],registration["source"]["sha256"]);
    assert_eq!(registration["sheetArtifactId"], sheet["artifactId"]);
    assert_eq!(registration["stageAdvanced"],false);
    assert_eq!(registration["reviewApproved"],false);
    assert_eq!(registration["pending"],false);
    let working = managed_source(&scope, &registration);
    let original = working.with_extension("fbx");
    assert_eq!(fs::read(&original).unwrap(), bytes);
    let working_bytes = fs::read(&working).unwrap();
    assert_eq!(registration["source"]["sha256"], json!(format!("{:x}", Sha256::digest(&working_bytes))));
    let mut replay = import;
    replay["paths"] = json!(["production-model-inbox/whole-sheet.fbx"]);
    replay["expectedSha256"] = registration["source"]["originalSha256"].clone();
    let before = hashes(&scope.root);
    let repeated = call(&scope, SHARED_IMPORT, replay.clone(), None);
    assert_eq!(repeated["created"], false);
    assert_eq!(repeated["source"], registration["source"]);
    assert_eq!(hashes(&scope.root), before);
    let mut foreign = replay.clone();
    foreign["sheetArtifactId"] = sheet["members"][0]["itemId"].clone();
    call(&scope, SHARED_IMPORT, foreign, Some("current verified accepted shared sheet"));
    assert_eq!(hashes(&scope.root), before);
    let backups = temp.path().join("fbx-backups");
    fs::create_dir(&backups).unwrap();
    let mut altered = bytes.clone();
    altered[64] ^= 1;
    fs::write(&original,&altered).unwrap();
    assert!(project.backup(&backups).is_err());
    let partial = hashes(&scope.root);
    call(&scope, SHARED_IMPORT, replay, Some("Original shared FBX failed its SHA-256 check"));
    assert_eq!(hashes(&scope.root),partial);
    fs::write(&original,&bytes).unwrap();
    let backup = project.backup(&backups).unwrap();
    let restored = projects::Library::at(temp.path().join("fbx-restore")).restore(&backup).unwrap();
    let restored = Scope{root:restored.root.clone(),id:restored.info.id.clone()};
    let restored_working = managed_source(&restored,&registration);
    assert_eq!(fs::read(&restored_working).unwrap(),working_bytes);
    assert_eq!(fs::read(restored_working.with_extension("fbx")).unwrap(),bytes);
    assert_eq!(jobs::backup_files(&restored.root).unwrap(),jobs::backup_files(&scope.root).unwrap());
    let staged = call(&scope, SUBMIT, input(&scope,&draft,&registration), None);
    assert_eq!(staged["source"]["sha256"],registration["source"]["sha256"]);
    assert_eq!(staged["source"]["verification"]["meshCount"],2);
    assert_eq!(staged["source"]["status"],"pending");
    eprintln!("whole_sheet_fbx_original_and_working_copy_verified");
    let (native, native_project, native_draft, native_sheet, wire)=
        shared_model_fixture(&temp.path().join("native-fbx"));
    let inbox=native.root.join("production-model-inbox");
    fs::remove_file(native.root.join(wire["paths"][0].as_str().unwrap())).unwrap();
    fs::remove_dir(&inbox).unwrap();
    let intake=|draft:&jobs::Draft,active:bool| {
        let key=shared_sheet::desktop_shared_model_intake(&native.root,&native.id,draft)
            .unwrap().unwrap();
        shared_sheet::intake_local_shared_model(&native.root,&native.id,draft,&key,&output,
            &std::sync::atomic::AtomicBool::new(active))
    };
    let before=hashes(&native.root);
    assert!(intake(&native_draft,false).is_err());
    assert_eq!(hashes(&native.root),before);
    let result=intake(&native_draft,true).unwrap();
    let shared_sheet::LocalSharedResult::Submitted{draft:current,candidate,status,reused}=result else {
        panic!("Local whole-sheet FBX did not queue Pending");
    };
    assert_eq!(status,shared_sheet::ReturnStatus::Pending);
    assert!(!reused);
    assert_eq!(current.stage,Stage::Geometry);
    let detail=jobs::get(&native.root,&native.id,&current.id).unwrap();
    let row=&detail["workflow"]["sharedSources"][0];
    assert_eq!(row["id"],candidate.to_string());
    assert_eq!(row["verification"]["meshCount"],2);
    let path=native.root.join(shared_sheet::MODEL_STORE).join(&current.id)
        .join(native_sheet["artifactId"].as_str().unwrap())
        .join(format!("{}.fbx",row["artifactId"].as_str().unwrap()));
    assert_eq!(fs::read(&path).unwrap(),bytes);
    assert_eq!(fs::read(&output).unwrap(),bytes);
    assert!(!inbox.exists());
    let before=hashes(&native.root);
    let repeat=intake(&current,true).unwrap();
    assert!(matches!(repeat,shared_sheet::LocalSharedResult::Submitted{candidate:id,reused:true,..} if id==candidate));
    assert_eq!(hashes(&native.root),before);
    let backups=temp.path().join("native-backups");
    fs::create_dir(&backups).unwrap();
    let backup=native_project.backup(&backups).unwrap();
    let restored=projects::Library::at(temp.path().join("native-restore")).restore(&backup).unwrap();
    let relative=path.strip_prefix(&native.root).unwrap();
    assert_eq!(fs::read(restored.root.join(relative)).unwrap(),bytes);
    assert_eq!(fs::read(restored.root.join(relative).with_extension("glb")).unwrap(),
        fs::read(path.with_extension("glb")).unwrap());
    eprintln!("native_whole_sheet_fbx_exact_pending_without_inbox_verified");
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

#[test]
fn scoped_shared_review_has_no_mcp_authority_or_decision_argument() {
    let temp = tempfile::tempdir().unwrap();
    let (scope, _, draft, _, import) = shared_model_fixture(temp.path());
    let registration = call(&scope, SHARED_IMPORT, import, None);
    let before = hashes(&scope.root);
    let names = rpc(&scope, "tools/list", json!({}));
    assert!(!names["tools"].as_array().unwrap().iter().any(|tool| {
        matches!(
            tool["name"].as_str(),
            Some("asset_job_shared_review" | "asset_job_shared_accept" | "asset_job_shared_reject")
        )
    }),);
    let mut request = input(&scope, &draft, &registration);
    request["decision"] = json!("accept");
    assert_eq!(
        rpc(
            &scope,
            "tools/call",
            json!({
                "name":"asset_job_shared_review","arguments":request,
            })
        ),
        J::Null
    );
    check_no_write(&scope, request, "Unknown argument: decision");
    assert_eq!(hashes(&scope.root), before);
}

#[test]
#[ignore = "requires the local Blender 5.3 CLI"]
fn scoped_shared_review_for_exact_human_selection_keeps_other_versions_and_backup() {
    use shared_sheet::{ReturnStatus, ReviewKey};
    let temp = tempfile::tempdir().unwrap();
    let (scope, project, geometry, sheet, import) = shared_model_fixture(temp.path());
    let initial_export = photo_export::export(&scope.root, &scope.id, &geometry).unwrap();
    let rows = module_return::rows(&scope.root, &scope.id, &geometry).unwrap();
    let wall = rows.iter().find_map(|r| r.binding.as_ref()).unwrap();
    let local = scope.root.join(import["paths"][0].as_str().unwrap());
    module_return::import(&scope.root, &scope.id, &geometry, wall, &local).unwrap();

    let live = |s: &Scope| {
        jobs::open_drafts(&s.root, &s.id)
            .unwrap()
            .into_iter()
            .find(|row| row.id == geometry.id)
            .unwrap()
    };
    let rows =
        |s: &Scope, draft: &jobs::Draft| shared_sheet::review_rows(&s.root, &s.id, draft).unwrap();
    let find = |s: &Scope, draft: &jobs::Draft, id: &J| -> ReviewKey {
        let exact = uuid::Uuid::parse_str(id.as_str().unwrap()).unwrap();
        rows(s, draft)
            .into_iter()
            .find(|row| row.key.id == exact)
            .unwrap()
            .key
    };
    let review = |draft: &jobs::Draft, key: &ReviewKey, decision| {
        shared_sheet::review_source(&scope.root, &scope.id, draft, key, decision)
    };
    let preview = |draft: &jobs::Draft, key: &ReviewKey| {
        shared_sheet::preview_source(&scope.root, &scope.id, draft, key)
    };
    let stage = |registered: &J| -> J {
        call(&scope, SUBMIT, input(&scope, &geometry, registered), None)["source"].clone()
    };
    let replay = |s: &Scope, registered: &J| {
        let before = hashes(&s.root);
        let req = input(s, &geometry, registered);
        // On the real binary replay must work even with a missing Blender.
        let value = if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_some() {
            let reply = rpc_with_worker(
                s,
                "tools/call",
                json!({"name": SUBMIT, "arguments": req}),
                Some(&s.root.join("missing-blender")),
            );
            assert_eq!(reply["isError"], false, "{reply}");
            serde_json::from_str::<J>(reply["content"][0]["text"].as_str().unwrap()).unwrap()
                ["data"].clone()
        } else {
            call(s, SUBMIT, req, None)
        };
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["reviewApproved"], false);
        assert_eq!(hashes(&s.root), before);
        value["source"].clone()
    };

    let mut args = import;
    args["expectedRevision"] = sheet_args(&scope, &geometry.id)["expectedRevision"].clone();
    let a_bytes = two_props(3.0);
    let reg_a = put_model(&scope, &args, "shared.glb", &a_bytes);
    let a = stage(&reg_a);
    let a_draft = live(&scope);
    let a_old = find(&scope, &a_draft, &a["id"]);
    fs::remove_file(scope.root.join("production-model-inbox/shared.glb")).unwrap();
    args["expectedRevision"] = sheet_args(&scope, &geometry.id)["expectedRevision"].clone();
    let b_bytes = two_props(6.0);
    let reg_b = put_model(&scope, &args, "shared.glb", &b_bytes);
    let b = stage(&reg_b);
    fs::remove_file(scope.root.join("production-model-inbox/shared.glb")).unwrap();
    let both = live(&scope);
    let a_key = find(&scope, &both, &a["id"]);
    let b_key = find(&scope, &both, &b["id"]);
    assert_eq!(rows(&scope, &both).len(), 2);
    assert_eq!(a_key.status, ReturnStatus::Pending);
    assert_eq!(b_key.status, ReturnStatus::Pending);
    let before = hashes(&scope.root);
    assert_eq!(&*preview(&both, &a_key).unwrap().1.bytes, &a_bytes);
    assert_eq!(&*preview(&both, &b_key).unwrap().1.bytes, &b_bytes);
    assert!(review(&a_draft, &a_old, Decision::Accept).is_err());
    assert!(review(&both, &a_old, Decision::Reject).is_err());
    assert!(
        shared_sheet::review_source(&scope.root, "foreign", &both, &a_key, Decision::Accept)
            .is_err()
    );
    assert_eq!(hashes(&scope.root), before);
    assert_eq!(replay(&scope, &reg_a), a);

    for file in [
        managed_source(&scope, &reg_b),
        scope
            .root
            .join(shared_sheet::STORE)
            .join(&geometry.id)
            .join(sheet["artifactId"].as_str().unwrap())
            .join("sheet-map.json"),
    ] {
        let good = fs::read(&file).unwrap();
        let mut corrupt = good.clone();
        corrupt[0] ^= 1;
        fs::write(&file, &corrupt).unwrap();
        let damaged = hashes(&scope.root);
        assert!(preview(&both, &b_key).is_err());
        assert!(review(&both, &b_key, Decision::Accept).is_err());
        assert!(review(&both, &b_key, Decision::Reject).is_err());
        assert_eq!(hashes(&scope.root), damaged);
        fs::write(file, good).unwrap();
    }
    let before_index = index(&scope);
    let accepted = review(&both, &a_key, Decision::Accept).unwrap();
    let just_a = index(&scope);
    let changed = just_a["drafts"]
        .as_array()
        .unwrap()
        .iter()
        .position(|d| d["id"] == geometry.id)
        .unwrap();
    assert_eq!(
        just_a["drafts"][changed]["sharedSources"][0]["status"],
        "accepted"
    );
    let original_row = &before_index["drafts"][changed]["sharedSources"][0];
    assert!(original_row.get("review").is_none());
    let saved_review = &just_a["drafts"][changed]["sharedSources"][0]["review"];
    assert_eq!(saved_review["reviewedBy"], "human");
    assert!(saved_review["reviewedAtUnixMs"].as_u64().unwrap() > 0);
    let mut no_decision = just_a.clone();
    no_decision["drafts"][changed]["sharedSources"][0] = original_row.clone();
    assert_eq!(no_decision, before_index);
    let mut now = hashes(&scope.root);
    now.insert(
        PathBuf::from(jobs::INDEX),
        before[Path::new(jobs::INDEX)].clone(),
    );
    assert_eq!(now, before);
    let accepted_key = find(&scope, &accepted, &a["id"]);
    assert_eq!(accepted_key.status, ReturnStatus::Accepted);
    assert!(review(&accepted, &accepted_key, Decision::Reject).is_err());
    assert!(
        !preview(&accepted, &accepted_key)
            .unwrap()
            .1
            .parts
            .is_empty()
    );
    let mut accepted_a = a;
    accepted_a["status"] = json!("accepted");
    assert_eq!(replay(&scope, &reg_a), accepted_a);
    let b_key = find(&scope, &accepted, &b["id"]);
    let rejected = review(&accepted, &b_key, Decision::Reject).unwrap();
    let active = rows(&scope, &rejected);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].key.id, accepted_key.id);
    let resubmitted = stage(&reg_b);
    assert_eq!(resubmitted["status"], "pending");
    assert_eq!(resubmitted["artifactId"], b["artifactId"]);
    assert_eq!(resubmitted["sha256"], b["sha256"]);
    assert_ne!(resubmitted["id"], b["id"]);
    assert_eq!(replay(&scope, &reg_b), resubmitted);
    let mut rejected_b = b.clone();
    rejected_b["status"] = json!("rejected");
    let history = json!([accepted_a, rejected_b, resubmitted]);
    let saved = jobs::get(&scope.root, &scope.id, &geometry.id).unwrap();
    assert_eq!(saved["workflow"]["sharedSources"], history);
    assert_eq!(saved["workflow"]["acceptedCatalogCurrent"], true);
    let mut photos = sheet_args(&scope, &geometry.id);
    photos["operationId"] = json!(initial_export.id.unwrap());
    assert_eq!(
        call(&scope, "asset_job_photos_read", photos, None)["current"],
        true
    );
    assert_eq!(
        check_sheet(&scope, &sheet_args(&scope, &geometry.id), None),
        json!([sheet])
    );

    let backups = temp.path().join("shared-review-backups");
    fs::create_dir(&backups).unwrap();
    let backup = project.backup(&backups).unwrap();
    let copy = projects::Library::at(temp.path().join("shared-review-restored"))
        .restore(&backup)
        .unwrap();
    let copy = Scope {
        root: copy.root,
        id: copy.info.id,
    };
    assert_ne!(copy.id, scope.id);
    let restored = live(&copy);
    assert_eq!(
        jobs::get(&copy.root, &copy.id, &geometry.id).unwrap()["workflow"]["sharedSources"],
        history
    );
    assert_eq!(replay(&copy, &reg_a), accepted_a);
    let restored_key = find(&copy, &restored, &accepted_a["id"]);
    assert_ne!(restored_key, accepted_key);
    assert!(shared_sheet::preview_source(&copy.root, &copy.id, &restored, &accepted_key).is_err());
    assert_eq!(
        &*shared_sheet::preview_source(&copy.root, &copy.id, &restored, &restored_key)
            .unwrap()
            .1
            .bytes,
        &a_bytes
    );

    // Malformed human receipts may never elevate a persisted record.
    let saved = index(&scope);
    let path = scope.root.join(jobs::INDEX);
    for invalid in [
        J::Null,
        json!({"reviewedBy":"mcp","reviewedAtUnixMs":100}),
        json!({"reviewedBy":"human","reviewedAtUnixMs":0}),
    ] {
        let mut bad = saved.clone();
        bad["drafts"][changed]["sharedSources"][0]["review"] = invalid;
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(jobs::open_drafts(&scope.root, &scope.id).is_err());
    }
    fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
}
