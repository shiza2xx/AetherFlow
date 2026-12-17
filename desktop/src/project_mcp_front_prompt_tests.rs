//! Project MCP coverage for one exact native manual Color Front prompt.
use super::*;
use crate::asset_studio_jobs::{
    self as jobs, Draft, ImageMode, Mode, Rect, Stage,
    catalog::{
        self, Decision,
        image_roles::{readiness, request, saved_prompt},
    },
    reference_plan,
};

const GET: &str = "asset_job_get";
const SAVE: &str = "asset_job_manual_image_prompts_save";
const FIRST: &str = "Preserve the exact limestone front, pale highlights and weathered timber. private-prompt-canary";
const OTHER: &str =
    "Show the same model straight on, with the chipped timbers and the original material scale.";

fn read_args(s: &Scope, draft: &Draft, item_id: &J) -> J {
    json!({"projectId":s.id,"id":draft.id,"promptTarget":{"itemId":item_id,"role":"image:front"}})
}

fn make_save(s: &Scope, detail: &J, text: &str) -> J {
    let current = &detail["workflow"]["manualImagePrompt"];
    json!({"projectId":s.id,"id": detail["job"]["id"],"expectedJobRevision":detail["job"]["revision"],
        "expectedWorkflowRevision":detail["workflow"]["revision"],
        "outputs":[{"itemId":current["itemId"],"role":current["role"],"lineageHash":current["lineageHash"],"prompt":text}]})
}

fn latest(s: &Scope, draft: &Draft) -> Draft {
    jobs::open_drafts(&s.root, &s.id)
        .unwrap()
        .into_iter()
        .find(|d| d.id == draft.id)
        .unwrap()
}

fn accept_catalog(s: &Scope, composition: &Draft, items: J, placements: J) -> Draft {
    let before = jobs::get(&s.root, &s.id, &composition.id).unwrap();
    let proposal = json!({"projectId":s.id,"id":composition.id,"expectedRevision":before["workflow"]["revision"],"items":items,"instances":placements});
    catalog::submit(&s.root, &s.id, serde_json::from_value(proposal).unwrap()).unwrap();
    catalog::review(&s.root, &s.id, &latest(s, composition), Decision::Accept).unwrap()
}

fn snapshot_get(s: &Scope, args: J, error: Option<&str>) -> J {
    let tree = hashes(&s.root);
    let info = call(s, GET, args, error);
    assert_eq!(hashes(&s.root), tree);
    info
}

