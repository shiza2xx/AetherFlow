use super::*;
use crate::asset_studio_jobs::{
    INDEX,
    assembly::{delivery, preview_scene, review_scene, validate_shown},
    catalog::placement as corrections,
};

const SUBMIT: &str = "asset_job_catalog_submit";
const EXPORT: &str = "asset_job_export";
const TEST_EVIDENCE: &str = "Move the exact left instance clear of the doorway.";

fn req(scope: &Scope, id: &str, rows: Option<J>) -> J {
    let current = job_get(scope, id);
    let mut request = json!({
        "projectId": scope.id, "id": id, "items": [],
        "expectedRevision": current["workflow"]["revision"],
        "expectedJobRevision": current["job"]["revision"],
    });
    if let Some(rows) = rows {
        request["instances"] = rows;
    }
    request
}

fn different(row: &mut J) {
    row["transform"] = json!({
        "position":[1.25,-3.25,5.75],"rotation":[-0.4,0.225,0.55],"scale":[2.125,0.5625,1.125]
    });
    row["placementConfidence"] = json!("inferred");
    row["placementEvidence"] = json!(TEST_EVIDENCE);
}

fn refuse_proposal(scope: &Scope, request: J, why: &str) {
    let before = hashes(&scope.root);
    call(scope, SUBMIT, request, Some(why));
    assert_eq!(hashes(&scope.root), before);
}

fn id(row: &J) -> Uuid {
    Uuid::parse_str(row.as_str().unwrap()).unwrap()
}

fn no_index(scope: &Scope) -> BTreeMap<PathBuf, Option<String>> {
    let mut files = hashes(&scope.root);
    assert!(files.remove(Path::new(INDEX)).is_some());
    files
}

fn hydrate(dir: &Path, unplaced: bool) -> (projects::Project, Scope, jobs::Draft, String) {
    let (project, scope, geom, _) = job(dir, Mode::Composite, false, false, unplaced);
    let model = dir.join("placed.glb");
    fs::write(&model, planar_partition_source()).unwrap();
    approve_module(&scope, &geom.id, "Placed Wall", &model);
    if unplaced {
        let model = dir.join("unplaced.glb");
        fs::write(&model, readiness::textured_fixture(false)).unwrap();
        approve_module(&scope, &geom.id, "Unplaced Wall", &model);
    }
    let shown = jobs::set_stage(
        &scope.root,
        &scope.id,
        &live(&scope, &geom.id),
        Stage::Assembly,
    )
    .unwrap();
    let job = shown.id.clone();
    assert_eq!(validate(&scope, &job)["ready"], true);
    (project, scope, shown, job)
}

