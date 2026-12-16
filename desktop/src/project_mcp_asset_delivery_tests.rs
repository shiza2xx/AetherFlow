use super::*;
use crate::asset_studio_jobs::assembly::{
    delivery::{Latest, STORE, desktop_latest, desktop_open},
    review_scene, validate_shown,
};

const EXPORT: &str = "asset_job_export";

#[path = "project_mcp_asset_foliage_delivery_tests.rs"]
mod foliage_delivery_tests;

fn request(scope: &Scope, id: &str, glb: Option<bool>) -> J {
    let mut req = sheet_args(scope, id);
    if let Some(glb) = glb {
        req["glb"] = json!(glb);
    }
    req
}

fn reject(scope: &Scope, input: J, why: &str) {
    let before = hashes(&scope.root);
    call(scope, EXPORT, input, Some(why));
    assert_eq!(hashes(&scope.root), before);
}

fn export_folder(scope: &Scope, reply: &J) -> PathBuf {
    let path = Path::new(reply["directory"].as_str().unwrap());
    assert!(path.is_relative() && path.starts_with(STORE) && path.components().count() == 3);
    let folder = scope.root.join(path);
    let manifest = fs::read(folder.join("manifest.json")).unwrap();
    assert_eq!(reply["manifestBytes"], manifest.len());
    assert_eq!(
        reply["manifestSha256"],
        format!("{:x}", Sha256::digest(&manifest))
    );
    assert_eq!(
        reply["manifest"],
        serde_json::from_slice::<J>(&manifest).unwrap()
    );
    for entry in reply["manifest"]["files"].as_array().unwrap() {
        let relative = Path::new(entry["path"].as_str().unwrap());
        assert!(relative.is_relative());
        if entry["format"] == "png" {
            assert_eq!(relative.components().count(), 3);
            assert!(relative.ends_with("textures/foliage-atlas.png"));
        } else {
            assert!((1..=2).contains(&relative.components().count()));
        }
        let bytes = fs::read(folder.join(relative)).unwrap();
        assert_eq!(entry["bytes"], bytes.len());
        assert_eq!(entry["sha256"], format!("{:x}", Sha256::digest(bytes)));
    }
    folder
}

#[test]
fn native_asset_delivery_closed_api_does_not_write_for_early_blockers() {
    let t = tempfile::tempdir().unwrap();
    let (_, scope, draft, _) = job(t.path(), Mode::Composite, true, false, false);
    let job = &draft.id;
    reject(&scope, request(&scope, job, None), "Open Assembly");
    let model = t.path().join("placed.glb");
    fs::write(&model, planar_partition_source()).unwrap();
    approve_module(&scope, job, "Placed Wall", &model);
    jobs::set_stage(&scope.root, &scope.id, &live(&scope, job), Stage::Assembly).unwrap();
    assert_eq!(validate(&scope, job)["canExport"], false);
    let good = request(&scope, job, None);
    reject(&scope, good.clone(), "Accept both the current foliage atlas and its cards");
    for (key, value, why) in [
        ("glb", json!(1), "optional GLB flag"),
        (
            "path",
            json!("/private/not-a-destination"),
            "Unknown argument",
        ),
        ("mode", json!("prop-set"), "Unknown argument"),
        (
            "projectId",
            json!("project-other"),
            "does not match this session",
        ),
        ("id", json!("asset-studio-job-AAAABBBBCCCC"), "not found"),
        (
            "expectedRevision",
            json!(good["expectedRevision"].as_u64().unwrap() ^ 1),
            "changed",
        ),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        reject(&scope, bad, why);
    }
    assert!(!scope.root.join(STORE).exists());
}

