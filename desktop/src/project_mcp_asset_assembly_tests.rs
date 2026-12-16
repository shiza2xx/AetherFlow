use super::{
    material_return_tests as material,
    texture_handoff_tests::{live, produce, select},
    *,
};
use crate::asset_studio_jobs::{ImageMode, Mode, Stage, assembly::STORE};
use shared_sheet::{material_review_rows, preview_prop_material, review_prop_material};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const VALIDATE: &str = "asset_job_validate";

#[path = "project_mcp_asset_delivery_tests.rs"]
mod delivery_tests;
#[path = "project_mcp_asset_foliage_tests.rs"]
mod foliage_tests;
#[path = "project_mcp_assembly_placement_tests.rs"]
mod placement_tests;

fn validate(scope: &Scope, job: &str) -> J {
    call(
        scope,
        VALIDATE,
        json!({"projectId":scope.id,"id":job}),
        None,
    )
}

fn args(scope: &Scope, job: &str) -> J {
    let mut args = sheet_args(scope, job);
    args["mode"] = json!("assemble");
    args
}

fn placement(master: Uuid, offset: f64) -> J {
    json!({"id":Uuid::new_v4(),"masterItemId":master,"transform":{
        "position":[offset,-0.5,1],"rotation":[0.25,0.1,std::f64::consts::FRAC_PI_2],"scale":[0.5,1.75,2]
    }})
}

fn catalog(scope: &Scope, compose: &jobs::Draft, items: Vec<J>, placements: Vec<J>) -> jobs::Draft {
    let mut req = sheet_args(scope, &compose.id);
    req["items"] = json!(items);
    req["instances"] = json!(placements);
    call(scope, "asset_job_catalog_submit", req, None);
    let chosen = live(scope, &compose.id);
    jobs::catalog::review(&scope.root, &scope.id, &chosen, Decision::Accept).unwrap()
}

fn job(
    base: &Path,
    mode: Mode,
    foliage: bool,
    shared: bool,
    unplaced: bool,
) -> (projects::Project, Scope, jobs::Draft, Vec<J>) {
    job_with_placed_foliage(base, mode, foliage, shared, unplaced, false)
}

fn job_with_placed_foliage(
    base: &Path,
    mode: Mode,
    foliage: bool,
    shared: bool,
    unplaced: bool,
    place_foliage: bool,
) -> (projects::Project, Scope, jobs::Draft, Vec<J>) {
    let project = projects::Library::at(base.join("app"))
        .create("Exact Composite Assembly QA")
        .unwrap();
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let image = base.join("source.png");
    image::RgbaImage::from_pixel(36, 35, image::Rgba([109, 160, 44, 255]))
        .save(&image)
        .unwrap();
    let new = jobs::create_with_local_source(
        &scope.root,
        &scope.id,
        "Synthetic composite".into(),
        "Test exact placement and source custody".into(),
        mode,
        ImageMode::Manual,
        &image,
    )
    .unwrap();
    let composition = jobs::set_stage(&scope.root, &scope.id, &new, Stage::Composition).unwrap();
    let module = Uuid::new_v4();
    let prop = Uuid::new_v4();
    let mut roster =
        vec![json!({"id":module,"name":"Placed Wall","route":"module","views":["front"]})];
    if shared {
        roster.push(json!({"id":prop,"name":"One Prop","route":"shared-prop","views":["front"]}));
    }
    if unplaced {
        roster.push(
            json!({"id":Uuid::new_v4(),"name":"Unplaced Wall","route":"module","views":["front"]}),
        );
    }
    let fern = Uuid::new_v4();
    if foliage {
        roster.push(json!({"id":fern,"name":"Unplaced Fern","route":"foliage"}));
    }
    let mut placements = if mode == Mode::Composite {
        vec![placement(module, -3.0), placement(module, 0.0)]
    } else {
        Vec::new()
    };
    if shared && mode == Mode::Composite {
        placements.push(placement(prop, 5.0));
    }
    if foliage && place_foliage && mode == Mode::Composite {
        placements.push(placement(fern, 1.5));
        placements.push(placement(fern, 4.5));
    }
    let compose = catalog(&scope, &composition, roster, placements.clone());
    let mut images = jobs::set_stage(&scope.root, &scope.id, &compose, Stage::Images).unwrap();
    if shared {
        return (
            project,
            scope.clone(),
            readiness::finish_shared_geometry(&scope.root, &scope.id, images, &image),
            placements,
        );
    }
    for master in readiness::check(&scope.root, &scope.id, &images).unwrap() {
        for role in master.roles {
            images = readiness::import_fixture_color(
                &scope.root,
                &scope.id,
                &images,
                &master.name,
                &role.role,
                &image,
                true,
            );
        }
    }
    let g = jobs::set_stage(&scope.root, &scope.id, &images, Stage::Geometry).unwrap();
    (project, scope, g, placements)
}