#[test]
fn scoped_front_prompt_over_stdio_replays_without_writes_and_histories_only_on_new_lineage() {
    let t = tempfile::tempdir().unwrap();
    let (project, mixed, _, _, _) = readiness::mixed_sheet_fixture(t.path());
    let s = Scope {
        root: project.root,
        id: project.info.id,
    };
    let basic = call(&s, GET, json!({"projectId":s.id,"id":mixed.id}), None);
    let items = &basic["workflow"]["items"];
    let module = &items[2];
    assert_eq!(module["route"], "module");
    let key = format!("{}:image:front", module["id"].as_str().unwrap());
    let target = request::Target {
        item_id: serde_json::from_value(module["id"].clone()).unwrap(),
        role: "image:front".into(),
    };
    let initial_card = request::prepare(&s.root, &s.id, &mixed, target.clone()).unwrap();
    let args = read_args(&s, &mixed, &module["id"]);
    let spec = rpc(&s, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == SAVE)
        .unwrap()
        .clone();
    assert_eq!(spec["annotations"]["readOnlyHint"], false);
    assert_eq!(spec["inputSchema"]["properties"]["outputs"]["maxItems"], 8);
    assert_eq!(
        spec["inputSchema"]["oneOf"][0]["not"]["required"],
        json!(["mode"])
    );
    assert_eq!(
        spec["inputSchema"]["oneOf"][0]["properties"]["outputs"]["maxItems"],
        1
    );
    assert_eq!(
        spec["inputSchema"]["oneOf"][0]["properties"]["outputs"]["items"]["properties"]["role"]["const"],
        "image:front"
    );
    assert_eq!(spec["inputSchema"]["oneOf"][1]["required"], json!(["mode"]));
    assert_eq!(
        spec["inputSchema"]["properties"]["outputs"]["items"]["additionalProperties"],
        false
    );

    let lock = s.root.join(".asset-studio-jobs.lock");
    fs::remove_file(&lock).unwrap();
    let info = snapshot_get(&s, args.clone(), None);
    let field = &info["workflow"]["manualImagePrompt"];
    assert_eq!(
        *field,
        json!({"itemId":module["id"],"role":"image:front",
        "lineageHash":initial_card.saved_prompt.lineage_sha256,"status":"empty"})
    );
    let mut without_projection = info.clone();
    without_projection["workflow"]
        .as_object_mut()
        .unwrap()
        .remove("manualImagePrompt");
    assert_eq!(without_projection, basic);
    assert!(!lock.exists());
    let file = s.root.join(jobs::INDEX);
    let before_book = projects::read_json::<J>(&file).unwrap();
    let before = hashes(&s.root);
    let original = make_save(&s, &info, FIRST);
    let saved = call(&s, SAVE, original.clone(), None);
    assert_eq!(saved["projectId"], s.id);
    assert_eq!(saved["jobId"], mixed.id);
    assert_eq!(saved["workflowId"], info["workflow"]["id"]);
    assert_eq!(saved["saved"], 1);
    assert_eq!(saved["remaining"], 0);
    assert_eq!(
        saved["results"],
        json!([{"itemId":module["id"],"role":"image:front","lineageHash":field["lineageHash"],"status":"saved"}])
    );
    let after = hashes(&s.root);
    assert!(
        before
            .iter()
            .filter(|(p, _)| p.as_path() != Path::new(jobs::INDEX))
            .all(|(p, h)| after.get(p) == Some(h))
    );
    assert_eq!(after.len(), before.len() + 1); // only the existing writer's lease is new
    let saved_book = projects::read_json::<J>(&file).unwrap();
    let old_prompt = &saved_book["drafts"][0]["manualColorPrompts"][&key];
    assert_eq!(old_prompt["current"]["text"], FIRST);
    assert!(old_prompt.get("history").is_none());
    let mut without_prompt = saved_book.clone();
    without_prompt["drafts"][0]
        .as_object_mut()
        .unwrap()
        .remove("manualColorPrompts");
    assert_eq!(without_prompt, before_book);
    let refreshed = snapshot_get(&s, args.clone(), None);
    assert_eq!(
        refreshed["workflow"]["manualImagePrompt"]["status"],
        "current"
    );
    assert_eq!(saved["jobRevision"], refreshed["job"]["revision"]);
    assert_eq!(saved["workflowRevision"], refreshed["workflow"]["revision"]);
    assert_ne!(saved["jobRevision"], original["expectedJobRevision"]);
    assert_ne!(
        saved["workflowRevision"],
        original["expectedWorkflowRevision"]
    );
    let stamp = fs::metadata(&file).unwrap();
    call(&s, SAVE, original, Some("asset job or workflow changed"));
    let retry = call(&s, SAVE, make_save(&s, &refreshed, OTHER), None);
    assert_eq!(retry["saved"], 0);
    assert_eq!(retry["results"][0]["status"], "already-saved");
    assert_eq!(retry["workflowRevision"], saved["workflowRevision"]);
    assert_eq!(retry["jobRevision"], saved["jobRevision"]);
    assert_eq!(hashes(&s.root), after);
    assert!(crate::viewer_inspect::same_object(
        &stamp,
        &fs::metadata(&file).unwrap()
    ));

    let current = latest(&s, &mixed);
    let shown = request::prepare(&s.root, &s.id, &current, target.clone()).unwrap();
    assert_eq!(
        saved_prompt::for_copy(&s.root, &s.id, &current, &shown, FIRST).unwrap(),
        FIRST
    );
    let compose = jobs::set_stage(&s.root, &s.id, &current, Stage::Composition).unwrap();
    let source = jobs::set_stage(&s.root, &s.id, &compose, Stage::Source).unwrap();
    let cropped = jobs::save_crop(
        &s.root,
        &s.id,
        &source,
        Some(Rect {
            x: 3,
            y: 4,
            width: 14,
            height: 15,
        }),
    )
    .unwrap();
    let compose = jobs::set_stage(&s.root, &s.id, &cropped, Stage::Composition).unwrap();
    let approved = accept_catalog(&s, &compose, items.clone(), json!([]));
    let active = jobs::set_stage(&s.root, &s.id, &approved, Stage::Images).unwrap();
    let changed = snapshot_get(&s, args, None);
    assert_eq!(changed["workflow"]["manualImagePrompt"]["status"], "stale");
    assert_ne!(
        changed["workflow"]["manualImagePrompt"]["lineageHash"],
        field["lineageHash"]
    );
    let before_resave = hashes(&s.root);
    let actual = make_save(&s, &changed, OTHER);
    let mut wrong = actual.clone();
    wrong["outputs"][0]["lineageHash"] = field["lineageHash"].clone();
    call(&s, SAVE, wrong, Some("prompt lineage changed"));
    assert_eq!(hashes(&s.root), before_resave);
    let updated = call(&s, SAVE, actual, None);
    assert_eq!(updated["results"][0]["status"], "saved");
    let current = latest(&s, &active);
    let card = request::prepare(&s.root, &s.id, &current, target).unwrap();
    assert_eq!(card.saved_prompt.current.as_deref(), Some(OTHER));
    let persisted = projects::read_json::<J>(&file).unwrap();
    assert_eq!(
        persisted["drafts"][0]["manualColorPrompts"][&key]["history"],
        json!([old_prompt["current"]])
    );
    assert_eq!(persisted["drafts"][0]["stage"], "images");
}

