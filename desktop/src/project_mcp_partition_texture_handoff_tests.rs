use super::*;
use crate::asset_studio_jobs::{Stage, catalog::image_roles::candidate};
use shared_sheet::{check_texture_handoff_current, partition_review_rows, review_partition_prop};

const PREPARE: &str = "asset_job_handoff_prepare";

fn input(scope: &Scope, job: &str) -> J {
    let mut args = sheet_args(scope, job);
    args["kind"] = json!("texture");
    args
}

#[test]
fn scoped_shared_texture_handoff_closed_request_and_empty_do_not_write() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, _, draft, _, _) = shared_model_fixture(tmp.path());
    let good = input(&scope, &draft.id);
    let check = |request, error| {
        let before = hashes(&scope.root);
        call(&scope, PREPARE, request, Some(error));
        assert_eq!(hashes(&scope.root), before);
    };
    check(good.clone(), "No current accepted separated props");
    for (key, value, why) in [
        ("kind", json!("unsupported"), "with kind texture"),
        ("projectId", json!("foreign"), "does not match this session"),
        ("id", json!("asset-studio-job-NOTFOUND0123"), "not found"),
        (
            "expectedRevision",
            json!(good["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        (
            "source",
            json!("/never/expose/client-chosen.fbx"),
            "Unknown argument",
        ),
        ("destination", json!("outside"), "Unknown argument"),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        check(bad, why);
    }
    let tools = rpc(&scope, "tools/list", json!({}));
    let names = tools["tools"].as_array().unwrap();
    assert!(names.iter().any(|t| t["name"] == PREPARE));
    assert!(!names.iter().any(|t| t["name"] == "asset_job_handoff_read" || t["name"] == "asset_job_handoff_open"));
    assert!(index(&scope).get("sharedTextureHandoffs").is_none());
    assert!(
        !scope
            .root
            .join(shared_sheet::TEXTURE_HANDOFF_STORE)
            .exists()
    );
}

pub(super) fn live(scope: &Scope, job: &str) -> jobs::Draft {
    jobs::open_drafts(&scope.root, &scope.id)
        .unwrap()
        .into_iter()
        .find(|d| d.id == job)
        .unwrap()
}

pub(super) fn produce(scope: &Scope, job: &str, first: &J, second: &J, offset: f64) -> J {
    let raw = planar_partition_source();
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    doc["nodes"][0]["translation"][2] = json!(offset);
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    let mut req = sheet_args(scope, job);
    let sheet = check_sheet(scope, &req, None)[0].clone();
    req["sheetArtifactId"] = sheet["artifactId"].clone();
    let model = put_model(scope, &req, "same-name.glb", &glb.to_vec().unwrap());
    fs::remove_file(scope.root.join("production-model-inbox/same-name.glb")).unwrap();
    let d = live(scope, job);
    let source = call(
        scope,
        "asset_job_shared_submit",
        submit_args(scope, &d, &model),
        None,
    )["source"]["id"]
        .clone();
    let d = live(scope, job);
    let shown = shared_sheet::review_rows(&scope.root, &scope.id, &d)
        .unwrap()
        .into_iter()
        .find(|r| json!(r.key.id) == source)
        .unwrap();
    shared_sheet::review_source(&scope.root, &scope.id, &d, &shown.key, Decision::Accept).unwrap();
    let mut args = sheet_args(scope, job);
    args["mode"] = json!("inventory");
    args["sharedSourceId"] = source.clone();
    let inventory = call(scope, RUN, args, None);
    let mut list = sheet_args(scope, job);
    list["operationId"] = inventory["operationId"].clone();
    let result = call(scope, LIST, list.clone(), None);
    let assigned: Vec<_> = result["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|component| {
            list["componentId"] = component["componentId"].clone();
            let faces =
                call(scope, LIST, list.clone(), None)["components"][0]["faceIndices"].clone();
            json!({
                "itemId":if component["object"] == "Other prop" {first} else {second},
                "componentId":component["componentId"],"faceIndices":faces,
            })
        })
        .collect();
    call(
        scope,
        RUN,
        super::args(
            scope,
            job,
            &source,
            &inventory["operationId"],
            json!(assigned),
        ),
        None,
    )
}