fn approve_module(scope: &Scope, job: &str, name: &str, source: &Path) {
    let draft = live(scope, job);
    photo_export::export(&scope.root, &scope.id, &draft).unwrap();
    let row = module_return::rows(&scope.root, &scope.id, &draft)
        .unwrap()
        .into_iter()
        .find(|r| r.name == name)
        .unwrap();
    let (pending, _) = module_return::import(
        &scope.root,
        &scope.id,
        &draft,
        &row.binding.unwrap(),
        source,
    )
    .unwrap();
    let key = module_return::rows(&scope.root, &scope.id, &pending)
        .unwrap()
        .into_iter()
        .find(|r| r.name == name)
        .unwrap()
        .review
        .unwrap();
    module_return::preview(&scope.root, &scope.id, &pending, &key).unwrap();
    module_return::review_pending(&scope.root, &scope.id, &pending, &key, Decision::Accept)
        .unwrap();
}

fn file(scope: &Scope, entry: &J) -> PathBuf {
    let path = Path::new(entry["relativePath"].as_str().unwrap());
    assert!(path.starts_with(STORE) && path.is_relative() && path.components().count() == 4);
    let value = scope.root.join(path);
    let data = fs::read(&value).unwrap();
    assert_eq!(entry["bytes"], data.len());
    assert_eq!(entry["sha256"], format!("{:x}", Sha256::digest(data)));
    value
}

#[test]
fn native_assembly_readiness_is_read_only_and_prop_sets_do_not_make_scenes() {
    let t = tempfile::tempdir().unwrap();
    let (_, scope, draft, _) = job(t.path(), Mode::Composite, true, false, true);
    let head = args(&scope, &draft.id);
    refuse(&scope, head, "Open Assembly");
    assert!(jobs::set_stage(&scope.root, &scope.id, &draft, Stage::Composition).is_err());
    let assembly = jobs::set_stage(&scope.root, &scope.id, &draft, Stage::Assembly).unwrap();
    let before = hashes(&scope.root);
    let state = validate(&scope, &draft.id);
    assert_eq!(state["stage"], "assembly");
    assert_eq!(state["placementCount"], 2);
    assert_eq!(state["ready"], false);
    assert_eq!(state["canBuildScene"], false);
    assert_eq!(state["masters"].as_array().unwrap().len(), 3);
    assert!(
        state["masters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "Unplaced Fern"
                && m["issues"][0] == "Accept both the current foliage atlas and its cards in Geometry.")
    );
    assert_eq!(hashes(&scope.root), before);
    let fields = args(&scope, &assembly.id);
    for (name, value, error) in [
        (
            "expectedRevision",
            json!(fields["expectedRevision"].as_u64().unwrap() ^ 1),
            "changed",
        ),
        ("id", json!("asset-studio-job-AAAABBBBCCCC"), "not found"),
        ("projectId", json!("foreign"), "does not match this session"),
        ("sharedSourceId", json!(Uuid::new_v4()), "only the exact"),
        (
            "path",
            json!("/private/fixture-directory/try.glb"),
            "Unknown argument",
        ),
    ] {
        let mut req = fields.clone();
        req[name] = value;
        refuse(&scope, req, error);
    }
    let mixed = json!({"projectId":scope.id,"id":draft.id,"assetId":"asset-AAAAAA"});
    call(&scope, VALIDATE, mixed, Some("manual Prop assetId"));
    let back = jobs::set_stage(&scope.root, &scope.id, &assembly, Stage::Geometry).unwrap();
    assert_eq!(back, draft);
    assert!(!scope.root.join(STORE).exists());

    let other = tempfile::tempdir().unwrap();
    let (_, props, draft, _) = job(other.path(), Mode::PropSet, false, false, false);
    let glb = other.path().join("Module.glb");
    fs::write(&glb, planar_partition_source()).unwrap();
    approve_module(&props, &draft.id, "Placed Wall", &glb);
    let d = live(&props, &draft.id);
    jobs::set_stage(&props.root, &props.id, &d, Stage::Assembly).unwrap();
    let value = validate(&props, &d.id);
    assert_eq!(value["ready"], true);
    assert_eq!(value["placementCount"], 0);
    assert_eq!(value["canBuildScene"], false);
    refuse(&props, args(&props, &d.id), "independent models");
    assert!(!props.root.join(STORE).exists());
}