#[test]
fn native_assembly_placement_proposals_are_closed_checked_and_portable() {
    let t = tempfile::tempdir().unwrap();
    let (project, scope, original, job) = hydrate(t.path(), true);
    let accepted = job_get(&scope, &job);
    let rows = &accepted["workflow"]["instances"];
    let items = &accepted["workflow"]["items"];
    let mut changed = rows.clone();
    different(&mut changed[0]);
    let good = req(&scope, &job, Some(changed.clone()));

    let mut no_instances = good.clone();
    no_instances.as_object_mut().unwrap().remove("instances");
    refuse_proposal(&scope, no_instances, "each existing placement");
    let mut no_job_rev = good.clone();
    no_job_rev
        .as_object_mut()
        .unwrap()
        .remove("expectedJobRevision");
    refuse_proposal(
        &scope,
        no_job_rev,
        "both Assembly job and workflow revisions",
    );
    let mut only_evidence = rows.clone();
    only_evidence[0]["placementEvidence"] = json!("No transform change.");
    refuse_proposal(
        &scope,
        req(&scope, &job, Some(only_evidence)),
        "Only moved placements",
    );
    let other = tempfile::tempdir().unwrap();
    let (_, second, another, _) = super::job(other.path(), Mode::Composite, false, false, false);
    let other_rows = job_get(&second, &another.id)["workflow"]["instances"].clone();
    for (field, value, why) in [
        (
            "expectedRevision",
            json!(good["expectedRevision"].as_u64().unwrap() ^ 1),
            "revision is stale",
        ),
        (
            "expectedJobRevision",
            json!(good["expectedJobRevision"].as_u64().unwrap() ^ 1),
            "revision is stale",
        ),
        ("projectId", json!(second.id), "does not match this session"),
        ("id", json!(another.id), "not found"),
        (
            "items",
            json!([{"name":"Unrelated wall","route":"module"}]),
            "requires items:[]",
        ),
        (
            "assumptions",
            json!([]),
            "does not accept catalog assumptions",
        ),
        (
            "assumptions",
            J::Null,
            "does not accept catalog assumptions",
        ),
        ("instances", json!([]), "each existing placement"),
        ("instances", json!([changed[0]]), "each existing placement"),
        ("instances", rows.clone(), "transforms are unchanged"),
        (
            "destination",
            json!("/not-a-routing-option"),
            "Unknown argument",
        ),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        refuse_proposal(&scope, bad, why);
    }
    for (field, value, why) in [
        ("id", J::Null, "each existing placement"),
        ("id", json!(Uuid::nil()), "each existing placement"),
        ("id", rows[1]["id"].clone(), "each existing placement"),
        ("id", other_rows[0]["id"].clone(), "each existing placement"),
        ("masterItemId", items[1]["id"].clone(), "existing master ID"),
        (
            "name",
            json!("Placed Wall"),
            "Invalid catalog proposal arguments",
        ),
    ] {
        let mut bad = good.clone();
        bad["instances"][0][field] = value;
        refuse_proposal(&scope, bad, why);
    }
    for scale in [0., -1., 1e-100, 1e100] {
        let mut bad = good.clone();
        bad["instances"][0]["transform"]["scale"][1] = json!(scale);
        refuse_proposal(&scope, bad, "cannot be represented");
    }
    let mut bad = good.clone();
    bad["instances"][0]
        .as_object_mut()
        .unwrap()
        .remove("placementEvidence");
    refuse_proposal(&scope, bad, "missing placement evidence");

    let (_, props, prop_job, _) = super::job(
        &other.path().join("props"),
        Mode::PropSet,
        false,
        false,
        false,
    );
    jobs::set_stage(&props.root, &props.id, &prop_job, Stage::Assembly).unwrap();
    refuse_proposal(
        &props,
        req(&props, &prop_job.id, Some(changed.clone())),
        "only available for Composite",
    );

    let domain = no_index(&scope);
    let base = validate(&scope, &job)["dependencyFingerprint"].clone();
    let mut reversed = good.clone();
    reversed["instances"].as_array_mut().unwrap().reverse();
    let pending = call(&scope, SUBMIT, reversed, None);
    let proposal = &pending["workflow"]["placementProposal"];
    let key = id(&proposal["proposalId"]);
    assert_eq!(proposal["status"], "pending");
    assert_eq!(proposal["changedCount"], 1);
    assert_eq!(pending["workflow"]["catalogProposal"]["instances"], changed);
    assert_eq!(pending["workflow"]["instances"], *rows);
    assert_eq!(pending["workflow"]["items"], *items);
    assert_eq!(no_index(&scope), domain);
    let state = validate(&scope, &job);
    assert_eq!(
        state["placementProposal"]["proposalId"],
        proposal["proposalId"]
    );
    assert_eq!(state["placementProposal"]["inputsVerified"], true);
    assert_eq!(state["dependencyFingerprint"], base);
    assert_eq!(state["ready"], true);
    assert_eq!(state["canBuildScene"], false);
    assert_eq!(state["canExport"], false);
    refuse(&scope, args(&scope, &job), "Review the proposed placements");
    call(
        &scope,
        EXPORT,
        sheet_args(&scope, &job),
        Some("Review the proposed placements"),
    );
    refuse_proposal(&scope, good.clone(), "revision is stale");
    refuse_proposal(
        &scope,
        req(&scope, &job, Some(changed.clone())),
        "already pending",
    );
    assert_eq!(no_index(&scope), domain);

    let shown = live(&scope, &job);
    let index = scope.root.join(INDEX);
    let exact_state = fs::read(&index).unwrap();
    let mut wrong_state: J = serde_json::from_slice(&exact_state).unwrap();
    wrong_state["drafts"][0]["catalog"]["placement"]["id"] = json!(Uuid::nil());
    fs::write(&index, serde_json::to_vec(&wrong_state).unwrap()).unwrap();
    assert!(jobs::open_drafts(&scope.root, &scope.id).is_err());
    fs::write(&index, &exact_state).unwrap();
    assert!(
        jobs::set_stage(&scope.root, &scope.id, &shown, Stage::Geometry)
            .unwrap_err()
            .contains("Review or reject")
    );
    for (wrong, wrong_id) in [(&original, key), (&shown, Uuid::new_v4())] {
        assert!(
            corrections::review(&scope.root, &scope.id, wrong, wrong_id, Decision::Reject).is_err()
        );
    }
    assert_eq!(fs::read(&index).unwrap(), exact_state);

    let backups = t.path().join("backups");
    fs::create_dir(&backups).unwrap();
    let restored = projects::Library::at(t.path().join("restored"))
        .restore(&project.backup(&backups).unwrap())
        .unwrap();
    let restored = Scope {
        root: restored.root,
        id: restored.info.id,
    };
    assert_ne!(restored.id, scope.id);
    let portable = validate(&restored, &job);
    assert_eq!(portable["placementProposal"], state["placementProposal"]);
    assert_eq!(portable["dependencyFingerprint"], base);
    assert_eq!(job_get(&restored, &job)["workflow"]["instances"], *rows);

    let actual_model = scope.root.join(
        domain
            .keys()
            .find(|p| {
                p.starts_with(module_return::STORE) && p.extension().is_some_and(|s| s == "glb")
            })
            .unwrap(),
    );
    let raw = fs::read(&actual_model).unwrap();
    let mut corrupted = raw.clone();
    corrupted[16] ^= 1;
    fs::write(&actual_model, &corrupted).unwrap();
    let state = validate(&scope, &job);
    assert_eq!(state["placementProposal"]["inputsVerified"], false);
    let damage = hashes(&scope.root);
    assert!(corrections::review(&scope.root, &scope.id, &shown, key, Decision::Accept).is_err());
    assert_eq!(hashes(&scope.root), damage);
    assert_eq!(
        corrections::review(&scope.root, &scope.id, &shown, key, Decision::Reject)
            .unwrap()
            .stage,
        Stage::Assembly
    );
    assert_eq!(job_get(&scope, &job)["workflow"]["instances"], *rows);
    fs::write(&actual_model, raw).unwrap();
    assert_eq!(no_index(&scope), domain);
    assert_eq!(validate(&scope, &job)["dependencyFingerprint"], base);
    assert!(validate(&scope, &job)["placementProposal"].is_null());

    let staged = call(
        &scope,
        SUBMIT,
        req(&scope, &job, Some(changed.clone())),
        None,
    );
    let new_key = id(&staged["workflow"]["placementProposal"]["proposalId"]);
    assert_ne!(key, new_key);
    let fresh = live(&scope, &job);
    let before = hashes(&scope.root);
    assert!(corrections::review(&scope.root, &scope.id, &fresh, key, Decision::Reject).is_err());
    assert_eq!(hashes(&scope.root), before);
    corrections::review(&scope.root, &scope.id, &fresh, new_key, Decision::Accept).unwrap();
    let final_state = job_get(&scope, &job);
    assert_eq!(final_state["workflow"]["instances"], changed);
    assert_eq!(final_state["workflow"]["instances"][1], rows[1]);
    assert_eq!(final_state["workflow"]["items"], *items);
    assert_eq!(final_state["job"]["stage"], "assembly");
    assert_ne!(validate(&scope, &job)["dependencyFingerprint"], base);
    assert_eq!(no_index(&scope), domain);
    assert!(!scope.root.join(STORE).exists());
}