pub(super) fn select(scope: &Scope, job: &str, item: &J, result: &J, decision: Decision) {
    let exact = result["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["itemId"] == *item && r["format"] == "fbx")
        .unwrap()["candidateId"]
        .clone();
    let d = live(scope, job);
    let key = partition_review_rows(&scope.root, &scope.id, &d)
        .unwrap()
        .into_iter()
        .find(|r| json!(r.item_id) == *item)
        .unwrap()
        .pending
        .into_iter()
        .find(|r| json!(r.id) == exact)
        .unwrap();
    review_partition_prop(&scope.root, &scope.id, &d, &key, decision).unwrap();
}

fn run_without_blender(scope: &Scope, job: &str) -> J {
    let args = input(scope, job);
    if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_some() {
        let result = rpc_with_worker(
            scope,
            "tools/call",
            json!({"name":PREPARE,"arguments":args}),
            Some(&scope.root.join("blender-must-not-be-called")),
        );
        let response = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{response}");
        assert!(
            !response.contains(scope.root.to_str().unwrap()),
            "{response}"
        );
        serde_json::from_str::<J>(response).unwrap()["data"].clone()
    } else {
        call(scope, PREPARE, args, None)
    }
}

fn current(scope: &Scope, job: &str, receipt: &J) -> R<J> {
    let operation = uuid::Uuid::parse_str(receipt["operationId"].as_str().unwrap()).unwrap();
    check_texture_handoff_current(&scope.root, &scope.id, job, operation)
}

fn absolute(scope: &Scope, receipt: &J, file: &J) -> PathBuf {
    let root = Path::new(receipt["directory"].as_str().unwrap());
    let child = Path::new(file["path"].as_str().unwrap());
    assert!(root.is_relative() && root.starts_with(shared_sheet::TEXTURE_HANDOFF_STORE));
    assert!(child.is_relative() && child.components().count() == 2);
    scope.root.join(root).join(child)
}

#[test]
#[ignore = "requires genuine Blender 5.3 for sealed seed partitions, never for their texture handoff"]
fn scoped_shared_texture_handoff_real_inputs_exact_partial_repeat_stale_and_portable() {
    use image::{Rgb, RgbImage, Rgba, RgbaImage};
    let tmp = tempfile::tempdir().unwrap();
    let (project, d, _, color, _) = readiness::three_prop_texture_fixture(tmp.path());
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let side = tmp.path().join("exact-original-side.jpg");
    RgbImage::from_pixel(33, 29, Rgb([19, 118, 163]))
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
    let geometry = readiness::finish_shared_geometry(&scope.root, &scope.id, d, &color);
    let job = &geometry.id;
    let master = |label| {
        job_get(&scope, job)["workflow"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == label)
            .unwrap()["id"]
            .clone()
    };
    let (zinc, ash, omitted) = (
        master("Zinc Lantern"),
        master("Ash Barrel"),
        master("Omitted Still"),
    );
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let a = produce(&scope, job, &zinc, &ash, 1.);
    select(&scope, job, &zinc, &a, Decision::Accept);
    let g = |op: &J, prop: &J| {
        op["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["itemId"] == *prop && o["format"] == "fbx")
            .unwrap()
            .clone()
    };
    let baseline = job_get(&scope, job);
    let first = run_without_blender(&scope, job);
    assert_eq!(first["status"], "partial");
    assert_eq!(first["scope"], "separated-shared-props-v1");
    assert_eq!(first["workflowRevision"], baseline["workflow"]["revision"]);
    assert_eq!(job_get(&scope, job), baseline);
    let files = first["entries"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(
        first["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| &r["itemId"])
            .collect::<Vec<_>>(),
        vec![&ash, &omitted]
    );
    for file in files {
        assert_eq!(file["itemId"], zinc);
        let path = absolute(&scope, &first, file);
        let bytes = fs::read(path).unwrap();
        assert_eq!(file["bytes"], bytes.len());
        assert_eq!(file["sha256"], format!("{:x}", Sha256::digest(&bytes)));
        match file["role"].as_str().unwrap() {
            "geometry" => {
                assert_eq!(file["sha256"], g(&a, &zinc)["sha256"]);
                assert_eq!(
                    bytes,
                    fs::read(scope.root.join(g(&a, &zinc)["path"].as_str().unwrap())).unwrap()
                );
            }
            "image:front" => assert_eq!(bytes, fs::read(&color).unwrap()),
            "image:side" => assert_eq!(bytes, fs::read(&side).unwrap()),
            _ => panic!("not an original color or exact FBX"),
        }
    }
    assert_eq!(current(&scope, job, &first).unwrap(), first);
    let second = run_without_blender(&scope, job);
    assert_ne!(second["operationId"], first["operationId"]);
    assert_ne!(second["directory"], first["directory"]);
    assert_eq!(second["entries"], first["entries"]);
    assert_eq!(current(&scope, job, &first).unwrap(), first);

    let b = produce(&scope, job, &zinc, &ash, 3.);
    select(&scope, job, &zinc, &b, Decision::Reject);
    assert_eq!(current(&scope, job, &first).unwrap(), first);
    select(&scope, job, &ash, &b, Decision::Accept);
    // A previously waiting item becoming eligible cannot invalidate the old
    // package. Only a newly prepared package includes this extra exact item.
    assert_eq!(current(&scope, job, &first).unwrap(), first);
    let joined = run_without_blender(&scope, job);
    assert_eq!(joined["waiting"].as_array().unwrap().len(), 1);
    assert_eq!(joined["waiting"][0]["itemId"], omitted);
    let joined_entries = joined["entries"].as_array().unwrap();
    assert_eq!(joined_entries.len(), 5);
    assert!(
        !joined_entries
            .iter()
            .any(|f| f["itemId"] == ash && f["role"] == "image:side")
    );

    let path = scope.root.join(g(&a, &zinc)["path"].as_str().unwrap());
    let good = fs::read(&path).unwrap();
    let mut changed = good.clone();
    changed[0] ^= 1;
    fs::write(&path, &changed).unwrap();
    let frozen = hashes(&scope.root);
    call(
        &scope,
        PREPARE,
        input(&scope, job),
        Some("artifact failed verification"),
    );
    assert!(
        current(&scope, job, &first)
            .unwrap_err()
            .contains("verification")
    );
    assert_eq!(hashes(&scope.root), frozen);
    fs::write(path, &good).unwrap();

    // Update the exported original Side through the normal view review. The
    // sheet and current geometry can stay intact; only a fresh handoff is current.
    let before = live(&scope, job);
    let images = jobs::set_stage(&scope.root, &scope.id, &before, Stage::Images).unwrap();
    let replacement = tmp.path().join("replacement-original-side.png");
    RgbaImage::from_pixel(33, 29, Rgba([101, 65, 16, 255]))
        .save(&replacement)
        .unwrap();
    let reviewed = readiness::import_fixture_color(
        &scope.root,
        &scope.id,
        &images,
        "Zinc Lantern",
        "image:side",
        &replacement,
        true,
    );
    jobs::set_stage(&scope.root, &scope.id, &reviewed, Stage::Geometry).unwrap();
    let old_folder = scope.root.join(first["directory"].as_str().unwrap());
    let old_files = hashes(&old_folder);
    assert!(
        current(&scope, job, &first)
            .unwrap_err()
            .contains("outdated")
    );
    assert_eq!(hashes(&old_folder), old_files);
    let fresh = run_without_blender(&scope, job);
    let fresh_side = fresh["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "image:side")
        .unwrap();
    assert_eq!(
        fs::read(absolute(&scope, &fresh, fresh_side)).unwrap(),
        fs::read(&replacement).unwrap()
    );

    // A claimed original is not silently omitted if damaged, even for Side.
    let draft = index(&scope)["drafts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == *job)
        .unwrap()
        .clone();
    let original = draft["colorCandidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == fresh_side["candidateId"] && r["active"] == true)
        .unwrap();
    let file = scope
        .root
        .join(candidate::STORE)
        .join(job)
        .join(zinc.as_str().unwrap())
        .join("image-side")
        .join(format!("{}.png", original["sha256"].as_str().unwrap()));
    let pristine = fs::read(&file).unwrap();
    fs::write(&file, b"damaged claimed Side").unwrap();
    let frozen = hashes(&scope.root);
    call(
        &scope,
        PREPARE,
        input(&scope, job),
        Some("current accepted image:side original could not be verified"),
    );
    assert_eq!(hashes(&scope.root), frozen);
    fs::write(file, &pristine).unwrap();

    let archive_dir = tmp.path().join("backup");
    fs::create_dir(&archive_dir).unwrap();
    let backup = project.backup(&archive_dir).unwrap();
    let restored = projects::Library::at(tmp.path().join("restored"))
        .restore(&backup)
        .unwrap();
    let copy = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(scope.id, copy.id);
    let copied = current(&copy, job, &fresh).unwrap();
    assert_eq!(copied["projectId"], copy.id);
    assert_eq!(copied["entries"], fresh["entries"]);
    assert!(
        current(&copy, job, &first)
            .unwrap_err()
            .contains("outdated")
    );
    assert_eq!(
        hashes(&copy.root.join(first["directory"].as_str().unwrap())),
        old_files
    );
}