#[test]
#[ignore = "uses stock Blender 5.3 for the whole shared-prop seed, verification and Composite Assembly"]
fn native_assembly_real_blender_pins_all_masters_places_exact_glb_and_restores() {
    let t = tempfile::tempdir().unwrap();
    let (project, scope, draft, placements) = job(t.path(), Mode::Composite, false, true, true);
    let job = &draft.id;
    let module = t.path().join("Animated-name-not-a-rig.glb");
    fs::write(&module, planar_partition_source()).unwrap();
    approve_module(&scope, job, "Placed Wall", &module);
    approve_module(&scope, job, "Unplaced Wall", &module);
    let prop = job_get(&scope, job)["workflow"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "One Prop")
        .unwrap()["id"]
        .clone();
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let separated = produce(&scope, job, &prop, &prop, 2.0);
    select(&scope, job, &prop, &separated, Decision::Accept);
    let raw = readiness::textured_fixture(false);
    let registration = material::register(&scope, job, &prop, "full.glb", &raw);
    let registered = call(&scope, "asset_job_model_import", registration, None);
    let registered_id = &registered["source"]["id"];
    let response = call(
        &scope,
        "asset_job_return_submit",
        material::submit(&scope, job, registered_id, &prop),
        None,
    );
    let g = live(&scope, job);
    let blocked = validate(&scope, job);
    assert_eq!(blocked["ready"], false);
    assert!(blocked["masters"].as_array().unwrap().iter().any(|m| {
        m["itemId"] == prop
            && m["issues"][0]
                .as_str()
                .unwrap()
                .contains("pending textured")
    }));
    let key = material_review_rows(&scope.root, &scope.id, &g)
        .unwrap()
        .into_iter()
        .find_map(|r| r.pending)
        .unwrap();
    assert_eq!(json!(key.id), response["candidateIds"][0]);
    preview_prop_material(&scope.root, &scope.id, &g, &key).unwrap();
    let d = review_prop_material(&scope.root, &scope.id, &g, &key, Decision::Accept).unwrap();
    let d = jobs::set_stage(&scope.root, &scope.id, &d, Stage::Assembly).unwrap();
    let before = hashes(&scope.root);
    let checked = validate(&scope, job);
    assert_eq!(checked["ready"], true, "{checked}");
    assert_eq!(checked["canBuildScene"], true);
    assert_eq!(
        checked["masters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["ready"] == true)
            .count(),
        3
    );
    assert_eq!(
        checked["masters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["itemId"] == prop)
            .unwrap()["sha256"],
        format!("{:x}", Sha256::digest(&raw))
    );
    assert_eq!(hashes(&scope.root), before);
    let result = call(&scope, RUN, args(&scope, job), None);
    assert_eq!(result["status"], "pending");
    assert_eq!(result["instanceCount"], 3);
    assert_eq!(result["meshCount"], 5);
    assert_eq!(result["triangleCount"], 7);
    let model = file(&scope, &result["outputs"][1]);
    let blender = file(&scope, &result["outputs"][0]);
    let receipt = file(&scope, &result["receipt"]);
    assert_eq!(fs::read_dir(model.parent().unwrap()).unwrap().count(), 3);
    assert!(
        fs::read(&blender).unwrap().starts_with(b"BLENDER")
            || fs::read(&blender)
                .unwrap()
                .starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
    );
    let evidence: J = projects::read_json(&receipt).unwrap();
    assert_eq!(
        evidence["authority"]["masters"].as_array().unwrap().len(),
        3
    );
    let raw_model = fs::read(&model).unwrap();
    let doc: J =
        serde_json::from_slice(&gltf::binary::Glb::from_slice(&raw_model).unwrap().json).unwrap();
    let counts = doc["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["mesh"].is_number())
        .fold(BTreeMap::<String, usize>::new(), |mut map, node| {
            *map.entry(
                node["extras"]["asset_instance_id"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
            .or_default() += 1;
            map
        });
    assert_eq!(
        counts.keys().cloned().collect::<BTreeSet<_>>(),
        placements
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    );
    assert_eq!(counts[placements[0]["id"].as_str().unwrap()], 2);
    assert_eq!(counts[placements[1]["id"].as_str().unwrap()], 2);
    assert_eq!(counts[placements[2]["id"].as_str().unwrap()], 1);
    assert_eq!(validate(&scope, job)["sceneStatus"], "pending");
    assert_eq!(job_get(&scope, job)["job"]["stage"], "assembly");
    refuse(&scope, args(&scope, job), "already pending");
    let latest = live(&scope, job);
    assert_ne!(d, latest);
    let backups = t.path().join("bk");
    fs::create_dir(&backups).unwrap();
    let archive = project.backup(&backups).unwrap();
    let restored = projects::Library::at(t.path().join("second"))
        .restore(&archive)
        .unwrap();
    let s2 = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(s2.id, scope.id);
    let check = validate(&s2, job);
    assert_eq!(check["sceneStatus"], "pending");
    assert_eq!(check["sceneCandidate"], result["candidateId"]);
    assert_eq!(
        check["dependencyFingerprint"],
        result["dependencyFingerprint"]
    );
    assert_eq!(
        fs::read(s2.root.join(model.strip_prefix(&scope.root).unwrap())).unwrap(),
        raw_model
    );
    let mut corrupt = raw_model.clone();
    corrupt[10] ^= 1;
    fs::write(&model, &corrupt).unwrap();
    assert_eq!(validate(&scope, job)["sceneStatus"], "unverified");
    assert!(project.backup(&backups).is_err());
    fs::write(&model, &raw_model).unwrap();

    let changed = |mut rows: Vec<J>, really_changes: bool| {
        let mut d = live(&scope, job);
        for stage in [Stage::Geometry, Stage::Images, Stage::Composition] {
            d = jobs::set_stage(&scope.root, &scope.id, &d, stage).unwrap();
        }
        rows.reverse();
        rows[0]["placementConfidence"] = json!("inferred");
        rows[0]["placementEvidence"] = json!("A preserved test annotation.");
        if really_changes {
            rows[0]["transform"]["position"][0] = json!(9.5);
        }
        d = catalog(&scope, &d, Vec::new(), rows);
        for stage in [Stage::Images, Stage::Geometry, Stage::Assembly] {
            d = jobs::set_stage(&scope.root, &scope.id, &d, stage).unwrap();
        }
        validate(&scope, job)
    };
    assert_eq!(changed(placements.clone(), false)["sceneStatus"], "pending");
    let moved = changed(placements, true);
    assert_eq!(moved["sceneStatus"], "stale", "{moved}");
    assert_ne!(
        moved["dependencyFingerprint"],
        result["dependencyFingerprint"]
    );
    assert_eq!(fs::read(model).unwrap(), raw_model);
}

#[test]
#[ignore = "uses stock Blender 5.3 to build genuine Assembly history, never to review it"]
fn native_assembly_scene_review_keeps_exact_active_retries_and_protected_custody() {
    use crate::asset_studio_jobs::assembly::{
        SceneReviewKey, preview_scene, review_scene, validate_shown,
    };
    let t = tempfile::tempdir().unwrap();
    let (project, scope, draft, _) = job(t.path(), Mode::Composite, false, false, false);
    let job = &draft.id;
    let source = t.path().join("native-source.glb");
    fs::write(&source, planar_partition_source()).unwrap();
    approve_module(&scope, job, "Placed Wall", &source);
    let d = live(&scope, job);
    jobs::set_stage(&scope.root, &scope.id, &d, Stage::Assembly).unwrap();
    let build = || call(&scope, RUN, args(&scope, job), None);
    let dto = || validate(&scope, job);
    let pending = |d: &jobs::Draft| -> SceneReviewKey {
        validate_shown(&scope.root, &scope.id, d)
            .unwrap()
            .pending_scene
            .unwrap()
            .key
            .unwrap()
    };
    let active = |d: &jobs::Draft| -> SceneReviewKey {
        validate_shown(&scope.root, &scope.id, d)
            .unwrap()
            .accepted_scene
            .unwrap()
            .key
            .unwrap()
    };
    let decide = |d: &jobs::Draft, key: &SceneReviewKey, status| {
        let before = hashes(&scope.root);
        let saved = review_scene(&scope.root, &scope.id, d, key, status).unwrap();
        let after = hashes(&scope.root);
        assert_eq!(before.len(), after.len());
        assert_eq!(
            before
                .iter()
                .filter(|(p, value)| after.get(*p) != Some(*value))
                .map(|(p, _)| p.as_path())
                .collect::<Vec<_>>(),
            vec![Path::new(jobs::INDEX)]
        );
        assert_eq!(saved.stage, Stage::Assembly);
        saved
    };
    let refusal = |d: &jobs::Draft, key: &SceneReviewKey, how: Decision| {
        let before = hashes(&scope.root);
        assert!(review_scene(&scope.root, &scope.id, d, key, how).is_err());
        assert_eq!(hashes(&scope.root), before);
    };

    let a = build();
    let first = live(&scope, job);
    let ka = pending(&first);
    assert_eq!(dto()["pendingScene"]["candidateId"], json!(ka.id));
    assert_eq!(dto()["acceptedScene"], J::Null);
    let clean = hashes(&scope.root);
    let shown = preview_scene(&scope.root, &scope.id, &first, &ka)
        .unwrap()
        .1;
    assert_eq!((shown.triangles, shown.nodes.len()), (6, 4));
    assert_eq!(
        *shown.bytes,
        fs::read(file(&scope, &a["outputs"][1])).unwrap()
    );
    assert_eq!(hashes(&scope.root), clean);
    for attachment in [&a["outputs"][0], &a["outputs"][1], &a["receipt"]] {
        let p = file(&scope, attachment);
        let raw = fs::read(&p).unwrap();
        let mut damaged = raw.clone();
        damaged[12] ^= 1;
        fs::write(&p, &damaged).unwrap();
        assert!(preview_scene(&scope.root, &scope.id, &first, &ka).is_err());
        refusal(&first, &ka, Decision::Accept);
        refusal(&first, &ka, Decision::Reject);
        assert_eq!(dto()["pendingScene"]["status"], "unverified");
        assert_eq!(dto()["canBuildScene"], false);
        fs::write(&p, raw).unwrap();
    }
    let item_dir = fs::read_dir(scope.root.join(module_return::STORE).join(job))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let authoritative = fs::read_dir(item_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let raw = fs::read(&authoritative).unwrap();
    let mut damaged = raw.clone();
    damaged[12] ^= 1;
    fs::write(&authoritative, &damaged).unwrap();
    assert!(preview_scene(&scope.root, &scope.id, &first, &ka).is_err());
    refusal(&first, &ka, Decision::Reject);
    assert_eq!(dto()["pendingScene"]["status"], "stale");
    fs::write(&authoritative, raw).unwrap();

    let back = jobs::set_stage(&scope.root, &scope.id, &first, Stage::Geometry).unwrap();
    refusal(&first, &ka, Decision::Accept);
    let first = jobs::set_stage(&scope.root, &scope.id, &back, Stage::Assembly).unwrap();
    decide(&first, &pending(&first), Decision::Reject);
    assert_eq!(dto()["sceneStatus"], "rejected");
    assert_eq!(dto()["canBuildScene"], true);

    let b = build();
    assert_ne!(a["candidateId"], b["candidateId"]);
    assert_ne!(a["operationId"], b["operationId"]);
    assert_eq!(a["dependencyFingerprint"], b["dependencyFingerprint"]);
    let d = live(&scope, job);
    let kb = pending(&d);
    let old = decide(&d, &kb, Decision::Accept);
    assert_eq!(dto()["sceneStatus"], "accepted");
    assert_eq!(dto()["canBuildScene"], true);
    let key = active(&old);
    assert!(!key.pending());
    assert!(preview_scene(&scope.root, &scope.id, &old, &key).is_ok());
    refusal(&old, &key, Decision::Reject);
    refusal(&old, &kb, Decision::Accept);

    let c = build();
    let d = live(&scope, job);
    let kc = pending(&d);
    let slots = dto();
    assert_eq!(slots["pendingScene"]["candidateId"], c["candidateId"]);
    assert_eq!(slots["acceptedScene"]["candidateId"], b["candidateId"]);
    assert_eq!(slots["sceneCandidate"], c["candidateId"]);
    assert_eq!(
        job_get(&scope, job)["workflow"]["sceneAcceptedCandidateId"],
        b["candidateId"]
    );
    refuse(&scope, args(&scope, job), "already pending");
    let p = file(&scope, &c["outputs"][0]);
    let raw = fs::read(&p).unwrap();
    let mut damaged = raw.clone();
    damaged[14] ^= 1;
    fs::write(&p, &damaged).unwrap();
    let slots = dto();
    assert_eq!(slots["sceneStatus"], "unverified");
    assert_eq!(slots["pendingScene"]["candidateId"], c["candidateId"]);
    assert_eq!(slots["pendingScene"]["status"], "unverified");
    assert_eq!(slots["acceptedScene"]["candidateId"], b["candidateId"]);
    assert_eq!(slots["acceptedScene"]["status"], "accepted");
    assert_eq!(slots["canBuildScene"], false);
    assert!(preview_scene(&scope.root, &scope.id, &d, &active(&d)).is_ok());
    refusal(&d, &kc, Decision::Reject);
    fs::write(p, raw).unwrap();
    decide(&d, &kc, Decision::Reject);
    assert_eq!(dto()["acceptedScene"]["candidateId"], b["candidateId"]);

    let replacement = build();
    assert_ne!(replacement["candidateId"], c["candidateId"]);
    assert_eq!(dto()["acceptedScene"]["status"], "accepted");
    let d = live(&scope, job);
    let key = pending(&d);
    assert!(preview_scene(&scope.root, &scope.id, &d, &key).is_ok());
    let final_draft = decide(&d, &key, Decision::Accept);
    assert_eq!(
        dto()["acceptedScene"]["candidateId"],
        replacement["candidateId"]
    );
    let history = job_get(&scope, job)["workflow"]["sceneCandidates"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        history
            .iter()
            .map(|r| r["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["rejected", "accepted", "rejected", "accepted"]
    );
    assert!(history.iter().all(|r| {
        r["review"]["reviewedBy"] == "human"
            && r["review"]["reviewedAtUnixMs"]
                .as_u64()
                .is_some_and(|i| i > 0)
    }));
    assert_eq!(history.iter().filter(|r| r["active"] == true).count(), 1);
    assert_eq!(history[1]["active"], J::Null);
    assert_eq!(history[1]["id"], b["candidateId"]);
    let tool_list = rpc(&scope, "tools/list", json!({}));
    assert!(
        !tool_list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"].as_str().unwrap().contains("scene_review"))
    );
    let mut malformed = args(&scope, job);
    malformed["decision"] = json!("accept");
    refuse(&scope, malformed, "Unknown argument");
    let backup = t.path().join("backup");
    fs::create_dir(&backup).unwrap();
    let destination = project.backup(&backup).unwrap();
    let restored = projects::Library::at(t.path().join("restore"))
        .restore(&destination)
        .unwrap();
    let other = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_eq!(
        validate(&other, job)["acceptedScene"]["candidateId"],
        replacement["candidateId"]
    );
    assert_eq!(
        job_get(&other, job)["workflow"]["sceneCandidates"],
        json!(history)
    );
    let d = live(&other, job);
    let before = hashes(&other.root);
    assert!(preview_scene(&other.root, &other.id, &d, &active(&final_draft)).is_err());
    let k = validate_shown(&other.root, &other.id, &d)
        .unwrap()
        .accepted_scene
        .unwrap()
        .key
        .unwrap();
    assert!(preview_scene(&other.root, &other.id, &d, &k).is_ok());
    assert_eq!(hashes(&other.root), before);
    for scene in [&a, &b, &c, &replacement] {
        for entry in [
            &scene["outputs"][0],
            &scene["outputs"][1],
            &scene["receipt"],
        ] {
            file(&scope, entry);
            file(&other, entry);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires stock Blender 5.3 and Linux file events to check late scene-digest verification"]
fn native_assembly_scene_review_refuses_a_blend_changed_during_live_master_verification() {
    use crate::asset_studio_jobs::assembly::{preview_scene, review_scene, validate_shown};
    use std::{
        io::{Seek, SeekFrom, Write},
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::ffi::OsStrExt,
        },
    };
    let t = tempfile::tempdir().unwrap();
    let (_, scope, draft, _) = job(t.path(), Mode::Composite, false, false, false);
    let job = &draft.id;
    let raw = planar_partition_source();
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    // Legitimate unused buffer capacity gives the independent file-event
    // observer a real hash window without sleeper/hooks in production.
    let mut bin = glb.bin.take().unwrap().into_owned();
    bin.resize(64 * 1024 * 1024, 0);
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    glb.bin = Some(bin.into());
    let source = t.path().join("large-valid-source.glb");
    fs::write(&source, glb.to_vec().unwrap()).unwrap();
    drop(glb);
    approve_module(&scope, job, "Placed Wall", &source);
    let draft =
        jobs::set_stage(&scope.root, &scope.id, &live(&scope, job), Stage::Assembly).unwrap();
    let built = call(&scope, RUN, args(&scope, job), None);
    let fresh = live(&scope, job);
    assert_ne!(draft, fresh);
    let key = validate_shown(&scope.root, &scope.id, &fresh)
        .unwrap()
        .pending_scene
        .unwrap()
        .key
        .unwrap();
    assert!(preview_scene(&scope.root, &scope.id, &fresh, &key).is_ok());
    let blend = file(&scope, &built["outputs"][0]);
    let pristine = fs::read(&blend).unwrap();
    let the_only_change = pristine[17] ^ 1;
    let mut writable = fs::OpenOptions::new().write(true).open(&blend).unwrap();
    let dir = fs::read_dir(scope.root.join(module_return::STORE).join(job))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let master = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    let watched = std::ffi::CString::new(master.as_os_str().as_bytes()).unwrap();
    // SAFETY: the Linux watch is read-only, attached to this test-owned file;
    // take ownership of the valid descriptor exactly once.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    assert!(fd >= 0);
    let watch = unsafe { OwnedFd::from_raw_fd(fd) };
    assert!(
        unsafe { libc::inotify_add_watch(watch.as_raw_fd(), watched.as_ptr(), libc::IN_OPEN) } >= 0
    );
    let before = hashes(&scope.root);
    // The reference hash above opened the watched source. Drain that event
    // before arming the worker to observe the review's own authoritative open.
    let mut events = [0u8; 128];
    assert!(unsafe { libc::read(watch.as_raw_fd(), events.as_mut_ptr().cast(), events.len()) } > 0);
    let result = std::thread::scope(|threads| {
        let changer = threads.spawn(move || {
            let mut poll = libc::pollfd {
                fd: watch.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            assert_eq!(
                unsafe { libc::poll(&mut poll, 1, 10_000) },
                1,
                "review never opened the current accepted master"
            );
            let mut data = [0u8; 128];
            let n = unsafe { libc::read(watch.as_raw_fd(), data.as_mut_ptr().cast(), data.len()) };
            assert!(
                n >= 16 && u32::from_ne_bytes(data[4..8].try_into().unwrap()) & libc::IN_OPEN != 0
            );
            writable.seek(SeekFrom::Start(17)).unwrap();
            writable.write_all(&[the_only_change]).unwrap();
            writable.sync_all().unwrap();
        });
        let outcome = review_scene(&scope.root, &scope.id, &fresh, &key, Decision::Accept);
        changer.join().unwrap();
        outcome
    });
    assert!(result.unwrap_err().contains("SHA-256 verification"));
    let mut changed = pristine.clone();
    changed[17] = the_only_change;
    assert_eq!(fs::read(&blend).unwrap(), changed);
    fs::write(&blend, pristine).unwrap();
    assert_eq!(hashes(&scope.root), before);
    assert_eq!(validate(&scope, job)["sceneStatus"], "pending");
}