#[test]
#[ignore = "requires stock Blender 5.3 for genuine Shared Prop preparation, Assembly and FBX/GLB delivery"]
fn native_asset_delivery_both_modes_preserve_accepted_sources_and_scene_and_recover() {
    let t = tempfile::tempdir().unwrap();
    let (project, scope, draft, _) = job(t.path(), Mode::Composite, false, true, true);
    let job = &draft.id;
    let model = t.path().join("placed.glb");
    fs::write(&model, planar_partition_source()).unwrap();
    approve_module(&scope, job, "Placed Wall", &model);
    let unplaced = t.path().join("unplaced.glb");
    fs::write(&unplaced, readiness::textured_fixture(false)).unwrap();
    approve_module(&scope, job, "Unplaced Wall", &unplaced);
    let prop = job_get(&scope, job)["workflow"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "One Prop")
        .unwrap()["id"]
        .clone();
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let separated = produce(&scope, job, &prop, &prop, 2.);
    select(&scope, job, &prop, &separated, Decision::Accept);
    let raw = readiness::textured_fixture(false);
    let registered = call(
        &scope,
        "asset_job_model_import",
        material::register(&scope, job, &prop, "source.glb", &raw),
        None,
    );
    call(
        &scope,
        "asset_job_return_submit",
        material::submit(&scope, job, &registered["source"]["id"], &prop),
        None,
    );
    let g = live(&scope, job);
    let key = material_review_rows(&scope.root, &scope.id, &g)
        .unwrap()
        .into_iter()
        .find_map(|r| r.pending)
        .unwrap();
    review_prop_material(&scope.root, &scope.id, &g, &key, Decision::Accept).unwrap();
    jobs::set_stage(&scope.root, &scope.id, &live(&scope, job), Stage::Assembly).unwrap();
    let a = call(&scope, RUN, args(&scope, job), None);
    assert_eq!(validate(&scope, job)["canExport"], false);
    reject(
        &scope,
        request(&scope, job, None),
        "Accept an intact current Composite scene",
    );
    let d = live(&scope, job);
    let key = validate_shown(&scope.root, &scope.id, &d)
        .unwrap()
        .pending_scene
        .unwrap()
        .key
        .unwrap();
    review_scene(&scope.root, &scope.id, &d, &key, Decision::Accept).unwrap();
    let pending = call(&scope, RUN, args(&scope, job), None);
    let pending_blend = file(&scope, &pending["outputs"][0]);
    let pristine = fs::read(&pending_blend).unwrap();
    let mut bad = pristine.clone();
    bad[17] ^= 1;
    fs::write(&pending_blend, &bad).unwrap();
    let state = validate(&scope, job);
    assert_eq!(state["pendingScene"]["status"], "unverified");
    assert_eq!(state["acceptedScene"]["candidateId"], a["candidateId"]);
    assert_eq!(state["canExport"], true);
    let snap = job_get(&scope, job);
    let out = call(&scope, EXPORT, request(&scope, job, None), None);
    let old = export_folder(&scope, &out);
    let out_with_glb = call(&scope, EXPORT, request(&scope, job, Some(true)), None);
    let new = export_folder(&scope, &out_with_glb);
    assert_ne!(out["operationId"], out_with_glb["operationId"]);
    assert_ne!(out["exportId"], out_with_glb["exportId"]);
    assert_eq!(
        out["manifest"]["dependencyFingerprint"],
        out_with_glb["manifest"]["dependencyFingerprint"]
    );
    for (bundle, path, glb, n) in [(&out, &old, false, 4), (&out_with_glb, &new, true, 8)] {
        assert_eq!(bundle["manifest"]["files"].as_array().unwrap().len(), n);
        assert_eq!(
            bundle["manifest"]["authority"]["masters"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            bundle["manifest"]["authority"]["scene"]["candidateId"],
            a["candidateId"]
        );
        assert_eq!(bundle["manifest"]["glb"], glb);
        assert_eq!(
            bundle["manifest"]["workerReports"]
                .as_object()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            fs::read(path.join("scene.blend")).unwrap(),
            fs::read(file(&scope, &a["outputs"][0])).unwrap()
        );
        assert_eq!(path.join("scene.glb").exists(), glb);
        if glb {
            assert_eq!(
                fs::read(path.join("scene.glb")).unwrap(),
                fs::read(file(&scope, &a["outputs"][1])).unwrap()
            );
        }
        for f in bundle["manifest"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["format"] == "fbx")
        {
            assert!(
                fs::read(path.join(f["path"].as_str().unwrap()))
                    .unwrap()
                    .starts_with(b"Kaydara FBX Binary  \x00\x1a\x00")
            );
        }
    }
    assert_eq!(job_get(&scope, job), snap);
    assert_eq!(fs::read(&pending_blend).unwrap(), bad);
    fs::write(&pending_blend, pristine).unwrap();

    let rawid = |result: &J| Uuid::parse_str(result["operationId"].as_str().unwrap()).unwrap();
    let (first_id, last_id) = (rawid(&out), rawid(&out_with_glb));
    let shown = live(&scope, job);
    let latest =
        |scope: &Scope, shown: &jobs::Draft| match desktop_latest(&scope.root, &scope.id, shown)
            .unwrap()
        {
            Latest::Current(summary) => summary.operation_id,
            _ => panic!("expected a current verified package"),
        };
    assert_eq!(latest(&scope, &shown), last_id);
    let checked = desktop_open(&scope.root, &scope.id, &shown, last_id).unwrap();
    assert_eq!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &shown)
            .unwrap(),
        new
    );
    let exact_front_dir = scope
        .root
        .join("asset-studio-color-candidates")
        .join(job)
        .join(prop.as_str().unwrap())
        .join("image-front");
    let exact_front = fs::read_dir(exact_front_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before = hashes(&scope.root);
    let pristine_front = fs::read(&exact_front).unwrap();
    let mut altered_front = pristine_front.clone();
    altered_front[17] ^= 1;
    fs::write(&exact_front, &altered_front).unwrap();
    assert!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &shown)
            .is_err()
    );
    assert!(desktop_open(&scope.root, &scope.id, &shown, last_id).is_err());
    fs::write(&exact_front, pristine_front).unwrap();
    assert_eq!(hashes(&scope.root), before);

    let checked = desktop_open(&scope.root, &scope.id, &shown, last_id).unwrap();
    let active_blend = file(&scope, &a["outputs"][0]);
    let scene_sibling = active_blend.parent().unwrap().join("unexpected.png");
    fs::write(&scene_sibling, b"benign test fixture").unwrap();
    assert!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &shown)
            .is_err()
    );
    assert!(desktop_open(&scope.root, &scope.id, &shown, last_id).is_err());
    fs::remove_file(scene_sibling).unwrap();
    assert_eq!(hashes(&scope.root), before);

    let checked = desktop_open(&scope.root, &scope.id, &shown, last_id).unwrap();
    let nested = out_with_glb["manifest"]["files"][0]["path"]
        .as_str()
        .unwrap();
    let the_dir = new.join(nested).parent().unwrap().to_path_buf();
    let extra = the_dir.join("unexpected.png");
    fs::write(&extra, b"benign test fixture").unwrap();
    assert!(
        checked
            .path_for_dispatch(&scope.root, &scope.id, &shown)
            .is_err()
    );
    assert!(desktop_open(&scope.root, &scope.id, &shown, last_id).is_err());
    assert_eq!(latest(&scope, &shown), first_id);
    fs::remove_file(&extra).unwrap();
    assert_eq!(latest(&scope, &shown), last_id);
    let retired = desktop_open(&scope.root, &scope.id, &shown, last_id).unwrap();
    let last = jobs::set_stage(&scope.root, &scope.id, &shown, Stage::Geometry).unwrap();
    assert!(
        retired
            .path_for_dispatch(&scope.root, &scope.id, &shown)
            .is_err()
    );
    jobs::set_stage(&scope.root, &scope.id, &last, Stage::Assembly).unwrap();
    let dest = t.path().join("backups");
    fs::create_dir(&dest).unwrap();
    let snapshot = project.backup(&dest).unwrap();
    let restored = projects::Library::at(t.path().join("restored"))
        .restore(&snapshot)
        .unwrap();
    let new_scope = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    let restored_draft = live(&new_scope, job);
    assert_ne!(new_scope.id, scope.id);
    assert_eq!(latest(&new_scope, &restored_draft), last_id);
    assert!(
        desktop_open(&new_scope.root, &new_scope.id, &restored_draft, last_id)
            .unwrap()
            .path_for_dispatch(&new_scope.root, &new_scope.id, &restored_draft)
            .is_ok()
    );
    for bundle in [&out, &out_with_glb] {
        export_folder(&new_scope, bundle);
    }

    let t = tempfile::tempdir().unwrap();
    let (_, props, draft, _) = super::job(t.path(), Mode::PropSet, false, false, false);
    let job = &draft.id;
    let original = t.path().join("portable.glb");
    fs::write(&original, planar_partition_source()).unwrap();
    approve_module(&props, job, "Placed Wall", &original);
    jobs::set_stage(&props.root, &props.id, &live(&props, job), Stage::Assembly).unwrap();
    let zero = call(&props, EXPORT, request(&props, job, Some(true)), None);
    assert_eq!(zero["manifest"]["authority"]["instances"], json!([]));
    assert_eq!(zero["manifest"]["authority"]["scene"], J::Null);
    let zero_model = zero["manifest"]["files"][1]["path"].as_str().unwrap();
    let zero_path = export_folder(&props, &zero);
    assert_eq!(zero["manifest"]["files"].as_array().unwrap().len(), 2);
    assert!(!zero_path.join("scene.blend").exists());
    let mut d = live(&props, job);
    for stage in [Stage::Geometry, Stage::Images, Stage::Composition] {
        d = jobs::set_stage(&props.root, &props.id, &d, stage).unwrap();
    }
    let id = revision_item(&props, job);
    let mut optional = placement(id, 8.0);
    optional["transform"]["rotation"][0] = json!(1e50);
    d = catalog(&props, &d, Vec::new(), vec![optional.clone()]);
    for stage in [Stage::Images, Stage::Geometry, Stage::Assembly] {
        d = jobs::set_stage(&props.root, &props.id, &d, stage).unwrap();
    }
    assert_eq!(validate(&props, job)["canExport"], true);
    let with_metadata = call(&props, EXPORT, request(&props, job, Some(true)), None);
    let entries = with_metadata["manifest"]["authority"]["instances"]
        .as_array()
        .unwrap();
    assert_eq!(entries.len(), 1);
    for key in ["id", "masterItemId"] {
        assert_eq!(entries[0][key], optional[key]);
    }
    for key in ["position", "rotation", "scale"] {
        let values = |v: &J| -> Vec<f64> {
            v["transform"][key]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_f64().unwrap())
                .collect()
        };
        assert_eq!(values(&entries[0]), values(&optional));
    }
    assert_eq!(with_metadata["manifest"]["authority"]["scene"], J::Null);
    let independent = export_folder(&props, &with_metadata);
    assert_eq!(
        fs::read(zero_path.join(zero_model)).unwrap(),
        fs::read(independent.join(zero_model)).unwrap()
    );
    assert!(!independent.join("scene.glb").exists());
    assert_eq!(
        job_get(&props, job)["workflow"]["sceneCandidates"],
        json!([])
    );
}

fn revision_item(scope: &Scope, job: &str) -> Uuid {
    let row = job_get(scope, job);
    Uuid::parse_str(row["workflow"]["items"][0]["id"].as_str().unwrap()).unwrap()
}