#[test]
fn native_assembly_placement_submissions_do_not_change_composition_optional_fields() {
    let t = tempfile::tempdir().unwrap();
    let (_, scope, geom, _) = job(t.path(), Mode::Composite, false, false, false);
    let images = jobs::set_stage(&scope.root, &scope.id, &geom, Stage::Images).unwrap();
    let shown = jobs::set_stage(&scope.root, &scope.id, &images, Stage::Composition).unwrap();
    let base = job_get(&scope, &shown.id);
    for (rows, expected) in [
        (None, base["workflow"]["instances"].clone()),
        (Some(json!([])), json!([])),
    ] {
        let mut input = req(&scope, &shown.id, rows);
        input.as_object_mut().unwrap().remove("expectedJobRevision");
        input["assumptions"] = J::Null;
        let result = call(&scope, SUBMIT, input, None);
        assert_eq!(result["workflow"]["catalogProposal"]["instances"], expected);
        assert_eq!(
            result["workflow"]["instances"],
            base["workflow"]["instances"]
        );
        assert!(result["workflow"]["placementProposal"].is_null());
        jobs::catalog::review(
            &scope.root,
            &scope.id,
            &live(&scope, &shown.id),
            Decision::Reject,
        )
        .unwrap();
    }
}

#[test]
#[ignore = "uses actual Blender 5.3 for original and rebuilt scene/delivery, never for placement decisions"]
fn native_assembly_placement_review_keeps_old_scene_and_export_and_builds_only_exact_new_trs() {
    use glam::{EulerRot, Mat4, Vec3};
    let t = tempfile::tempdir().unwrap();
    let (_, scope, _, job) = hydrate(t.path(), false);
    let a = call(&scope, RUN, args(&scope, &job), None);
    let old_scene = a["candidateId"].clone();
    let old_glb = file(&scope, &a["outputs"][1]);
    let d = live(&scope, &job);
    let a_key = validate_shown(&scope.root, &scope.id, &d)
        .unwrap()
        .pending_scene
        .unwrap()
        .key
        .unwrap();
    preview_scene(&scope.root, &scope.id, &d, &a_key).unwrap();
    review_scene(&scope.root, &scope.id, &d, &a_key, Decision::Accept).unwrap();
    let b = call(&scope, RUN, args(&scope, &job), None);
    let export = call(&scope, EXPORT, sheet_args(&scope, &job), None);
    let operation = id(&export["operationId"]);
    let frozen = no_index(&scope);
    let base = job_get(&scope, &job);
    let initial = &base["workflow"]["instances"];
    let mut changed = initial.clone();
    different(&mut changed[0]);
    let make = || {
        let reply = call(
            &scope,
            SUBMIT,
            req(&scope, &job, Some(changed.clone())),
            None,
        );
        (
            live(&scope, &job),
            id(&reply["workflow"]["placementProposal"]["proposalId"]),
        )
    };
    let (p, first) = make();
    let waiting = validate_shown(&scope.root, &scope.id, &p).unwrap();
    assert!(!waiting.can_build_scene && !waiting.can_export);
    let replacement = waiting.pending_scene.unwrap();
    let b_key = replacement.key.unwrap();
    assert!(b_key.pending() && !b_key.can_decide());
    assert_eq!(json!(replacement.candidate_id), b["candidateId"]);
    assert_eq!(
        json!(waiting.accepted_scene.unwrap().candidate_id),
        old_scene
    );
    assert_eq!(
        preview_scene(&scope.root, &scope.id, &p, &b_key)
            .unwrap()
            .1
            .triangles,
        b["triangleCount"].as_u64().unwrap() as usize
    );
    assert!(review_scene(&scope.root, &scope.id, &p, &b_key, Decision::Reject).is_err());
    assert!(
        matches!(delivery::desktop_latest(&scope.root, &scope.id, &p).unwrap(), delivery::Latest::Current(v) if v.operation_id == operation)
    );
    delivery::desktop_open(&scope.root, &scope.id, &p, operation)
        .unwrap()
        .path_for_dispatch(&scope.root, &scope.id, &p)
        .unwrap();
    let rejected =
        corrections::review(&scope.root, &scope.id, &p, first, Decision::Reject).unwrap();
    assert!(
        validate_shown(&scope.root, &scope.id, &rejected)
            .unwrap()
            .can_export
    );
    assert_eq!(no_index(&scope), frozen);
    let (p, second) = make();
    assert_ne!(first, second);
    let handled =
        corrections::review(&scope.root, &scope.id, &p, second, Decision::Accept).unwrap();
    let stale = validate(&scope, &job);
    assert_eq!(stale["pendingScene"]["status"], "stale");
    assert_eq!(stale["acceptedScene"]["status"], "stale");
    assert_eq!(stale["canBuildScene"], true);
    assert_eq!(stale["canExport"], false);
    assert_eq!(
        job_get(&scope, &job)["workflow"]["sceneCandidates"],
        base["workflow"]["sceneCandidates"]
    );
    assert!(matches!(
        delivery::desktop_latest(&scope.root, &scope.id, &handled).unwrap(),
        delivery::Latest::Stale
    ));
    assert!(delivery::desktop_open(&scope.root, &scope.id, &handled, operation).is_err());
    assert_eq!(no_index(&scope), frozen);

    let c = call(&scope, RUN, args(&scope, &job), None);
    let new_glb = file(&scope, &c["outputs"][1]);
    assert_ne!(c["candidateId"], b["candidateId"]);
    assert_eq!(c["status"], "pending");
    assert_eq!(c["instanceCount"], 2);
    assert_eq!(a["triangleCount"], c["triangleCount"]);
    assert_eq!(a["meshCount"], c["meshCount"]);
    assert_eq!(
        job_get(&scope, &job)["workflow"]["sceneAcceptedCandidateId"],
        old_scene
    );
    let matrices = |p: &Path| {
        let bytes = fs::read(p).unwrap();
        let gltf = gltf::Gltf::from_slice(&bytes).unwrap();
        let wire = gltf::binary::Glb::from_slice(&bytes).unwrap();
        let labels: J = serde_json::from_slice(&wire.json).unwrap();
        let mut result = BTreeMap::<String, Vec<Mat4>>::new();
        for node in gltf.nodes().filter(|n| n.mesh().is_some()) {
            let name = labels["nodes"][node.index()]["extras"]["asset_instance_id"]
                .as_str().unwrap().to_owned();
            result
                .entry(name)
                .or_default()
                .push(Mat4::from_cols_array_2d(&node.transform().matrix()));
        }
        result
    };
    let (before, after) = (matrices(&old_glb), matrices(&new_glb));
    let affine = |row: &J| {
        let xyz = |field: &str| {
            Vec3::from_array(std::array::from_fn(|i| {
                row["transform"][field][i].as_f64().unwrap() as f32
            }))
        };
        let [x, y, z] = xyz("rotation").to_array();
        Mat4::from_translation(xyz("position"))
            * Mat4::from_euler(EulerRot::ZYX, z, y, x)
            * Mat4::from_scale(xyz("scale"))
    };
    let y_up = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let delta = y_up * affine(&changed[0]) * affine(&initial[0]).inverse() * y_up.inverse();
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    for (index, transform) in [(0, delta), (1, Mat4::IDENTITY)] {
        let instance = initial[index]["id"].as_str().unwrap();
        assert_eq!(before[instance].len(), after[instance].len());
        for old in &before[instance] {
            let expected = transform * *old;
            assert!(
                after[instance]
                    .iter()
                    .any(|new| new.abs_diff_eq(expected, 5e-5)),
                "{instance}: expected {expected:?} in {:?}",
                after[instance]
            );
        }
    }
    let stored = no_index(&scope);
    assert!(
        frozen
            .iter()
            .all(|(path, sha)| stored.get(path) == Some(sha))
    );
    let p = live(&scope, &job);
    let key = validate_shown(&scope.root, &scope.id, &p)
        .unwrap()
        .pending_scene
        .unwrap()
        .key
        .unwrap();
    assert_eq!(json!(key.id), c["candidateId"]);
    preview_scene(&scope.root, &scope.id, &p, &key).unwrap();
    review_scene(&scope.root, &scope.id, &p, &key, Decision::Accept).unwrap();
    assert_eq!(
        job_get(&scope, &job)["workflow"]["sceneAcceptedCandidateId"],
        c["candidateId"]
    );
    assert_eq!(validate(&scope, &job)["canExport"], true);
    assert_eq!(no_index(&scope), stored);
}
