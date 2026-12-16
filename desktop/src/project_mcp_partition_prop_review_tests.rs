use super::*;
use shared_sheet::{partition_review_rows, preview_partition_prop, review_partition_prop};

#[test]
#[ignore = "requires genuine Blender 5.3 to produce exact distinct partition versions"]
fn scoped_partition_prop_review_exact_pair_reject_history_and_restored_active() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, d, _, color, _) = readiness::three_prop_sheet_fixture(tmp.path());
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let geometry = readiness::finish_shared_geometry(&scope.root, &scope.id, d, &color);
    let job = &geometry.id;
    let latest = |s: &Scope| {
        jobs::open_drafts(&s.root, &s.id)
            .unwrap()
            .into_iter()
            .find(|d| d.id == *job)
            .unwrap()
    };
    let sheet = check_sheet(&scope, &sheet_args(&scope, job), None)[0].clone();
    let member = |name| {
        job_get(&scope, job)["workflow"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == name)
            .unwrap()["id"]
            .clone()
    };
    let picked = member("Zinc Lantern");
    let neighbour = member("Ash Barrel");
    let waiting = member("Omitted Still");
    let picked_uuid = uuid::Uuid::parse_str(picked.as_str().unwrap()).unwrap();
    let inbox = scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let produce = |offset: f64| {
        let raw = planar_partition_source();
        let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
        let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
        doc["nodes"][0]["translation"][2] = json!(offset);
        glb.json = serde_json::to_vec(&doc).unwrap().into();
        let mut import = sheet_args(&scope, job);
        import["sheetArtifactId"] = sheet["artifactId"].clone();
        let model = put_model(&scope, &import, "same-name.glb", &glb.to_vec().unwrap());
        fs::remove_file(inbox.join("same-name.glb")).unwrap();
        let id = call(
            &scope,
            "asset_job_shared_submit",
            submit_args(&scope, &geometry, &model),
            None,
        )["source"]["id"]
            .clone();
        let shared = uuid::Uuid::parse_str(id.as_str().unwrap()).unwrap();
        let d = latest(&scope);
        let whole = shared_sheet::review_rows(&scope.root, &scope.id, &d)
            .unwrap()
            .into_iter()
            .find(|r| r.key.id == shared)
            .unwrap();
        shared_sheet::review_source(&scope.root, &scope.id, &d, &whole.key, Decision::Accept)
            .unwrap();
        let mut req = sheet_args(&scope, job);
        req["mode"] = json!("inventory");
        req["sharedSourceId"] = id.clone();
        let inventory = call(&scope, RUN, req, None);
        let mut list = sheet_args(&scope, job);
        list["operationId"] = inventory["operationId"].clone();
        let parts = call(&scope, LIST, list.clone(), None);
        let face_rows: Vec<_> = parts["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                list["componentId"] = p["componentId"].clone();
                let faces =
                    call(&scope, LIST, list.clone(), None)["components"][0]["faceIndices"].clone();
                let item = if p["object"] == "Other prop" {
                    &picked
                } else {
                    &neighbour
                };
                json!({"componentId":p["componentId"],"itemId":item,"faceIndices":faces})
            })
            .collect();
        call(
            &scope,
            RUN,
            args(
                &scope,
                job,
                &id,
                &inventory["operationId"],
                json!(face_rows),
            ),
            None,
        )
    };
    let output = |result: &J, format: &str| {
        result["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|val| val["itemId"] == picked && val["format"] == format)
            .unwrap()
            .clone()
    };
    let show = |s: &Scope, d: &jobs::Draft, key: &shared_sheet::PartitionReviewKey| {
        let (name, scene) = preview_partition_prop(&s.root, &s.id, d, key).unwrap();
        assert_eq!(name, "Zinc Lantern");
        format!("{:x}", Sha256::digest(scene.bytes.as_slice()))
    };
    let pick_rows =
        |s: &Scope, d: &jobs::Draft| {
            let rows = partition_review_rows(&s.root, &s.id, d).unwrap();
            assert_eq!(rows.len(), 3);
            assert!(rows.iter().any(|r| json!(r.item_id) == waiting
                && r.pending.is_empty()
                && r.accepted.is_none()));
            rows.into_iter().find(|r| r.item_id == picked_uuid).unwrap()
        };
    let a = produce(1.);
    let stale = latest(&scope);
    let a0 = pick_rows(&scope, &stale).pending.remove(0);
    assert_eq!(show(&scope, &stale, &a0), output(&a, "glb")["sha256"]);
    let b = produce(3.);
    let a_file = output(&a, "glb")["path"].as_str().unwrap().to_owned();
    let b_file = output(&b, "glb")["path"].as_str().unwrap().to_owned();
    assert_eq!(
        Path::new(&a_file).file_name(),
        Path::new(&b_file).file_name()
    );
    assert_ne!(output(&a, "glb")["sha256"], output(&b, "glb")["sha256"]);
    let before = hashes(&scope.root);
    assert!(
        review_partition_prop(&scope.root, &scope.id, &stale, &a0, Decision::Accept)
            .unwrap_err()
            .contains("workflow changed")
    );
    assert_eq!(hashes(&scope.root), before);
    let current = latest(&scope);
    let displayed = pick_rows(&scope, &current);
    assert_eq!(displayed.pending.len(), 2);
    for (key, input) in displayed.pending.iter().zip([&b, &a]) {
        assert_eq!(json!(key.id), output(input, "glb")["candidateId"]);
        assert_eq!(show(&scope, &current, key), output(input, "glb")["sha256"]);
    }
    let accepted = review_partition_prop(
        &scope.root,
        &scope.id,
        &current,
        &displayed.pending[1],
        Decision::Accept,
    )
    .unwrap();
    let after_accept = hashes(&scope.root);
    assert!(
        before
            .iter()
            .filter(|(p, _)| p.as_path() != Path::new(jobs::INDEX))
            .all(|(p, h)| after_accept.get(p) == Some(h))
    );
    let b_key = pick_rows(&scope, &accepted).pending.remove(0);
    let targets = [
        PathBuf::from(&b_file),
        PathBuf::from(output(&b, "fbx")["path"].as_str().unwrap()),
        Path::new(&b_file).parent().unwrap().join("receipt.json"),
    ];
    for file in targets {
        let path = scope.root.join(file);
        let good = fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[0] ^= 0x40;
        fs::write(&path, bad).unwrap();
        let stable = hashes(&scope.root);
        assert!(
            preview_partition_prop(&scope.root, &scope.id, &accepted, &b_key)
                .err()
                .unwrap()
                .contains("verification")
        );
        for decision in [Decision::Accept, Decision::Reject] {
            assert!(
                review_partition_prop(&scope.root, &scope.id, &accepted, &b_key, decision)
                    .unwrap_err()
                    .contains("verification")
            );
            assert_eq!(hashes(&scope.root), stable);
        }
        fs::write(path, good).unwrap();
    }
    let before = job_get(&scope, job);
    let decided =
        review_partition_prop(&scope.root, &scope.id, &accepted, &b_key, Decision::Reject).unwrap();
    let after = job_get(&scope, job);
    for key in [
        "items",
        "sharedSources",
        "acceptedCatalogCurrent",
        "photoExport",
    ] {
        assert_eq!(before["workflow"][key], after["workflow"][key]);
    }
    assert_eq!(before["job"]["stage"], after["job"]["stage"]);
    for (old, new) in before["workflow"]["sharedGeometryReturns"]
        .as_array()
        .unwrap()
        .iter()
        .zip(
            after["workflow"]["sharedGeometryReturns"]
                .as_array()
                .unwrap(),
        )
    {
        if old["id"] == json!(b_key.id) {
            assert_eq!(new["status"], "rejected");
            assert_eq!(new["review"]["reviewedBy"], "human");
            assert!(new.get("active").is_none());
        } else {
            assert_eq!(old, new);
        }
    }
    let active = pick_rows(&scope, &decided).accepted.unwrap();
    assert_eq!(show(&scope, &decided, &active), output(&a, "glb")["sha256"]);
    assert_eq!(json!(active.id), output(&a, "glb")["candidateId"]);
    let stable = hashes(&scope.root);
    assert!(
        review_partition_prop(&scope.root, &scope.id, &decided, &active, Decision::Reject)
            .unwrap_err()
            .contains("Only an exact pending")
    );
    assert_eq!(hashes(&scope.root), stable);
    let backup = tmp.path().join("archive");
    fs::create_dir(&backup).unwrap();
    let archive = project.backup(&backup).unwrap();
    let restored = projects::Library::at(tmp.path().join("restored"))
        .restore(&archive)
        .unwrap();
    let copy = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_eq!(
        job_get(&copy, job)["workflow"]["sharedGeometryReturns"],
        after["workflow"]["sharedGeometryReturns"]
    );
    let copy_state = latest(&copy);
    let restored_active = pick_rows(&copy, &copy_state).accepted.unwrap();
    assert_eq!(
        show(&copy, &copy_state, &restored_active),
        output(&a, "glb")["sha256"]
    );
    assert!(
        rpc(&scope, "tools/list", json!({}))["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| !tool["name"]
                .as_str()
                .unwrap()
                .starts_with("asset_job_partition_review"))
    );
}