#[test]
fn scoped_front_prompt_over_stdio_refuses_wrong_scopes_and_damaged_inputs_even_on_replay() {
    let t = tempfile::tempdir().unwrap();
    let lib = projects::Library::at(t.path().join("projects"));
    let a = lib.create("Prompt scopes").unwrap();
    let b = lib.create("Other prompt project").unwrap();
    let s = Scope {
        root: a.root,
        id: a.info.id,
    };
    let foreign = Scope {
        root: b.root,
        id: b.info.id,
    };
    let bitmap = t.path().join("Author art.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([75, 95, 115, 255]))
        .save(&bitmap)
        .unwrap();
    let source = jobs::create_with_local_source(
        &s.root,
        &s.id,
        "Front briefs".into(),
        "Keep the source objects.".into(),
        Mode::Composite,
        ImageMode::Manual,
        &bitmap,
    )
    .unwrap();
    let cropped = jobs::save_crop(
        &s.root,
        &s.id,
        &source,
        Some(Rect {
            x: 3,
            y: 5,
            width: 20,
            height: 19,
        }),
    )
    .unwrap();
    let enabled = reference_plan::apply(
        &s.root,
        &s.id,
        &cropped,
        reference_plan::Action::Toggle(true),
    )
    .unwrap()
    .0;
    let prepared = reference_plan::apply(&s.root, &s.id, &enabled, reference_plan::Action::Prepare)
        .unwrap()
        .0;
    let prep = jobs::get(&s.root, &s.id, &prepared.id).unwrap();
    let recipe_folder = s.root.join(reference_plan::INPUTS).join(&prepared.id).join(
        prep["job"]["referencePlan"]["inputLineage"]
            .as_str()
            .unwrap(),
    );
    fs::write(
        recipe_folder.join("plan.md"),
        reference_plan::fixture_reference_plan("PLAN_TEXT_NOT_MCP_OUTPUT"),
    )
    .unwrap();
    let planned = reference_plan::apply(&s.root, &s.id, &prepared, reference_plan::Action::Import)
        .unwrap()
        .0;
    let compose = jobs::set_stage(&s.root, &s.id, &planned, Stage::Composition).unwrap();
    let (wall, sibling, side, fern) = (
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
    );
    let approved = accept_catalog(
        &s,
        &compose,
        json!([
            {"id":wall,"name":"Same name","route":"module","viewType":"wall"},
            {"id":sibling,"name":"Same name","route":"shared-prop","views":["front","side"]},
            {"id":side,"name":"Profile only","route":"shared-prop","views":["side"]},
            {"id":fern,"name":"Fern","route":"foliage"}
        ]),
        json!([
            {"masterItemId":wall,"transform":{"position":[1,2,3],"rotation":[0,0,0],"scale":[1,1,1]}}
        ]),
    );
    let active = jobs::set_stage(&s.root, &s.id, &approved, Stage::Images).unwrap();
    let query = read_args(&s, &active, &json!(wall));
    let ready = snapshot_get(&s, query.clone(), None);
    let good = make_save(&s, &ready, FIRST);
    let other_query = read_args(&s, &active, &json!(sibling));
    let other = snapshot_get(&s, other_query.clone(), None);
    assert_ne!(
        ready["workflow"]["manualImagePrompt"]["lineageHash"],
        other["workflow"]["manualImagePrompt"]["lineageHash"]
    );
    assert_eq!(other["workflow"]["manualImagePrompt"]["status"], "empty");
    // A separate saved draft already has its normal service lease. It must
    // remain entirely untouched when asked to open a job from this project.
    jobs::create_with_local_source(
        &foreign.root,
        &foreign.id,
        "Front briefs".into(),
        "Separate project source".into(),
        Mode::PropSet,
        ImageMode::Manual,
        &bitmap,
    )
    .unwrap();
    let outside = hashes(&foreign.root);
    let refuse = |request, reason| {
        let tree = hashes(&s.root);
        call(&s, SAVE, request, Some(reason));
        assert_eq!(hashes(&s.root), tree);
        assert_eq!(hashes(&foreign.root), outside);
    };
    let mut other_project = good.clone();
    other_project["projectId"] = foreign.id.clone().into();
    refuse(other_project.clone(), "does not match this session");
    call(
        &foreign,
        SAVE,
        other_project,
        Some("draft not found in this project"),
    );
    for (field, val, why) in [
        (
            "id",
            json!("prop-job-other"),
            "exact native Asset Studio draft",
        ),
        (
            "id",
            json!("asset-studio-job-ABCDEF123456"),
            "draft not found",
        ),
        (
            "expectedJobRevision",
            json!(ready["job"]["revision"].as_u64().unwrap() ^ 1),
            "asset job or workflow changed",
        ),
        (
            "expectedWorkflowRevision",
            json!(ready["workflow"]["revision"].as_u64().unwrap() ^ 1),
            "asset job or workflow changed",
        ),
        ("outputs", json!([]), "one image:front prompt output"),
        (
            "outputs",
            json!([good["outputs"][0], good["outputs"][0]]),
            "one image:front prompt output",
        ),
    ] {
        let mut bad = good.clone();
        bad[field] = val;
        refuse(bad, why);
    }
    for (field, val, why) in [
        ("itemId", json!(sibling), "prompt lineage changed"),
        ("itemId", json!(side), "color role is not required"),
        ("itemId", json!(fern), "exact module or shared-prop"),
        ("itemId", json!("Same name"), "canonical UUIDs"),
        ("itemId", json!(uuid::Uuid::nil()), "canonical UUIDs"),
        ("role", json!("image:side"), "Only the exact image:front"),
        ("role", json!("depth:front"), "Only the exact image:front"),
        (
            "lineageHash",
            json!("0".repeat(64)),
            "prompt lineage changed",
        ),
        ("lineageHash", json!("A".repeat(64)), "exact lineageHash"),
        ("prompt", json!("short"), "plain image prompt"),
        ("prompt", json!("ё".repeat(10_001)), "20,000 UTF-8 bytes"),
        (
            "prompt",
            json!("{\"requestId\": \"do not save this as an image description\"}"),
            "not a JSON",
        ),
        (
            "destination",
            json!(s.root),
            "one image:front prompt output",
        ),
    ] {
        let mut bad = good.clone();
        bad["outputs"][0][field] = val;
        refuse(bad, why);
    }
    let mut both = query.clone();
    both["assetId"] = json!("manual-prop-card");
    snapshot_get(&s, both, Some("without assetId"));
    let mut sloppy = query.clone();
    sloppy["promptTarget"]["path"] = json!(s.root);
    snapshot_get(&s, sloppy, Some("exact itemId and image:front"));
    snapshot_get(
        &s,
        read_args(&s, &active, &json!(fern)),
        Some("exact module or shared-prop"),
    );
    snapshot_get(
        &s,
        read_args(&s, &active, &json!(side)),
        Some("color role is not required"),
    );
    assert_eq!(call(&s, SAVE, good, None)["saved"], 1);
    assert_eq!(
        snapshot_get(&s, other_query, None)["workflow"]["manualImagePrompt"]["status"],
        "empty"
    );
    let fresh = snapshot_get(&s, query.clone(), None);
    let replay = make_save(&s, &fresh, OTHER);
    let mut changed = 0;
    for (path, _) in jobs::backup_files(&s.root).unwrap() {
        if path.starts_with(reference_plan::STORE)
            || path.file_name().is_some_and(|p| p == "source-2-crop.png")
            || path.starts_with(jobs::SOURCES)
                && path.file_name().is_some_and(|p| p == "original.png")
        {
            let file = s.root.join(path);
            let original = fs::read(&file).unwrap();
            let mut broken = original.clone();
            broken[0] ^= 1;
            fs::write(&file, broken).unwrap();
            let cause = "Could not verify the saved source, crop or accepted reference plan";
            refuse(replay.clone(), cause);
            snapshot_get(&s, query.clone(), Some(cause));
            fs::write(&file, original).unwrap();
            changed += 1;
        }
    }
    assert_eq!(changed, 3);
    assert_eq!(
        call(&s, SAVE, replay.clone(), None)["results"][0]["status"],
        "already-saved"
    );
    let current = latest(&s, &active);
    let closed = jobs::set_stage(&s.root, &s.id, &current, Stage::Composition).unwrap();
    let detail = jobs::get(&s.root, &s.id, &closed.id).unwrap();
    let mut stale = replay;
    stale["expectedJobRevision"] = detail["job"]["revision"].clone();
    stale["expectedWorkflowRevision"] = detail["workflow"]["revision"].clone();
    refuse(stale, "Open the Images stage");
    snapshot_get(&s, query, Some("Open the Images stage"));
    assert_eq!(hashes(&foreign.root), outside);
}
