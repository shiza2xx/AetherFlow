use super::*;
#[path = "project_mcp_character_workbench_local_tests.rs"]
mod character_workbench_local_tests;
#[path = "project_mcp_character_depth_pair_tests.rs"]
mod character_depth_pair_tests;
#[path = "project_mcp_character_head_hair_tests.rs"]
mod character_head_hair_tests;
#[path = "project_mcp_character_reference_plan_tests.rs"]
mod character_reference_plan_tests;
#[path = "project_mcp_front_prompt_tests.rs"]
mod front_prompt_tests;
#[path = "project_mcp_shared_inspect_tests.rs"]
mod shared_inspect_tests;
#[path = "project_mcp_shared_inventory_tests.rs"]
mod shared_inventory_tests;
#[path = "project_mcp_shared_partition_tests.rs"]
mod shared_partition_tests;
#[path = "project_mcp_shared_submit_tests.rs"]
mod shared_submit_tests;
#[path = "project_mcp_texture_return_tests.rs"]
mod texture_return_tests;
use crate::workspace::{Review, Slot};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    process::{Command, Stdio},
};

const CARD: &str = "asset-AABBCC";
const DECOY: &str = "asset-DDEEFF";
const CHAR: &str = "character-AABBCC";

fn fixture(root: &Path, id: &str) -> Scope {
    fs::create_dir_all(root).unwrap();
    let write = |name: &str, data: J| fs::write(root.join(name), data.to_string()).unwrap();
    write(
        "aetherflow-project.json",
        json!({"format":1,"id":id,"name":"Same title"}),
    );
    write(
        "assets.json",
        json!({"format":1,"catalog":{"active":DECOY,"entries":[
            {"id":CARD,"name":"Same title","kind":"modular"},
            {"id":DECOY,"name":"Same title","kind":"modular"}
        ]}}),
    );
    write(
        "characters.json",
        json!({"format":1,"catalog":{"active":CHAR,"entries":[
            {"id":CHAR,"name":"Same title","stage":"review","references":[],"exported":null}
        ]}}),
    );
    let (root, info) = projects::inspect_project(root).unwrap();
    Scope { root, id: info.id }
}

fn object(root: &Path, bytes: &[u8]) -> String {
    let (state, slot) = Review::open(root)
        .unwrap()
        .stage(root, "/never/expose/this/file.glb", bytes)
        .unwrap();
    let hash = state.get(slot).unwrap().id().to_owned();
    hash
}

fn hashes(root: &Path) -> BTreeMap<PathBuf, Option<String>> {
    fn walk(root: &Path, folder: &Path, out: &mut BTreeMap<PathBuf, Option<String>>) {
        for entry in fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if kind.is_dir() {
                out.insert(relative, None);
                walk(root, &path, out);
            } else {
                let value = if kind.is_symlink() {
                    format!("link:{:?}", fs::read_link(path).unwrap())
                } else {
                    let mut sha = Sha256::new();
                    std::io::copy(&mut fs::File::open(path).unwrap(), &mut sha).unwrap();
                    format!("{:x}", sha.finalize())
                };
                out.insert(relative, Some(value));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn rpc(scope: &Scope, method: &str, params: J) -> J {
    rpc_with_worker(scope, method, params, None)
}

fn rpc_with_worker(scope: &Scope, method: &str, params: J, blender: Option<&Path>) -> J {
    let input = format!(
        "{}\n{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":method,"params":params})
    );
    let out = if let Some(binary) = std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY") {
        let mut command = Command::new(binary);
        if let Some(exe) = blender {
            command.env("AETHERFLOW_BLENDER", exe);
        }
        let mut child = command
            .arg("--project-mcp")
            .arg(&scope.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let reply = child.wait_with_output().unwrap();
        assert!(
            reply.status.success(),
            "{}",
            String::from_utf8_lossy(&reply.stderr)
        );
        reply.stdout
    } else {
        assert!(blender.is_none());
        let mut out = Vec::new();
        run(
            Scope {
                root: scope.root.clone(),
                id: scope.id.clone(),
            },
            input.as_bytes(),
            &mut out,
        )
        .unwrap();
        out
    };
    let reply: J = serde_json::from_slice(out.split(|&c| c == b'\n').nth(1).unwrap()).unwrap();
    assert_eq!(reply["id"], 2);
    reply["result"].clone()
}

fn call(scope: &Scope, name: &str, args: J, error: Option<&str>) -> J {
    let result = rpc(scope, "tools/call", json!({"name":name,"arguments":args}));
    let text = result["content"][0]["text"].as_str().unwrap();
    if matches!(
        name,
        "review_list_versions"
            | "review_get_manifest"
            | "asset_job_shared_sheets"
            | "asset_job_shared_import"
            | "asset_job_shared_submit"
            | "asset_job_surface_run"
            | "asset_job_components_list"
            | "asset_job_photos_read"
            | "asset_job_photos_export"
            | "asset_job_model_import"
            | "asset_job_return_map"
            | "asset_job_return_submit"
            | "asset_job_get"
            | "asset_job_manual_image_prompts_save"
            | "guided_handoff_inspect"
            | "guided_handoff_prepare"
            | "guided_handoff_export_directory"
            | "guided_texture_reference_image_stage"
            | "guided_mesh_slot_stage"
            | "guided_view_history_list"
            | "guided_view_history_restore"
            | "guided_texture_reference_batch_stage"
            | "guided_texture_reference_history_list"
            | "guided_texture_reference_history_restore"
            | "guided_texture_return_stage"
            | "guided_texture_return_batch_stage"
            | "plan_update"
    ) {
        assert!(!text.contains("never/expose"), "{text}");
        assert!(!text.contains(scope.root.to_str().unwrap()), "{text}");
        assert!(!text.contains("private-prompt-canary"), "{text}");
        assert!(!text.contains("PLAN_TEXT_NOT_MCP_OUTPUT"), "{text}");
    }
    let payload: J = serde_json::from_str(text).unwrap();
    assert_eq!(result["isError"], error.is_some(), "{payload}");
    if let Some(error) = error {
        assert!(text.contains(error), "{text}");
    }
    payload["data"].clone()
}

fn planner_fixture(t: &Path, name: &str) -> Scope {
    use crate::plan::{Board, Milestone, Plan, Priority, Task};
    let project = projects::Library::at(t.to_path_buf()).create(name).unwrap();
    let s = Scope {
        root: project.root,
        id: project.info.id,
    };
    Board::load(&s.root)
        .unwrap()
        .update(&s.root, |b| {
            let p = b.new_id()?;
            let gate = b.new_id()?;
            let target = b.new_id()?;
            let other = b.new_id()?;
            let decoy = b.new_id()?;
            let task = b.new_id()?;
            let sibling = b.new_id()?;
            b.plans.extend([
                Plan {
                    id: p,
                    name: "Launch".into(),
                    description: "Keep the plan narrative.".into(),
                    milestones: vec![
                        Milestone {
                            id: gate,
                            name: "Complete the prototype".into(),
                            progress: 25,
                            ..Milestone::default()
                        },
                        Milestone {
                            id: target,
                            name: "Ship".into(),
                            due: "2027-01-15".into(),
                            priority: Priority::High,
                            dependencies: vec![gate],
                            ..Milestone::default()
                        },
                    ],
                },
                Plan {
                    id: other,
                    name: "Side project".into(),
                    description: "No changes.".into(),
                    milestones: vec![Milestone {
                        id: decoy,
                        name: "Ship".into(),
                        progress: 7,
                        ..Milestone::default()
                    }],
                },
            ]);
            b.tasks.extend([
                Task {
                    id: task,
                    name: "Linked task".into(),
                    plan_id: Some(p),
                    milestone_id: Some(target),
                    progress: 29,
                    ..Task::default()
                },
                Task {
                    id: sibling,
                    name: "Sibling task".into(),
                    plan_id: Some(p),
                    milestone_id: Some(gate),
                    dependencies: vec![task],
                    ..Task::default()
                },
            ]);
            Ok(())
        })
        .unwrap();
    s
}

fn milestone_update(plan: &J, milestone: &J, progress: J) -> J {
    json!({"id":plan["id"],"expectedRevision":plan["revision"],"data":{"milestones":[{"id":milestone,"progress":progress}]}})
}

fn read_launch(s: &Scope) -> J {
    call(s, "plan_list", json!({}), None)[0].clone()
}

#[test]
fn scoped_plan_milestone_progress_over_stdio_persists_and_reopens_without_touching_related_records()
{
    let temp = tempfile::tempdir().unwrap();
    let s = planner_fixture(temp.path(), "Production");
    let file = s.root.join(plan::FILE_NAME);
    let before = hashes(&s.root);
    let mut expected: J = projects::read_json(&file).unwrap();
    let saved_rev = expected["revision"].as_u64().unwrap();
    let initial = read_launch(&s);
    let target = &initial["data"]["milestones"][1]["id"];
    let gate = &initial["data"]["milestones"][0]["id"];
    assert_eq!(
        initial["data"]["milestones"][1]["dependencies"],
        json!([gate])
    );
    let spec = rpc(&s, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "plan_update")
        .unwrap()
        .clone();
    let milestones = &spec["inputSchema"]["properties"]["data"]["properties"]["milestones"];
    assert_eq!(milestones["minItems"], 1);
    assert_eq!(milestones["maxItems"], 1);
    assert_eq!(milestones["items"]["required"], json!(["id"]));
    assert_eq!(milestones["items"]["additionalProperties"], false);
    assert_eq!(
        milestones["items"]["properties"]["progress"]["maximum"],
        100
    );

    let request = milestone_update(&initial, target, json!(40));
    let result = call(&s, "plan_update", request.clone(), None);
    assert_eq!(result["data"]["milestones"][1]["progress"], 40);
    assert_eq!(result["revision"], saved_rev + 1);
    // Every rpc starts a fresh MCP process when using the real QA binary.
    assert_eq!(read_launch(&s), result);
    let context = call(&s, "plan_get_context", json!({"id":result["id"]}), None);
    assert_eq!(context["target"], result);
    assert_eq!(context["tasks"][0]["data"]["milestoneId"], *target);
    assert_eq!(context["tasks"][0]["data"]["progress"], 29);
    assert_eq!(
        context["tasks"][1]["data"]["dependencies"],
        json!([context["tasks"][0]["id"]])
    );
    expected["revision"] = json!(saved_rev + 1);
    expected["plans"][0]["milestones"][1]["progress"] = 40.into();
    assert_eq!(projects::read_json::<J>(&file).unwrap(), expected);
    let after = hashes(&s.root);
    assert_eq!(after.len(), before.len());
    assert!(
        before
            .iter()
            .filter(|(p, _)| p.as_path() != Path::new(plan::FILE_NAME))
            .all(|(p, h)| after.get(p) == Some(h))
    );
    let stamp = fs::metadata(&file).unwrap();

    call(&s, "plan_update", request, Some("Plan changed"));
    assert_eq!(
        call(
            &s,
            "plan_update",
            milestone_update(&result, target, json!(40)),
            None
        ),
        result
    );
    call(
        &s,
        "plan_update",
        milestone_update(&result, target, json!(100)),
        Some("Complete the milestone first: Complete the prototype"),
    );
    assert!(crate::viewer_inspect::same_object(
        &stamp,
        &fs::metadata(&file).unwrap()
    ));
    assert_eq!(hashes(&s.root), after);

    let gate_done = call(
        &s,
        "plan_update",
        milestone_update(&result, gate, json!(100)),
        None,
    );
    let completed = call(
        &s,
        "plan_update",
        milestone_update(&gate_done, target, json!(100)),
        None,
    );
    assert_eq!(completed["data"]["milestones"][1]["progress"], 100);
    assert!(completed["data"]["milestones"][1].get("status").is_none());
    assert_eq!(read_launch(&s), completed);
    let reopened = call(
        &s,
        "plan_update",
        milestone_update(&completed, target, json!(0)),
        None,
    );
    assert_eq!(read_launch(&s), reopened);
    expected["revision"] = json!(saved_rev + 4);
    expected["plans"][0]["milestones"][0]["progress"] = 100.into();
    expected["plans"][0]["milestones"][1]["progress"] = 0.into();
    assert_eq!(projects::read_json::<J>(&file).unwrap(), expected);
}

#[test]
fn scoped_milestone_metadata_over_stdio_preserves_task_membership_and_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let s = planner_fixture(temp.path(), "Production");
    let initial = read_launch(&s);
    let sibling = initial["data"]["milestones"][1].clone();
    let gate = &initial["data"]["milestones"][0]["id"];
    let open = || call(&s,"plan_get_context",json!({"id":initial["id"]}),None);
    let original = open();
    let task = &original["tasks"][0];
    let linked = call(&s, "task_update", json!({"id":task["id"],
        "expectedRevision":task["revision"],"data":{"milestoneId":gate}}), None);
    assert_eq!(linked["data"]["milestoneId"], *gate);
    let before = open();
    let result = call(&s,"plan_update",json!({"id":initial["id"],
        "expectedRevision":before["target"]["revision"],"data":{"milestones":[{
            "id":gate,"name":"Prototype review","priority":"High","dueDate":"2028-02-29"
        }]}}),None);
    let after = open();
    assert_eq!(after["target"],result);
    assert_eq!(result["data"]["milestones"][0]["name"],"Prototype review");
    assert_eq!(result["data"]["milestones"][0]["priority"],"High");
    assert_eq!(result["data"]["milestones"][0]["dueDate"],"2028-02-29");
    assert_eq!(result["data"]["milestones"][1],sibling);
    let stable_task = |row: &J| {
        let mut row = row.clone();
        row.as_object_mut().unwrap().remove("revision");
        row
    };
    assert_eq!(after["tasks"].as_array().unwrap().iter().map(stable_task).collect::<Vec<_>>(),
        before["tasks"].as_array().unwrap().iter().map(stable_task).collect::<Vec<_>>());
    assert_eq!(after["tasks"][0]["data"]["milestoneId"], *gate);
}

#[test]
fn scoped_plan_milestone_progress_over_stdio_rejects_other_scopes_and_mixed_patches() {
    let temp = tempfile::tempdir().unwrap();
    let s = planner_fixture(temp.path(), "Production");
    let other = planner_fixture(temp.path(), "Different project");
    let plans = call(&s, "plan_list", json!({}), None);
    let launch = &plans[0];
    let target = &launch["data"]["milestones"][1]["id"];
    let foreign = &read_launch(&other)["data"]["milestones"][1]["id"];
    let decoy = &plans[1]["data"]["milestones"][0]["id"];
    assert_ne!(foreign, target);
    let args = milestone_update(launch, target, json!(40));
    let baseline = hashes(&s.root);
    let other_files = hashes(&other.root);
    let check = |bad, why| {
        call(&s, "plan_update", bad, Some(why));
        assert_eq!(hashes(&s.root), baseline);
        assert_eq!(hashes(&other.root), other_files);
    };
    for wrong in [foreign.clone(), decoy.clone(), json!("Ship"), json!("4")] {
        check(
            milestone_update(launch, &wrong, json!(40)),
            "Milestone not found under this plan",
        );
    }
    call(
        &other,
        "plan_update",
        args.clone(),
        Some("Plan not found in this project"),
    );
    for wrong in [
        json!(101),
        json!(256),
        json!(-1),
        json!(40.5),
        json!("40"),
        json!(false),
        J::Null,
    ] {
        check(milestone_update(launch, target, wrong), "progress must be");
    }
    for (data, reason) in [
        (json!({"milestones":[]}), "exactly one existing milestone"),
        (json!({"milestones":null}), "exactly one existing milestone"),
        (
            json!({"milestones":args["data"]["milestones"][0]}),
            "exactly one existing milestone",
        ),
        (
            json!({"milestones":[args["data"]["milestones"][0],{"id":decoy,"progress":0}]}),
            "exactly one existing milestone",
        ),
        (
            json!({"milestones":[{"id":target}]}),
            "at least one supported milestone field",
        ),
        (
            json!({"milestones":[{"progress":40}]}),
            "at least one supported milestone field",
        ),
        (
            json!({"milestones":[{"id":target,"progress":40,"status":"Done"}]}),
            "at least one supported milestone field",
        ),
        (
            json!({"milestones":[{"id":target,"progress":40,"unrelatedField":"Renamed"}]}),
            "at least one supported milestone field",
        ),
        (
            json!({"milestones":args["data"]["milestones"],"description":"Changed"}),
            "fields separately",
        ),
        (
            json!({"milestones":args["data"]["milestones"],"delete":true}),
            "does not support data.delete",
        ),
    ] {
        let mut bad = args.clone();
        bad["data"] = data;
        check(bad, reason);
    }
    let mut mixed = args.clone();
    mixed["name"] = json!("Also rename");
    check(mixed, "fields separately");
    call(
        &s,
        "plan_create",
        json!({"name":"Must not create","data":args["data"]}),
        Some("does not support data.milestones"),
    );
    assert_eq!(hashes(&s.root), baseline);
    assert_eq!(hashes(&other.root), other_files);

    let description = call(
        &s,
        "plan_update",
        json!({"id":launch["id"],"expectedRevision":launch["revision"],"data":{"description":"Edited as before."}}),
        None,
    );
    assert_eq!(description["name"], launch["name"]);
    assert_eq!(description["data"]["description"], "Edited as before.");
    assert_eq!(
        description["data"]["milestones"],
        launch["data"]["milestones"]
    );
    let renamed = call(
        &s,
        "plan_update",
        json!({"id":launch["id"],"expectedRevision":description["revision"],"name":"Renamed","data":{"description":"Both fields together are still allowed."}}),
        None,
    );
    assert_eq!(renamed["name"], "Renamed");
    assert_eq!(
        renamed["data"]["description"],
        "Both fields together are still allowed."
    );
    assert_eq!(renamed["data"]["milestones"], launch["data"]["milestones"]);
    assert_eq!(hashes(&other.root), other_files);
}

#[test]
fn scoped_unity_report_search_over_stdio_filters_summary_before_pagination() {
    use crate::unity_report::{self as u, Category, DraftRequest, Edit, Publish, Role};
    let home = tempfile::tempdir().unwrap();
    let lib = projects::Library::at(home.path().join("scope"));
    let a = lib.create("Unity Search").unwrap();
    let b = lib.create("Other Unity Project").unwrap();
    let a = Scope {
        root: a.root,
        id: a.info.id,
    };
    let b = Scope {
        root: b.root,
        id: b.info.id,
    };

    // Store real PNG evidence in this disposable project, with separate search
    // canaries for the path, filename, reported checks and a missing reason.
    let folder = a.root.join("pathonly-wooden-tower");
    fs::create_dir(&folder).unwrap();
    let evidence = a.root.join("filenameonly-amber-shot.png");
    image::RgbaImage::from_pixel(32, 24, image::Rgba([80, 90, 110, 255]))
        .save(&evidence)
        .unwrap();
    let recorded = u::publish(
        &a.root,
        Publish {
            name: "Camera Capture".into(),
            summary: "Стабильная ЁЛКА в архивной сцене.".into(),
            unity_project_path: folder,
            project_id: Some(a.id.clone()),
            category: Category::General,
            checks: vec!["checkonly-verification".into()],
            task_ids: vec![],
            evidence: BTreeMap::from([(Role::Before, evidence)]),
            missing_evidence: BTreeMap::from([
                (Role::After, "missingonly-render".into()),
                (Role::Gif, "No GIF for this fixture.".into()),
            ]),
            video_views: None,
            idempotency_key: "search-recorded-report".into(),
        },
        &[],
    )
    .unwrap()
    .report;
    let archived = u::edit(
        &a.root,
        &recorded.id,
        recorded.revision,
        Edit::Archive(true),
    )
    .unwrap();
    let draft = |s: &Scope, name: &str, summary: &str, key: &str| {
        u::create_mcp_draft(
            &s.root,
            DraftRequest {
                name: name.into(),
                summary: summary.into(),
                project_id: Some(s.id.clone()),
                checks: vec![],
                task_ids: vec![],
                category: Category::General,
                idempotency_key: Some(key.into()),
            },
            &[],
        )
        .unwrap()
        .report
    };
    let unrelated = draft(
        &a,
        "Camera Capture",
        "An unrelated material test.",
        "search-unrelated",
    );
    let fresh = draft(
        &a,
        "Camera Capture",
        "Новая ёлка на переднем плане.",
        "search-live-draft",
    );
    let lead = draft(
        &a,
        "Animation",
        "A separate motion check.",
        "search-most-recent",
    );
    let foreign = draft(
        &b,
        "Camera Capture",
        "Ёлка и УНИКАЛЬНАЯ ЗАРЯ.",
        "search-foreign-report",
    );

    let before = hashes(&a.root);
    let outside = hashes(&b.root);
    let index = a.root.join(u::INDEX);
    let stamp = fs::metadata(&index).unwrap();
    let search = |s: &Scope, args: J, why| {
        let out = call(s, "unity_report_list", args, why);
        assert_eq!(hashes(&a.root), before);
        assert_eq!(hashes(&b.root), outside);
        out
    };
    let all = search(&a, json!({}), None);
    assert_eq!(all, json!([lead, fresh, unrelated, archived]));
    assert_eq!(all[1]["draft"], true);
    assert_eq!(all[3]["archived"], true);
    assert_eq!(all[3]["draft"], false);
    assert_eq!(
        all[3]["evidence"]["before"]["name"],
        "filenameonly-amber-shot.png"
    );
    assert_eq!(
        search(&a, json!({"query":" cAmErA caPTUre "}), None),
        json!([fresh, unrelated, archived])
    );
    let query = "  ЁлКа  ";
    assert_eq!(
        search(&a, json!({"query":query}), None),
        json!([fresh, archived])
    );
    for (offset, row) in [(0, json!([fresh])), (1, json!([archived])), (2, json!([]))] {
        assert_eq!(
            search(&a, json!({"query":query,"offset":offset,"limit":1}), None),
            row
        );
    }
    assert_eq!(
        search(&a, json!({"query":"\t\n","limit":2,"offset":1}), None),
        json!([fresh, unrelated])
    );
    for term in [
        "pathonly-wooden-tower",
        "filenameonly-amber-shot",
        "checkonly-verification",
        "missingonly-render",
        "УНИКАЛЬНАЯ ЗАРЯ",
    ] {
        assert_eq!(search(&a, json!({"query":term}), None), json!([]));
    }
    assert_eq!(search(&b, json!({"query":query}), None), json!([foreign]));
    for (args, why) in [
        (json!({"query":"ё".repeat(501)}), "query is too long"),
        (json!({"limit":0}), "limit must be"),
        (json!({"limit":501}), "limit must be"),
        (json!({"offset":-1}), "nonnegative integer"),
        (json!({"projectId":b.id}), "Unknown argument"),
    ] {
        search(&a, args, Some(why));
    }
    assert!(crate::viewer_inspect::same_object(
        &stamp,
        &fs::metadata(&index).unwrap()
    ));
}

const HANDOFF_PREPARE: &str = "guided_handoff_prepare";
const HANDOFF_INSPECT: &str = "guided_handoff_inspect";

fn texture_handoff_args(s: &Scope, card: &str) -> J {
    let context = call(s, "guided_workflow_get", json!({"id":card}), None);
    let texture = &context["textureHandoffInspection"];
    assert_eq!(texture["tool"], HANDOFF_INSPECT);
    assert_eq!(texture["prepareTool"], HANDOFF_PREPARE);
    assert_eq!(texture["byteVerification"], "notChecked");
    assert_eq!(
        texture["groupKeys"],
        json!(["head", "upper_body", "lower_body"])
    );
    let mut args = texture["commonArguments"].clone();
    args["group"] = json!("head");
    args
}

#[test]
fn scoped_texture_handoff_prepare_over_stdio_materializes_one_group_and_reuses_it() {
    use crate::production::{self as p, Face, Slot, texture_handoff_fixture};
    let (_temp, view, route) = texture_handoff_fixture();
    let s = Scope {
        root: view.root.clone(),
        id: view.project.clone(),
    };
    let character = s.root.join("characters").join(&view.card);
    let run = route.group_run().unwrap();
    let spec = rpc(&s, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == HANDOFF_PREPARE)
        .unwrap()
        .clone();
    assert_eq!(
        spec["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true})
    );
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        spec["inputSchema"]["required"],
        json!([
            "projectId",
            "id",
            "expectedRevision",
            "expectedPartitionSha256"
        ])
    );
    let args = texture_handoff_args(&s, &view.card);
    assert_eq!(args["expectedPartitionSha256"], run.manifest.sha256);
    let before = hashes(&s.root);
    let inspect = call(&s, HANDOFF_INSPECT, args.clone(), None);
    assert!(inspect["inputsReady"].as_bool().unwrap());
    assert_eq!(inspect["localPackage"]["status"], "missing");
    assert_eq!(hashes(&s.root), before);
    let prepared = call(&s, HANDOFF_PREPARE, args.clone(), None);
    assert_eq!(prepared["projectId"], s.id);
    assert_eq!(prepared["characterId"], view.card);
    assert_eq!(prepared["group"], "head");
    assert_eq!(prepared["currentStepKey"], "texture-references");
    assert_eq!(prepared["partitionSha256"], run.manifest.sha256);
    assert_eq!(prepared["workflowRevision"], route.revision);
    assert_eq!(prepared["deliveryVerification"], "notChecked");
    assert_eq!(prepared["stageAdvanced"], false);
    let package = &prepared["localPackage"];
    let lineage = inspect["localPackage"]["lineage"].as_str().unwrap();
    assert_eq!(package["status"], "verified");
    assert_eq!(package["lineage"], lineage);
    let directory = format!("characters/{}/texture-handoffs/head-{lineage}", view.card);
    assert_eq!(package["directory"], directory);
    let path = s.root.join(&directory);
    let front = route.get(Slot::Texture(0, Face::Front)).unwrap();
    let back = route.get(Slot::Texture(0, Face::Back)).unwrap();
    let files_expected = [
        ("group-model", "head.fbx".into(), &run.groups[0].model),
        (
            "front-paint",
            format!("front-paint-reference.{}", front.extension),
            front,
        ),
        (
            "back-paint",
            format!("back-paint-reference.{}", back.extension),
            back,
        ),
    ];
    let after = hashes(&s.root);
    assert_eq!(after.len(), before.len() + 5); // parent, package, three files
    assert!(
        before
            .iter()
            .all(|(path, stamp)| after.get(path) == Some(stamp))
    );
    let returned = package["files"].as_array().unwrap();
    assert_eq!(returned.len(), 3);
    for (row, (role, name, a)) in returned.iter().zip(files_expected) {
        assert_eq!(
            *row,
            json!({"role":role,"name":name,"sha256":a.sha256,"bytes":a.bytes,"format":a.extension})
        );
        assert_eq!(
            fs::read(path.join(&name)).unwrap(),
            fs::read(a.path(&character)).unwrap()
        );
    }
    assert_eq!(p::Route::open(&character).unwrap(), route);
    let mut sibling = args.clone();
    sibling["group"] = json!("upper_body");
    let pending = call(&s, HANDOFF_INSPECT, sibling.clone(), None);
    assert_eq!(pending["files"][1]["reviewStatus"], "pending");
    assert_eq!(pending["files"][2]["reviewStatus"], "pending");
    call(&s, HANDOFF_PREPARE, sibling, Some("Accept upper_body"));
    // rpc starts a new --project-mcp process each time when using the real
    // QA binary. The same native UI Open operation sees the identical package.
    let stamp = fs::metadata(path.join("head.fbx")).unwrap();
    for _ in 0..2 {
        assert_eq!(call(&s, HANDOFF_PREPARE, args.clone(), None), prepared);
        let current = fs::metadata(path.join("head.fbx")).unwrap();
        assert!(crate::viewer_inspect::same_object(&stamp, &current));
    }
    let (ui, guards) = view
        .prepare_texture_group_package(0, &run.manifest.sha256, Some(lineage))
        .unwrap();
    assert_eq!(ui.directory, path);
    assert_eq!(ui.lineage, lineage);
    drop(guards);
    assert_eq!(hashes(&s.root), after);
    let verified = call(&s, HANDOFF_INSPECT, args.clone(), None);
    assert_eq!(
        verified["localPackage"],
        json!({"status":"verified","lineage":lineage})
    );

    // A separate human action increments the route revision without
    // invalidating the accepted pair and lineage of this selected group.
    let mut adjacent = view.clone();
    adjacent.texture_group = Some("upper_body".into());
    let slot = Slot::Texture(1, Face::Front);
    let (i, a) = route.pending_texture(slot).unwrap();
    let updated = adjacent
        .accept_texture_version(slot, i, &a.sha256, &run.manifest.sha256)
        .unwrap();
    let current_tree = hashes(&s.root);
    call(&s, HANDOFF_PREPARE, args, Some("revision changed"));
    let fresh = texture_handoff_args(&s, &view.card);
    assert_eq!(fresh["expectedRevision"], updated.revision);
    assert_eq!(
        call(&s, HANDOFF_PREPARE, fresh, None)["localPackage"],
        *package
    );
    assert_eq!(hashes(&s.root), current_tree);
}

#[test]
fn scoped_texture_handoff_directory_is_separate_and_reissues_only_exact_approved_bytes() {
    use crate::production::{self as p, texture_handoff_fixture};
    let (_tmp,view,route)=texture_handoff_fixture();
    let s=Scope{root:view.root.clone(),id:view.project.clone()};
    let card=s.root.join("characters").join(&view.card);
    let args=texture_handoff_args(&s,&view.card);
    let tool="guided_handoff_export_directory";
    let initial=call(&s,HANDOFF_INSPECT,args.clone(),None);
    assert!(initial.get("textureDirectoryExport").is_none());
    assert!(!card.join("texture-group-deliveries").exists());
    let prepared=call(&s,HANDOFF_PREPARE,args.clone(),None);
    let folder=s.root.join(prepared["localPackage"]["directory"].as_str().unwrap());
    let d=call(&s,HANDOFF_INSPECT,args,None)["textureDirectoryExport"]["arguments"].clone();
    assert_eq!(d["mode"],"texture-group");
    for (key,value,why) in [
        ("expectedReceiptSha256",json!("0".repeat(64)),"changed"),
        ("expectedRevision",json!(route.revision+1),"revision changed"),
        ("group",json!("unknown_group"),"exact group"),
        ("destination",json!("../not-an-export"),"Unknown argument: destination"),
    ]{
        let before=hashes(&s.root);
        let mut wrong=d.clone(); wrong[key]=value;
        call(&s,tool,wrong,Some(why));
        assert_eq!(hashes(&s.root),before);
    }
    let returned=call(&s,tool,d.clone(),None);
    assert_eq!(returned["status"],"materialized-exact");
    assert_eq!(returned["stageAdvanced"],false);
    let delivered=s.root.join(returned["packageDirectory"].as_str().unwrap());
    assert_ne!(delivered,folder);
    assert!(delivered.starts_with(card.join("texture-group-deliveries")));
    let members=returned["files"].as_array().unwrap();
    assert_eq!(members.len(),3);
    for m in members {
        let name=m["name"].as_str().unwrap();
        assert_eq!(fs::read(delivered.join(name)).unwrap(),fs::read(folder.join(name)).unwrap());
    }
    assert_eq!(p::Route::open(&card).unwrap(),route);
    let manifest: J=serde_json::from_slice(&fs::read(delivered.join("handoff.json")).unwrap()).unwrap();
    assert_eq!(manifest["kind"],"stage9-texture-group-delivery");
    assert_eq!(manifest["lineage"],d["expectedReceiptSha256"]);
    let before=hashes(&s.root);
    let again=call(&s,tool,d.clone(),None);
    assert_eq!(again["status"],"already-intact");
    assert_eq!(again["receiptSha256"],returned["receiptSha256"]);
    assert_eq!(hashes(&s.root),before);
    let member=members[1]["name"].as_str().unwrap();
    let saved=fs::read(folder.join(member)).unwrap();
    fs::write(folder.join(member),b"damaged input package").unwrap();
    let bad_source=hashes(&s.root);
    call(&s,tool,d.clone(),Some("missing or changed"));
    assert_eq!(hashes(&s.root),bad_source);
    fs::write(folder.join(member),saved).unwrap();
    fs::write(delivered.join(member),b"damaged published copy").unwrap();
    let bad_copy=hashes(&s.root);
    call(&s,tool,d,Some("No files were overwritten"));
    assert_eq!(hashes(&s.root),bad_copy);
}

#[test]
fn scoped_texture_handoff_batch_preflights_whole_partition_and_reuses_every_package() {
    use crate::production::{self as p, Face, Slot, texture_handoff_fixture};
    let (_temp,mut view,mut route)=texture_handoff_fixture();
    let s=Scope{root:view.root.clone(),id:view.project.clone()};
    let character=s.root.join("characters").join(&view.card);
    let keys=["head","upper_body","lower_body"];
    let partition=route.group_run().unwrap().manifest.sha256.clone();
    let args=||call(&s,"guided_workflow_get",json!({"id":view.card}),None)
        ["textureHandoffInspection"]["batchPreparationArguments"].clone();
    let inspect=||call(&s,"guided_workflow_get",json!({"id":view.card}),None)
        ["textureHandoffInspection"]["batchInspectionArguments"].clone();
    let initial=args();
    let initial_inspect=inspect();
    assert_eq!(initial["allGroups"],true);
    assert_eq!(initial["expectedPartitionSha256"],partition);
    let before=hashes(&s.root);
    let check=call(&s,"guided_handoff_inspect",initial_inspect.clone(),None);
    assert_eq!(check["readyForPreparation"],false);
    assert_eq!(check["blockedGroupKeys"],json!(["upper_body","lower_body"]));
    assert!(check.get("batchPrepare").is_none());
    assert_eq!(check["groups"][0]["localPackage"]["status"],"missing");
    call(&s,HANDOFF_PREPARE,initial.clone(),Some("upper_body, lower_body"));
    let mut both=initial.clone();
    both["group"]=json!("head");
    call(&s,HANDOFF_PREPARE,both,Some("not both"));
    assert_eq!(hashes(&s.root),before);
    for (n,key) in keys.iter().enumerate().skip(1){
        view.texture_group=Some((*key).into());
        for face in [Face::Front,Face::Back]{
            let slot=Slot::Texture(n as u8,face);
            let (i,a)=route.pending_texture(slot).unwrap();
            route=view.accept_texture_version(slot,i,&a.sha256,&partition).unwrap();
            view.revision=route.revision;
        }
    }
    let fresh=args();
    assert_eq!(fresh["expectedRevision"],route.revision);
    let fresh_inspect=inspect();
    call(&s,HANDOFF_PREPARE,initial,Some("revision changed"));
    call(&s,"guided_handoff_inspect",initial_inspect,Some("revision changed"));
    let mut mixed=fresh_inspect.clone();
    mixed["group"]=json!("head");
    call(&s,"guided_handoff_inspect",mixed,Some("not both"));
    let target=route.get(Slot::Texture(2,Face::Back)).unwrap().path(&character);
    let pristine=fs::read(&target).unwrap();
    let mut damaged=pristine.clone();
    damaged[0]^=1;
    fs::write(&target,&damaged).unwrap();
    let bad=hashes(&s.root);
    call(&s,HANDOFF_PREPARE,fresh.clone(),Some("lower_body"));
    assert_eq!(hashes(&s.root),bad);
    assert!(!character.join("texture-handoffs").exists());
    fs::write(&target,&pristine).unwrap();
    let ready_before=hashes(&s.root);
    let ready=call(&s,"guided_handoff_inspect",fresh_inspect.clone(),None);
    assert_eq!(ready["readyForPreparation"],true);
    assert_eq!(ready["batchPrepare"]["arguments"],fresh);
    assert_eq!(hashes(&s.root),ready_before);
    let result=call(&s,HANDOFF_PREPARE,fresh.clone(),None);
    assert_eq!(result["status"],"verified");
    assert_eq!(result["verifiedCount"],3);
    assert_eq!(result["stageAdvanced"],false);
    assert_eq!(p::Route::open(&character).unwrap(),route);
    let groups=result["groups"].as_array().unwrap();
    assert_eq!(groups.len(),3);
    for (n,(row,key)) in groups.iter().zip(keys).enumerate(){
        assert_eq!(row["group"],key);
        let package=&row["localPackage"];
        let directory=s.root.join(package["directory"].as_str().unwrap());
        let group=&route.group_run().unwrap().groups[n];
        assert_eq!(package["files"][0]["sha256"],group.model.sha256);
        for (i,a) in [&group.model,route.get(Slot::Texture(n as u8,Face::Front)).unwrap(),
            route.get(Slot::Texture(n as u8,Face::Back)).unwrap()].into_iter().enumerate(){
            let file=directory.join(package["files"][i]["name"].as_str().unwrap());
            assert_eq!(fs::read(file).unwrap(),fs::read(a.path(&character)).unwrap());
        }
    }
    let parked=hashes(&s.root);
    assert_eq!(call(&s,HANDOFF_PREPARE,fresh.clone(),None),result);
    let inspect_export=call(&s,"guided_handoff_inspect",fresh_inspect.clone(),None);
    let delivery=inspect_export["batchDirectoryExport"]["arguments"].clone();
    assert_eq!(delivery["mode"],"texture-groups");
    let mut forged=delivery.clone();
    forged["expectedReceiptSha256"]=json!("0".repeat(64));
    let export_tool="guided_handoff_export_directory";
    call(&s,export_tool,forged,Some("receipt changed"));
    assert_eq!(hashes(&s.root),parked);
    let copied=call(&s,export_tool,delivery.clone(),None);
    assert_eq!(copied["verifiedCount"],3);
    assert_eq!(copied["status"],"verified");
    for (row,key) in copied["groups"].as_array().unwrap().iter().zip(keys){
        assert_eq!(row["group"],key);
        assert_eq!(row["status"],"materialized-exact");
    }
    let parked=hashes(&s.root);
    let repeated=call(&s,export_tool,delivery.clone(),None);
    assert_eq!(repeated["verifiedCount"],3);
    assert!(repeated["groups"].as_array().unwrap().iter().all(|v|v["status"]=="already-intact"));

    assert_eq!(hashes(&s.root),parked);
    let last=&groups[2]["localPackage"];
    let dir=s.root.join(last["directory"].as_str().unwrap());
    let model=dir.join(last["files"][0]["name"].as_str().unwrap());
    fs::write(&model,b"damaged third saved package").unwrap();
    let parked_bad=hashes(&s.root);
    let check=call(&s,"guided_handoff_inspect",fresh_inspect,None);
    assert!(check.get("batchDirectoryExport").is_none());
    call(&s,export_tool,delivery,Some("Verify every prepared texture group"));
    assert_eq!(check["blockedGroupKeys"],json!(["lower_body"]));
    assert_eq!(check["groups"][0]["localPackage"]["status"],"verified");
    assert_eq!(check["groups"][2]["localPackage"]["status"],"unverified");
    assert!(check.get("batchPrepare").is_none());
    call(&s,HANDOFF_PREPARE,fresh,Some("lower_body"));
    assert_eq!(hashes(&s.root),parked_bad);
}

#[test]
fn scoped_texture_handoff_prepare_over_stdio_refuses_stale_or_damaged_data_without_repair() {
    use crate::production::{self as p, Face, Slot, texture_handoff_fixture};
    let (_temp, mut view, route) = texture_handoff_fixture();
    let s = Scope {
        root: view.root.clone(),
        id: view.project.clone(),
    };
    let args = texture_handoff_args(&s, &view.card);
    let character = s.root.join("characters").join(&view.card);
    let parent = character.join("texture-handoffs");
    let run = route.group_run().unwrap();
    let back = Slot::Texture(0, Face::Back);
    let refuse = |request, why| {
        let before = hashes(&s.root);
        call(&s, HANDOFF_PREPARE, request, Some(why));
        assert_eq!(hashes(&s.root), before);
    };
    for (key, value, why) in [
        ("projectId", json!("project-Another"), "does not match"),
        ("id", json!("character-DDEEFF"), "Character not found"),
        ("id", json!("../cast"), "exact native character card"),
        (
            "expectedRevision",
            json!(route.revision - 1),
            "revision changed",
        ),
        (
            "expectedPartitionSha256",
            json!("0".repeat(64)),
            "partition changed",
        ),
        (
            "expectedPartitionSha256",
            json!("F".repeat(64)),
            "partition SHA-256",
        ),
        ("group", json!("../head"), "exact group key"),
        ("group", json!("other_group"), "exact group in"),
        ("group", json!("upper_body"), "Accept upper_body"),
        ("path", json!(character), "Unknown argument"),
        ("destination", json!("never/expose"), "Unknown argument"),
    ] {
        let mut invalid = args.clone();
        invalid[key] = value;
        refuse(invalid, why);
    }
    for (key,why) in [("group","explicitly set allGroups"),("expectedPartitionSha256","Missing argument")] {
        let mut missing = args.clone();
        missing.as_object_mut().unwrap().remove(key).unwrap();
        refuse(missing, why);
    }
    let index = character.join(p::INDEX);
    let initial = fs::read(&index).unwrap();
    let mut wrong: J = serde_json::from_slice(&initial).unwrap();
    wrong["completed"] = 7.into();
    wrong["items"]
        .as_object_mut()
        .unwrap()
        .retain(|slot, _| !slot.starts_with("texture-reference"));
    wrong.as_object_mut().unwrap().remove("texture_approvals");
    fs::write(&index, serde_json::to_vec(&wrong).unwrap()).unwrap();
    assert!(
        call(&s, "guided_workflow_get", json!({"id":view.card}), None)
            .get("textureHandoffInspection")
            .is_none()
    );
    refuse(
        args.clone(),
        "requires the active Prepare texture references stage",
    );
    fs::write(&index, &initial).unwrap();

    for (a, why) in [
        (&run.manifest, "component partition failed its SHA-256"),
        (&run.groups[0].model, "Could not verify or prepare"),
        (&run.groups[0].front, "Could not verify or prepare"),
        (route.get(back).unwrap(), "Could not verify or prepare"),
    ] {
        let path = a.path(&character);
        let original = fs::read(&path).unwrap();
        let mut corrupt = original.clone();
        corrupt[0] ^= 1;
        fs::write(&path, &corrupt).unwrap();
        refuse(args.clone(), why);
        assert!(!parent.exists());
        fs::write(&path, original).unwrap();
    }
    let result = call(&s, HANDOFF_PREPARE, args.clone(), None);
    let package = s
        .root
        .join(result["localPackage"]["directory"].as_str().unwrap());
    let model_path = package.join("head.fbx");
    let original = fs::read(&model_path).unwrap();
    let mut corrupt = original.clone();
    corrupt[0] ^= 1;
    fs::write(&model_path, &corrupt).unwrap();
    assert_eq!(
        call(&s, HANDOFF_INSPECT, args.clone(), None)["localPackage"]["status"],
        "unverified"
    );
    refuse(args.clone(), "No package was replaced");
    assert_eq!(fs::read(&model_path).unwrap(), corrupt);
    fs::write(&model_path, &original).unwrap();
    let extra = package.join("extra");
    fs::write(&extra, b"not a package member").unwrap();
    refuse(args.clone(), "No package was replaced");
    fs::remove_file(extra).unwrap();
    #[cfg(unix)]
    {
        let external = tempfile::tempdir().unwrap();
        let external = external.path().join("lookalike");
        fs::rename(&package, &external).unwrap();
        std::os::unix::fs::symlink(&external, &package).unwrap();
        refuse(args.clone(), "No package was replaced");
        fs::remove_file(&package).unwrap();
        fs::rename(&external, &package).unwrap();
    }
    // Re-approval of a historical Back changes the exact lineage. It cannot
    // overwrite the old package or silently accept a pending reference.
    let older = serde_json::from_slice::<J>(&initial).unwrap()["items"][&back.key()][0]["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let pin = view.texture_history_lineage(back).unwrap();
    let reopened = view
        .restore_view_version(back, 0, &older, Some(&pin))
        .unwrap();
    view.revision = reopened.revision;
    refuse(args, "revision changed");
    let fresh = texture_handoff_args(&s, &view.card);
    refuse(fresh, "Accept head");
    let (i, a) = reopened.pending_texture(back).unwrap();
    view.accept_texture_version(back, i, &a.sha256, &run.manifest.sha256)
        .unwrap();
    let newest = texture_handoff_args(&s, &view.card);
    let result2 = call(&s, HANDOFF_PREPARE, newest, None);
    assert_ne!(
        result2["localPackage"]["directory"],
        result["localPackage"]["directory"]
    );
    assert_ne!(
        result2["localPackage"]["lineage"],
        result["localPackage"]["lineage"]
    );
    assert_eq!(result2["localPackage"]["files"][2]["sha256"], older);
    assert_eq!(fs::read(&model_path).unwrap(), original);
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);
}

const MODEL_IMPORT: &str = "asset_job_model_import";

fn module_registration_fixture(
    temp: &Path,
) -> (
    Scope,
    projects::Project,
    crate::asset_studio_jobs::Draft,
    PathBuf,
    J,
) {
    use crate::asset_studio_jobs::catalog::image_roles::readiness;
    let (project, draft, model) = readiness::module_fixture(temp);
    let s = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let get = call(
        &s,
        "asset_job_get",
        json!({"projectId":s.id,"id":draft.id}),
        None,
    );
    let mut args =
        json!({"projectId":s.id,"id":draft.id,"expectedRevision":get["workflow"]["revision"]});
    let export = call(&s, "asset_job_photos_export", args.clone(), None);
    assert!(export["sheetMap"].is_null()); // Module-only package.
    let path = "production-model-inbox/model.glb";
    fs::create_dir(s.root.join("production-model-inbox")).unwrap();
    fs::copy(&model, s.root.join(path)).unwrap();
    args["itemId"] = export["entries"][0]["itemId"].clone();
    args["operationId"] = export["operationId"].clone();
    args["paths"] = json!([path]);
    args["expectedSha256"] = json!(format!("{:x}", Sha256::digest(fs::read(&model).unwrap())));
    (s, project, draft, model, args)
}

const RETURN_MAP: &str = "asset_job_return_map";

fn register_for_map(s: &Scope, args: &J) -> J {
    let source = call(s, MODEL_IMPORT, args.clone(), None);
    json!({
        "projectId":s.id, "id":args["id"], "expectedRevision":args["expectedRevision"],
        "stage":"geometry","operationId":args["operationId"],"itemId":args["itemId"],
        "artifactIds":[source["source"]["id"]]
    })
}

const RETURN_SUBMIT: &str = "asset_job_return_submit";

fn register_for_submit(s: &Scope, args: &J) -> J {
    let query = register_for_map(s, args);
    let mapping = call(s, RETURN_MAP, query, None);
    let row = &mapping["rows"][0];
    json!({"projectId":s.id,"id":args["id"],"stage":"geometry",
        "expectedRevision":mapping["workflowRevision"],"operationId":mapping["operationId"],
        "assignments":[{"itemId":row["itemId"],"artifactId":row["artifactId"]}]})
}

fn check_unchanged_submit(s: &Scope, req: &J, reason: Option<&str>) -> J {
    let before = hashes(&s.root);
    let result = call(s, RETURN_SUBMIT, req.clone(), reason);
    assert_eq!(hashes(&s.root), before);
    result
}

fn review_submitted(
    s: &Scope,
    decision: crate::asset_studio_jobs::catalog::Decision,
) -> crate::asset_studio_jobs::Draft {
    use crate::asset_studio_jobs::{self as jobs, catalog::image_roles::module_return as m};
    let draft = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    assert_eq!(draft.stage, jobs::Stage::Geometry);
    let key = m::rows(&s.root, &s.id, &draft)
        .unwrap()
        .remove(0)
        .review
        .unwrap();
    let shown = m::preview(&s.root, &s.id, &draft, &key).unwrap();
    assert!(shown.model.triangles > 0);
    m::review_pending(&s.root, &s.id, &draft, &key, decision).unwrap()
}

#[test]
fn scoped_module_submit_over_stdio_enters_human_review_and_replays_only_at_current_revision() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::{Decision, image_roles::module_return as m},
    };
    let t = tempfile::tempdir().unwrap();
    let (s, project, draft, model, mut args) = module_registration_fixture(t.path());
    let tools = rpc(&s, "tools/list", json!({}));
    let spec = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == RETURN_SUBMIT)
        .unwrap();
    assert_eq!(spec["annotations"]["readOnlyHint"], false);
    let shape = &spec["inputSchema"]["properties"]["assignments"];
    assert_eq!(shape["maxItems"], 4);
    let geometry = spec["inputSchema"]["oneOf"].as_array().unwrap().iter()
        .find(|branch| branch["properties"]["stage"]["const"] == "geometry").unwrap();
    assert_eq!(geometry["properties"]["assignments"]["maxItems"], 1);
    assert_eq!(shape["items"]["additionalProperties"], false);
    let mut req = register_for_submit(&s, &args);
    let mut two = req.clone();
    two["assignments"] = json!([req["assignments"][0], req["assignments"][0]]);
    check_unchanged_submit(&s, &two, Some("assignment"));
    let source = req["assignments"][0]["artifactId"].clone();
    let index = || projects::read_json::<J>(&s.root.join(jobs::INDEX)).unwrap();
    let revision = || jobs::get(&s.root, &s.id, &draft.id).unwrap()["workflow"]["revision"].clone();
    let path = |id: &J| {
        s.root
            .join(m::STORE)
            .join(&draft.id)
            .join(req["assignments"][0]["itemId"].as_str().unwrap())
            .join(format!("{}.glb", id.as_str().unwrap()))
    };
    let inbox = s.root.join("production-model-inbox/model.glb");
    fs::remove_file(&inbox).unwrap();
    let before = index();
    let reply = call(&s, RETURN_SUBMIT, req.clone(), None);
    assert_eq!(reply["workflowRevision"], revision());
    assert_ne!(reply["workflowRevision"], req["expectedRevision"]);
    assert_eq!(reply["duplicates"], json!([]));
    assert_eq!(reply["candidateIds"].as_array().unwrap().len(), 1);
    let id = &reply["candidateIds"][0];
    assert_ne!(*id, source);
    assert_eq!(fs::read(path(&source)).unwrap(), fs::read(&model).unwrap());
    assert_eq!(fs::read(path(id)).unwrap(), fs::read(&model).unwrap());
    let mut after = index();
    let records = after["drafts"][0]
        .as_object_mut()
        .unwrap()
        .remove("moduleReturns")
        .unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["id"], *id);
    assert_eq!(records[0]["status"], "pending");
    assert!(records[0].get("review").is_none());
    assert_eq!(after, before);

    check_unchanged_submit(&s, &req, Some("workflow changed"));
    req["expectedRevision"] = revision();
    let duplicate = |req: &J, id: &J| {
        let replay = check_unchanged_submit(&s, req, None);
        assert_eq!(replay["candidateIds"], json!([]));
        assert_eq!(
            replay["duplicates"],
            json!([{"artifactId":req["assignments"][0]["artifactId"],
            "itemId":req["assignments"][0]["itemId"],"candidateId":id}])
        );
    };
    duplicate(&req, id);
    let backup_dir = t.path().join("backups");
    fs::create_dir(&backup_dir).unwrap();
    let backup = project.backup(&backup_dir).unwrap();
    let restored = projects::Library::at(t.path().join("restored"))
        .restore(&backup)
        .unwrap();
    let copy = jobs::open_drafts(&restored.root, &restored.info.id)
        .unwrap()
        .remove(0);
    let key = m::rows(&restored.root, &restored.info.id, &copy)
        .unwrap()
        .remove(0)
        .review
        .unwrap();
    assert_eq!(
        m::preview(&restored.root, &restored.info.id, &copy, &key)
            .unwrap()
            .model
            .bytes
            .as_slice(),
        fs::read(&model).unwrap()
    );

    // A new photo operation invalidates the old request. A newly registered
    // source with identical input lineage still resolves to the same candidate.
    fs::copy(&model, &inbox).unwrap();
    let export = call(
        &s,
        "asset_job_photos_export",
        json!({"projectId":s.id,"id":draft.id,"expectedRevision":revision()}),
        None,
    );
    check_unchanged_submit(&s, &req, Some("operationId"));
    args["operationId"] = export["operationId"].clone();
    args["expectedRevision"] = revision();
    req = register_for_submit(&s, &args);
    assert_ne!(req["assignments"][0]["artifactId"], source);
    duplicate(&req, id);
    review_submitted(&s, Decision::Reject);
    req["expectedRevision"] = revision();
    let retry = call(&s, RETURN_SUBMIT, req.clone(), None);
    let second = &retry["candidateIds"][0];
    assert_ne!(second, id);
    review_submitted(&s, Decision::Accept);
    req["expectedRevision"] = revision();
    duplicate(&req, second);
    assert_eq!(
        index()["drafts"][0]["moduleReturns"][0]["status"],
        "rejected"
    );
    assert_eq!(
        index()["drafts"][0]["moduleReturns"][1]["status"],
        "accepted"
    );
}

#[test]
fn scoped_module_submit_over_stdio_cannot_redirect_or_replace_a_current_model() {
    use crate::asset_studio_jobs::catalog::{Decision, image_roles::module_return as m};
    let t = tempfile::tempdir().unwrap();
    let (s, _, draft, model, mut args) = module_registration_fixture(t.path());
    let mut req = register_for_submit(&s, &args);
    let check = |bad: &J, why: &str| {
        check_unchanged_submit(&s, bad, Some(why));
    };
    let assignment = &req["assignments"][0];
    let artifact = &assignment["artifactId"];
    let item = &assignment["itemId"];
    for (key, value, why) in [
        ("projectId", json!("project-OtherProject"), "does not match"),
        ("id", json!("another"), "not found"),
        (
            "operationId",
            json!(uuid::Uuid::new_v4()),
            "No registered source",
        ),
        ("stage", json!("material"), "geometry stage"),
        ("assignments", json!([]), "one exact"),
        ("assignments", json!([assignment, assignment]), "one exact"),
        (
            "assignments",
            json!([{"artifactId":artifact,"itemId":uuid::Uuid::new_v4()}]),
            "No registered source",
        ),
        (
            "assignments",
            json!([{"artifactId":uuid::Uuid::new_v4(),"itemId":item}]),
            "No registered source",
        ),
        (
            "assignments",
            json!([{"artifactId":artifact,"itemId":item,"approved":true}]),
            "one exact",
        ),
        ("path", json!("manual.glb"), "Unknown argument"),
    ] {
        let mut bad = req.clone();
        bad[key] = value;
        check(&bad, why);
    }
    let held = projects::lease(&s.root, ".asset-studio-jobs.lock").unwrap();
    check(&req, "Cannot lock");
    drop(held);
    let path = |id: &J| {
        s.root
            .join(m::STORE)
            .join(&draft.id)
            .join(args["itemId"].as_str().unwrap())
            .join(format!("{}.glb", id.as_str().unwrap()))
    };
    let source_path = path(artifact);
    let original = fs::read(&model).unwrap();
    fs::write(&source_path, b"corrupt").unwrap();
    check(&req, "registered GLB failed");
    fs::write(&source_path, &original).unwrap();

    // Change the position of one vertex, retaining a valid textured model.
    let mut other = original.clone();
    let offset = 28 + u32::from_le_bytes(other[12..16].try_into().unwrap()) as usize + 12;
    other[offset..offset + 4].copy_from_slice(&0.75_f32.to_le_bytes());
    fs::write(s.root.join("production-model-inbox/model.glb"), &other).unwrap();
    let reply = call(&s, RETURN_SUBMIT, req.clone(), None);
    let pending = path(&reply["candidateIds"][0]);
    assert_eq!(fs::read(&pending).unwrap(), original);
    req["expectedRevision"] = reply["workflowRevision"].clone();
    fs::write(&pending, b"damaged").unwrap();
    check(&req, "current return failed");
    fs::write(&pending, original).unwrap();
    args["expectedRevision"] = req["expectedRevision"].clone();
    args["expectedSha256"] = json!(format!("{:x}", Sha256::digest(&other)));
    let mut conflict = register_for_submit(&s, &args);
    check(&conflict, "different current");
    review_submitted(&s, Decision::Accept);
    conflict["expectedRevision"] = crate::asset_studio_jobs::get(&s.root, &s.id, &draft.id)
        .unwrap()["workflow"]["revision"]
        .clone();
    check(&conflict, "different current");
}

#[test]
fn scoped_module_submit_over_stdio_preserves_previous_approval_after_side_replacement() {
    use crate::asset_studio_jobs::{
        self as jobs, Stage,
        catalog::{
            Decision,
            image_roles::{candidate, request},
        },
    };
    let t = tempfile::tempdir().unwrap();
    let (s, _, draft, _, mut args) = module_registration_fixture(t.path());
    let submit = register_for_submit(&s, &args);
    call(&s, RETURN_SUBMIT, submit.clone(), None);
    let accepted = review_submitted(&s, Decision::Accept);
    let records = || {
        projects::read_json::<J>(&s.root.join(jobs::INDEX)).unwrap()["drafts"][0]["moduleReturns"]
            .clone()
    };
    let old = records()[0].clone();
    assert_eq!(old["active"], true);
    let images = jobs::set_stage(&s.root, &s.id, &accepted, Stage::Images).unwrap();
    let target = request::Target {
        item_id: serde_json::from_value(args["itemId"].clone()).unwrap(),
        role: "image:side".into(),
    };
    let (shown, _) = candidate::open(&s.root, &s.id, &images, target).unwrap();
    let side = t.path().join("new-side.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([55, 9, 15, 255]))
        .save(&side)
        .unwrap();
    let result = candidate::import(&s.root, &s.id, &images, &shown, &side).unwrap();
    let key = result.card.latest.unwrap().key;
    let changed = candidate::review_pending(
        &s.root,
        &s.id,
        &result.draft,
        &shown,
        &key,
        Decision::Accept,
    )
    .unwrap()
    .0;
    jobs::set_stage(&s.root, &s.id, &changed, Stage::Geometry).unwrap();
    args["expectedRevision"] =
        jobs::get(&s.root, &s.id, &draft.id).unwrap()["workflow"]["revision"].clone();
    args["operationId"] = call(
        &s,
        "asset_job_photos_export",
        json!({"projectId":s.id,"id":draft.id,"expectedRevision":args["expectedRevision"]}),
        None,
    )["operationId"]
        .clone();
    let fresh = register_for_submit(&s, &args);
    let reply = call(&s, RETURN_SUBMIT, fresh, None);
    assert_eq!(reply["candidateIds"].as_array().unwrap().len(), 1);
    let rows = records();
    assert_eq!(rows[0], old);
    assert_eq!(rows[1]["status"], "pending");
    assert_eq!(rows[1]["sha256"], old["sha256"]);
    assert_ne!(rows[1]["lineageSha256"], old["lineageSha256"]);
    review_submitted(&s, Decision::Reject);
    assert_eq!(records()[0], old);
}

#[test]
fn scoped_module_map_over_stdio_reports_the_owner_but_never_changes_review() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::{Decision, image_roles::module_return as m},
    };
    let t = tempfile::tempdir().unwrap();
    let (s, _, mut draft, model, args) = module_registration_fixture(t.path());
    let tools = rpc(&s, "tools/list", json!({}));
    let spec = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == RETURN_MAP)
        .unwrap();
    assert_eq!(spec["annotations"]["readOnlyHint"], true);
    assert_eq!(spec["annotations"]["idempotentHint"], true);
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        spec["inputSchema"]["properties"]["artifactIds"]["maxItems"],
        1
    );
    let mut query = register_for_map(&s, &args);
    let target = m::rows(&s.root, &s.id, &draft)
        .unwrap()
        .remove(0)
        .binding
        .unwrap();
    let revision = || {
        jobs::get(&s.root, &s.id, args["id"].as_str().unwrap()).unwrap()["workflow"]["revision"]
            .clone()
    };
    let check = |query: &J, blocker: Option<&str>| {
        let before = hashes(&s.root);
        let result = call(&s, RETURN_MAP, query.clone(), None);
        assert_eq!(result["requiresMapping"], false);
        assert_eq!(result["workflowRevision"], query["expectedRevision"]);
        assert_eq!(result["operationId"], query["operationId"]);
        let candidates = if blocker.is_some() {
            json!([])
        } else {
            json!([{"itemId":query["itemId"]}])
        };
        assert_eq!(
            result["rows"],
            json!([{
                "artifactId":query["artifactIds"][0],"itemId":query["itemId"],
                "candidates":candidates, "blocked":blocker.is_some(), "blocker":blocker
            }])
        );
        assert!(!result.to_string().contains("model.glb"));
        assert_eq!(hashes(&s.root), before);
    };
    // Neither the original inbox file nor a project lease is necessary.
    fs::remove_file(s.root.join("production-model-inbox/model.glb")).unwrap();
    fs::remove_file(s.root.join(".asset-studio-jobs.lock")).unwrap();
    check(&query, None);
    let held = projects::lease(&s.root, ".asset-studio-jobs.lock").unwrap();
    check(&query, None);
    drop(held);
    for (decision, blocker) in [
        (Decision::Reject, None),
        (Decision::Accept, Some("accepted")),
    ] {
        let (pending, added) = m::import(&s.root, &s.id, &draft, &target, &model).unwrap();
        assert!(added);
        query["expectedRevision"] = revision();
        check(&query, Some("pending"));
        let key = m::rows(&s.root, &s.id, &pending)
            .unwrap()
            .remove(0)
            .review
            .unwrap();
        draft = m::review_pending(&s.root, &s.id, &pending, &key, decision).unwrap();
        query["expectedRevision"] = revision();
        check(&query, blocker);
    }
    // A same-length edit must not fall back to the still intact accepted copy.
    let path = s
        .root
        .join(m::STORE)
        .join(&draft.id)
        .join(query["itemId"].as_str().unwrap())
        .join(format!("{}.glb", query["artifactIds"][0].as_str().unwrap()));
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, bytes).unwrap();
    check(&query, Some("damaged"));
    fs::remove_file(&path).unwrap();
    check(&query, Some("damaged"));
}

#[test]
fn scoped_module_map_over_stdio_refuses_other_owners_and_stale_inputs() {
    use crate::asset_studio_jobs::{self as jobs, catalog::image_roles::photo_export};
    let t = tempfile::tempdir().unwrap();
    let (s, _, draft, _, args) = module_registration_fixture(t.path());
    let mut query = register_for_map(&s, &args);
    let check = |request: J, why: &str| {
        let before = hashes(&s.root);
        call(&s, RETURN_MAP, request, Some(why));
        assert_eq!(hashes(&s.root), before);
    };
    fs::remove_file(s.root.join(".asset-studio-jobs.lock")).unwrap();
    for (key, value, reason) in [
        ("projectId", json!("project-OtherProject"), "does not match"),
        ("id", json!("another"), "not found"),
        ("stage", json!("material"), "photo operationId"),
        (
            "expectedRevision",
            json!(args["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        (
            "itemId",
            json!(uuid::Uuid::new_v4()),
            "No registered source",
        ),
        (
            "operationId",
            json!(uuid::Uuid::new_v4()),
            "No registered source",
        ),
        (
            "artifactIds",
            json!([uuid::Uuid::new_v4()]),
            "No registered source",
        ),
        ("artifactIds", json!([uuid::Uuid::nil()]), "canonical UUIDs"),
        ("artifactIds", json!([]), "one registered artifact"),
        (
            "artifactIds",
            json!([query["artifactIds"][0], query["artifactIds"][0]]),
            "one registered artifact",
        ),
        (
            "path",
            json!("production-model-inbox/model.glb"),
            "Unknown argument",
        ),
    ] {
        let mut bad = query.clone();
        bad[key] = value;
        check(bad, reason);
    }
    let mut disguised = query.clone();
    disguised["stage"] = json!("material");
    disguised.as_object_mut().unwrap().remove("operationId");
    check(disguised, "Register a material GLB for this exact job");

    let index = s.root.join(jobs::INDEX);
    let old = fs::read(&index).unwrap();
    let mut changed: J = serde_json::from_slice(&old).unwrap();
    changed["moduleSources"][0]["lineageSha256"] = json!("0".repeat(64));
    fs::write(&index, serde_json::to_vec(&changed).unwrap()).unwrap();
    check(query.clone(), "inputs have changed");
    fs::write(&index, old).unwrap();
    let manifest = s
        .root
        .join("asset-studio-photo-exports")
        .join(&draft.id)
        .join(query["operationId"].as_str().unwrap())
        .join("photos.json");
    let original = fs::read(&manifest).unwrap();
    fs::write(&manifest, b"tampered").unwrap();
    check(query.clone(), "operationId");
    fs::write(&manifest, original).unwrap();
    let latest = photo_export::export(&s.root, &s.id, &draft).unwrap();
    check(query.clone(), "operationId");
    // Same lineage and bytes, but an earlier registration cannot be relabelled.
    query["operationId"] = json!(latest.id);
    check(query.clone(), "No registered source");
    jobs::set_stage(&s.root, &s.id, &draft, jobs::Stage::Images).unwrap();
    query["expectedRevision"] =
        jobs::get(&s.root, &s.id, &draft.id).unwrap()["workflow"]["revision"].clone();
    check(query, "Open Geometry");
}

#[test]
fn scoped_module_registration_over_stdio_preserves_manual_review_and_backup() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::{Decision, image_roles::module_return as m},
    };
    let t = tempfile::tempdir().unwrap();
    let (s, project, draft, model, mut args) = module_registration_fixture(t.path());
    let spec = rpc(&s, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == MODEL_IMPORT)
        .unwrap()
        .clone();
    assert_eq!(spec["annotations"]["readOnlyHint"], false);
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(spec["inputSchema"]["properties"]["paths"]["maxItems"], 1);
    let get = || {
        call(
            &s,
            "asset_job_get",
            json!({"projectId":s.id, "id":draft.id}),
            None,
        )
    };
    let index = || projects::read_json::<J>(&s.root.join(jobs::INDEX)).unwrap();
    let current = || jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    let row = |d: &jobs::Draft| m::rows(&s.root, &s.id, d).unwrap().remove(0);
    let selected = row(&draft).binding.unwrap();
    let old = index();
    assert!(old.get("moduleSources").is_none());
    let before = get();
    let reply = call(&s, MODEL_IMPORT, args.clone(), None);
    assert_eq!(reply["created"], true);
    assert_eq!(reply["status"], "registered");
    for key in ["pending", "reviewApproved", "stageAdvanced"] {
        assert_eq!(reply[key], false);
    }
    let source = &reply["source"];
    assert_eq!(source["parentId"], args["itemId"]);
    assert_eq!(source["sha256"], args["expectedSha256"]);
    let file = Path::new(m::STORE)
        .join(&draft.id)
        .join(args["itemId"].as_str().unwrap())
        .join(format!("{}.glb", source["id"].as_str().unwrap()));
    assert_eq!(
        fs::read(s.root.join(&file)).unwrap(),
        fs::read(&model).unwrap()
    );
    assert_eq!(get(), before);
    assert_eq!(index()["drafts"], old["drafts"]);
    assert_eq!(current(), draft);
    let shown = row(&draft);
    assert_eq!(shown.binding.as_ref(), Some(&selected));
    assert_eq!((shown.earlier, shown.rejected), (0, 0));
    assert!(shown.review.is_none() && shown.accepted_name.is_none());
    let snapshot = hashes(&s.root);
    let retry = call(&s, MODEL_IMPORT, args.clone(), None);
    assert_eq!(retry["created"], false);
    assert_eq!(retry["source"], *source);
    assert_eq!(hashes(&s.root), snapshot);

    let home = t.path().join("backups");
    fs::create_dir(&home).unwrap();
    let backup = project.backup(&home).unwrap();
    let restored = projects::Library::at(t.path().join("restored"))
        .restore(&backup)
        .unwrap();
    assert_eq!(
        jobs::backup_files(&restored.root).unwrap(),
        jobs::backup_files(&s.root).unwrap()
    );
    assert_eq!(
        fs::read(restored.root.join(&file)).unwrap(),
        fs::read(&model).unwrap()
    );
    assert!(!restored.root.join("production-model-inbox").exists());
    assert_eq!(
        jobs::open_drafts(&restored.root, &restored.info.id).unwrap(),
        vec![draft.clone()]
    );

    // Only an explicit desktop import produces a candidate. Source registration
    // cannot suppress the same-byte drop, review it, or change its history.
    for decision in [Decision::Reject, Decision::Accept] {
        let saved = current();
        let (pending, added) = m::import(&s.root, &s.id, &saved, &selected, &model).unwrap();
        assert!(added);
        args["expectedRevision"] = get()["workflow"]["revision"].clone();
        let key = row(&pending).review.unwrap();
        let replay = call(&s, MODEL_IMPORT, args.clone(), None);
        assert_eq!(replay["source"], *source);
        assert_eq!(current(), pending);
        let reviewed = m::review_pending(&s.root, &s.id, &pending, &key, decision).unwrap();
        args["expectedRevision"] = get()["workflow"]["revision"].clone();
        assert_eq!(call(&s, MODEL_IMPORT, args.clone(), None)["created"], false);
        assert_eq!(current(), reviewed);
    }
    let shown = row(&current());
    assert!(shown.review.is_none() && shown.accepted_name.is_some());
    assert_eq!((shown.earlier, shown.rejected), (0, 1));
    assert_eq!(index()["moduleSources"].as_array().unwrap().len(), 1);
    fs::write(s.root.join(&file), b"damaged source").unwrap();
    let snapshot = hashes(&s.root);
    call(&s, MODEL_IMPORT, args, Some("failed verification"));
    assert!(project.backup(&home).is_err());
    assert_eq!(hashes(&s.root), snapshot);
}

#[test]
fn scoped_module_registration_over_stdio_fails_closed_on_stale_inputs() {
    use crate::asset_studio_jobs::{self as jobs, catalog::image_roles::photo_export};
    let t = tempfile::tempdir().unwrap();
    let (s, _, draft, model, mut args) = module_registration_fixture(t.path());
    let inbox = s.root.join("production-model-inbox");
    fs::write(inbox.join("invalid.glb"), b"not a model").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&model, inbox.join("linked.glb")).unwrap();
    let snapshot = hashes(&s.root);
    for (field, value, why) in [
        ("projectId", json!("project-OtherProject"), "does not match"),
        ("id", json!("another"), "not found"),
        ("itemId", json!(uuid::Uuid::new_v4()), "exact module"),
        ("operationId", json!(uuid::Uuid::new_v4()), "operationId"),
        (
            "expectedRevision",
            json!(args["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        ("expectedSha256", json!("0".repeat(64)), "SHA-256"),
        ("paths", json!([]), "one inbox GLB"),
        ("paths", json!([model]), "relative path"),
        (
            "paths",
            json!(["production-model-inbox/../model.glb"]),
            "relative path",
        ),
        (
            "paths",
            json!(["production-model-inbox/model.obj"]),
            "exact expectedSidecars",
        ),
        (
            "paths",
            json!([
                "production-model-inbox/model.glb",
                "production-model-inbox/model.glb"
            ]),
            "one inbox GLB",
        ),
        #[cfg(unix)]
        (
            "paths",
            json!(["production-model-inbox/linked.glb"]),
            "regular GLB",
        ),
        ("accepted", json!(true), "Unknown argument"),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        call(&s, MODEL_IMPORT, bad, Some(why));
    }
    let mut malformed = args.clone();
    malformed["paths"] = json!(["production-model-inbox/invalid.glb"]);
    malformed["expectedSha256"] = json!(format!("{:x}", Sha256::digest(b"not a model")));
    call(&s, MODEL_IMPORT, malformed, Some("self-contained model"));
    assert_eq!(hashes(&s.root), snapshot);
    let latest = photo_export::export(&s.root, &s.id, &draft).unwrap();
    let snapshot = hashes(&s.root);
    call(&s, MODEL_IMPORT, args.clone(), Some("operationId"));
    assert_eq!(hashes(&s.root), snapshot);
    args["operationId"] = json!(latest.id);
    fs::write(latest.directory.unwrap().join("photos.json"), b"tampered").unwrap();
    let snapshot = hashes(&s.root);
    call(&s, MODEL_IMPORT, args.clone(), Some("operationId"));
    assert_eq!(hashes(&s.root), snapshot);
    jobs::set_stage(&s.root, &s.id, &draft, jobs::Stage::Images).unwrap();
    args["expectedRevision"] =
        jobs::get(&s.root, &s.id, &draft.id).unwrap()["workflow"]["revision"].clone();
    let snapshot = hashes(&s.root);
    call(&s, MODEL_IMPORT, args, Some("Open Geometry"));
    assert_eq!(hashes(&s.root), snapshot);
}

#[test]
fn scoped_photo_export_over_stdio_publishes_only_managed_accepted_files() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::image_roles::{candidate, readiness},
    };
    const TOOL: &str = "asset_job_photos_export";
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, _) = readiness::module_fixture(temp.path());
    let s = Scope {
        root: project.root,
        id: project.info.id,
    };
    let tools = rpc(&s, "tools/list", json!({}));
    let spec = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == TOOL)
        .unwrap();
    assert_eq!(spec["annotations"]["readOnlyHint"], false);
    assert_ne!(spec["annotations"]["idempotentHint"], true);
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        spec["inputSchema"]["required"],
        json!(["projectId", "id", "expectedRevision"])
    );
    let get = || {
        call(
            &s,
            "asset_job_get",
            json!({"projectId":s.id,"id":draft.id}),
            None,
        )
    };
    let request =
        || json!({"projectId":s.id,"id":draft.id,"expectedRevision":get()["workflow"]["revision"]});

    // Even exact revisions aren't an alternate way to advance from Images.
    let images = jobs::set_stage(&s.root, &s.id, &draft, jobs::Stage::Images).unwrap();
    let before = hashes(&s.root);
    call(&s, TOOL, request(), Some("Open Geometry"));
    assert_eq!(hashes(&s.root), before);
    jobs::set_stage(&s.root, &s.id, &images, jobs::Stage::Geometry).unwrap();
    let args = request();
    let before = hashes(&s.root);
    for (field, wrong, why) in [
        ("projectId", json!("project-OtherProject"), "does not match"),
        ("id", json!("asset-studio-job-otherJob1234"), "not found"),
        (
            "expectedRevision",
            json!(args["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        ("expectedRevision", json!(-1), "nonnegative integer"),
        ("directory", json!("../../never/expose"), "Unknown argument"),
        (
            "operationId",
            json!(uuid::Uuid::new_v4()),
            "Unknown argument",
        ),
    ] {
        let mut bad = args.clone();
        bad[field] = wrong;
        call(&s, TOOL, bad, Some(why));
    }
    let lock = projects::lease(&s.root, ".asset-studio-jobs.lock").unwrap();
    call(&s, TOOL, args.clone(), Some("Photo export failed"));
    drop(lock);
    assert_eq!(hashes(&s.root), before);

    let ready = call(&s, TOOL, args.clone(), None);
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["workflowRevision"], args["expectedRevision"]);
    assert_eq!(
        ready["operationId"],
        get()["workflow"]["photoExport"]["operationId"]
    );
    assert_eq!(ready["fileCount"], 2);
    assert_eq!(ready["waiting"], json!([]));
    let op = ready["operationId"].as_str().unwrap();
    let directory = format!("asset-studio-photo-exports/{}/{op}", draft.id);
    assert_eq!(ready["directory"], directory);
    let folder = s.root.join(directory);
    let entries = ready["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4);
    for row in entries {
        let path = row["path"].as_str().unwrap();
        assert!(path.starts_with("colored/") && !path.contains("..") && !path.contains('\\'));
        let bytes = fs::read(folder.join(path)).unwrap();
        assert_eq!(row["sha256"], format!("{:x}", Sha256::digest(bytes)));
        assert!(row.get("itemName").is_none());
    }
    let mut read = args.clone();
    read["operationId"] = ready["operationId"].clone();
    let checked = call(&s, "asset_job_photos_read", read.clone(), None);
    assert_eq!(checked["receipt"]["verified"], true);
    let first = hashes(&folder);
    let second = call(&s, TOOL, args.clone(), None);
    assert_ne!(second["operationId"], ready["operationId"]);
    assert_eq!(second["entries"], ready["entries"]);
    assert_eq!(hashes(&folder), first);
    let after_second = hashes(&s.root);
    let retained = call(&s, "asset_job_photos_read", read, None);
    assert_eq!(retained["receipt"], checked["receipt"]);
    assert_eq!(retained["status"], "outdated");
    assert_eq!(retained["current"], false);
    assert_eq!(retained["latest"], false);
    assert_eq!(hashes(&s.root), after_second);
    let mut production = hashes(&s.root);
    production.retain(|p, _| {
        !p.starts_with("asset-studio-photo-exports")
            && !p.starts_with("asset-studio-photo-export-receipts")
    });
    assert_eq!(production, before);

    let sources = jobs::backup_files(&s.root).unwrap();
    let damage = |name: &str| {
        let (p, _) = sources
            .iter()
            .find(|(p, _)| p.starts_with(candidate::STORE) && p.parent().unwrap().ends_with(name))
            .unwrap();
        fs::write(s.root.join(p), b"changed").unwrap();
    };
    damage("image-side");
    let partial = call(&s, TOOL, args.clone(), None);
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["fileCount"], 1);
    assert_eq!(partial["waiting"][0]["role"], "image:side");
    assert!(partial["waiting"][0].get("reason").is_none());
    damage("image-front");
    let before = hashes(&s.root);
    let empty = call(&s, TOOL, args, None);
    assert_eq!(empty["status"], "empty");
    assert_eq!(empty["entries"], json!([]));
    assert_eq!(empty["waiting"].as_array().unwrap().len(), 2);
    assert_eq!(empty["directory"], J::Null);
    assert_eq!(empty["operationId"], J::Null);
    assert_eq!(
        get()["workflow"]["photoExport"]["operationId"],
        partial["operationId"]
    );
    assert_eq!(hashes(&s.root), before);
}

const SHEETS: &str = "asset_job_shared_sheets";

const SHARED_IMPORT: &str = "asset_job_shared_import";

fn shared_model_fixture(
    t: &Path,
) -> (
    Scope,
    projects::Project,
    crate::asset_studio_jobs::Draft,
    J,
    J,
) {
    use crate::asset_studio_jobs::catalog::image_roles::readiness;
    let (project, draft, _, color, _) = readiness::mixed_sheet_fixture(t);
    let s = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let geometry = readiness::finish_shared_geometry(&s.root, &s.id, draft, &color);
    let mut args = sheet_args(&s, &geometry.id);
    let sheet = check_sheet(&s, &args, None)[0].clone();
    assert_eq!(sheet["members"].as_array().unwrap().len(), 2);
    let model = readiness::textured_fixture(false);
    let path = "production-model-inbox/Stone wall.glb";
    fs::create_dir(s.root.join("production-model-inbox")).unwrap();
    fs::write(s.root.join(path), &model).unwrap();
    args["sheetArtifactId"] = sheet["artifactId"].clone();
    args["paths"] = json!([path]);
    args["expectedSha256"] = json!(format!("{:x}", Sha256::digest(&model)));
    (s, project, geometry, sheet, args)
}

#[test]
fn scoped_shared_import_over_stdio_preserves_job_sheet_and_backup_without_pending() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::image_roles::{module_return, photo_export, shared_sheet},
    };
    let temp = tempfile::tempdir().unwrap();
    let (s, project, draft, sheet, args) = shared_model_fixture(temp.path());
    let spec = rpc(&s, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == SHARED_IMPORT)
        .unwrap()
        .clone();
    assert_eq!(spec["annotations"]["readOnlyHint"], false);
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(spec["inputSchema"]["properties"]["paths"]["maxItems"], 1);
    let index = || projects::read_json::<J>(&s.root.join(jobs::INDEX)).unwrap();
    let old = index();
    assert!(old.get("sharedModelSources").is_none());
    let get = || jobs::get(&s.root, &s.id, &draft.id).unwrap();
    let before = get();
    assert_eq!(before["workflow"]["photoExport"], J::Null);
    let result = call(&s, SHARED_IMPORT, args.clone(), None);
    assert_eq!(result["created"], true);
    assert_eq!(result["status"], "registered");
    assert_eq!(result["workflowRevision"], args["expectedRevision"]);
    assert_eq!(result["sheetHash"], sheet["hash"]);
    assert_eq!(result["sheetArtifactId"], sheet["artifactId"]);
    assert_eq!(
        result["sheetInputFingerprint"],
        sheet["sheetInputFingerprint"]
    );
    assert!(result.get("itemId").is_none());
    for key in ["pending", "reviewApproved", "stageAdvanced"] {
        assert_eq!(result[key], false);
    }
    let source = &result["source"];
    assert_eq!(source["parentId"], draft.id);
    assert_eq!(source["sha256"], args["expectedSha256"]);
    assert_eq!(get(), before);
    assert_eq!(index()["drafts"], old["drafts"]);
    assert!(index().get("moduleSources").is_none());
    assert_eq!(index()["sharedModelSources"].as_array().unwrap().len(), 1);
    let file = Path::new(shared_sheet::MODEL_STORE)
        .join(&draft.id)
        .join(sheet["artifactId"].as_str().unwrap())
        .join(format!("{}.glb", source["id"].as_str().unwrap()));
    let original = fs::read(s.root.join(args["paths"][0].as_str().unwrap())).unwrap();
    assert_eq!(fs::read(s.root.join(&file)).unwrap(), original);
    let snapshot = hashes(&s.root);
    let retry = call(&s, SHARED_IMPORT, args.clone(), None);
    assert_eq!(retry["created"], false);
    assert_eq!(retry["source"], *source);
    assert_eq!(hashes(&s.root), snapshot);

    // The filename matches a module in the same job. Never feed a shared
    // source into the individual model mapper, even with a fresh export.
    let export = photo_export::export(&s.root, &s.id, &draft).unwrap();
    let item = &before["workflow"]["items"][2];
    assert_eq!(item["route"], "module");
    let map = json!({"projectId":s.id,"id":draft.id,"stage":"geometry",
        "itemId":item["id"],"operationId":export.id,"expectedRevision":args["expectedRevision"],
        "artifactIds":[source["id"]]});
    call(&s, RETURN_MAP, map, Some("No registered source"));
    assert!(
        module_return::rows(&s.root, &s.id, &draft)
            .unwrap()
            .iter()
            .all(|r| r.review.is_none() && r.pending_name.is_none() && r.accepted_name.is_none())
    );
    assert_eq!(
        check_sheet(&s, &sheet_args(&s, &draft.id), None),
        json!([sheet])
    );
    let home = temp.path().join("backups");
    fs::create_dir(&home).unwrap();
    let backup = project.backup(&home).unwrap();
    let restored = projects::Library::at(temp.path().join("restored"))
        .restore(&backup)
        .unwrap();
    assert!(!restored.root.join("production-model-inbox").exists());
    assert_eq!(
        jobs::backup_files(&restored.root).unwrap(),
        jobs::backup_files(&s.root).unwrap()
    );
    assert_eq!(fs::read(restored.root.join(&file)).unwrap(), original);
    fs::write(s.root.join(&file), b"damaged").unwrap();
    let snapshot = hashes(&s.root);
    call(&s, SHARED_IMPORT, args, Some("failed verification"));
    assert!(project.backup(&home).is_err());
    assert_eq!(hashes(&s.root), snapshot);
}

#[test]
fn scoped_shared_import_over_stdio_refuses_a_wrong_target_or_stale_or_damaged_sheet() {
    use crate::asset_studio_jobs::{
        self as jobs, Stage,
        catalog::{
            Decision,
            image_roles::{readiness, shared_sheet},
        },
    };
    let temp = tempfile::tempdir().unwrap();
    let (s, _, draft, sheet, mut args) = shared_model_fixture(temp.path());
    let path = s.root.join(args["paths"][0].as_str().unwrap());
    let external = readiness::textured_fixture(true);
    fs::write(path.with_file_name("external.glb"), &external).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&path, path.with_file_name("linked.glb")).unwrap();
    let refuse = |request, reason| {
        let snapshot = hashes(&s.root);
        call(&s, SHARED_IMPORT, request, Some(reason));
        assert_eq!(hashes(&s.root), snapshot);
    };
    for (key, value, reason) in [
        ("projectId", json!("project-Another"), "does not match"),
        ("id", json!("another"), "not found"),
        (
            "expectedRevision",
            json!(args["expectedRevision"].as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        (
            "sheetArtifactId",
            sheet["members"][0]["itemId"].clone(),
            "accepted shared sheet",
        ),
        (
            "sheetArtifactId",
            json!(uuid::Uuid::nil()),
            "canonical UUIDs",
        ),
        (
            "itemId",
            sheet["members"][1]["itemId"].clone(),
            "Unknown argument",
        ),
        (
            "operationId",
            json!(uuid::Uuid::new_v4()),
            "Unknown argument",
        ),
        ("paths", json!([]), "one inbox GLB"),
        (
            "paths",
            json!([args["paths"][0], args["paths"][0]]),
            "one inbox GLB",
        ),
        ("paths", json!([path]), "relative path"),
        (
            "paths",
            json!(["production-model-inbox/../model.glb"]),
            "relative path",
        ),
        (
            "paths",
            json!(["production-model-inbox/model.obj"]),
            "OBJ needs exact expectedSidecars",
        ),
        #[cfg(unix)]
        (
            "paths",
            json!(["production-model-inbox/linked.glb"]),
            "regular GLB",
        ),
        ("expectedSha256", json!("0".repeat(64)), "SHA-256"),
        ("expectedSha256", json!("A".repeat(64)), "SHA-256"),
    ] {
        let mut bad = args.clone();
        bad[key] = value;
        refuse(bad, reason);
    }
    let mut bad = args.clone();
    bad["paths"] = json!(["production-model-inbox/external.glb"]);
    bad["expectedSha256"] = json!(format!("{:x}", Sha256::digest(&external)));
    refuse(bad, "self-contained model");
    let folder = s
        .root
        .join(shared_sheet::STORE)
        .join(&draft.id)
        .join(sheet["artifactId"].as_str().unwrap());
    for name in ["sheet-map.json", "prop-sheet.png"] {
        let file = folder.join(name);
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, b"damaged").unwrap();
        refuse(args.clone(), "accepted shared sheet");
        fs::write(&file, bytes).unwrap();
    }

    // Neither stale requests nor a byte-identical replacement sheet can
    // borrow the earlier sheet's registration.
    let first = call(&s, SHARED_IMPORT, args.clone(), None);
    let images = jobs::set_stage(&s.root, &s.id, &draft, Stage::Images).unwrap();
    refuse(args.clone(), "workflow changed");
    args["expectedRevision"] = sheet_args(&s, &draft.id)["expectedRevision"].clone();
    refuse(args.clone(), "Open Geometry");
    let (pending, view, _) = shared_sheet::build(&s.root, &s.id, &images).unwrap();
    let (accepted, _) = shared_sheet::review_pending(
        &s.root,
        &s.id,
        &pending,
        &view.pending.unwrap().key,
        Decision::Accept,
    )
    .unwrap();
    jobs::set_stage(&s.root, &s.id, &accepted, Stage::Geometry).unwrap();
    let query = sheet_args(&s, &draft.id);
    let updated = check_sheet(&s, &query, None)[0].clone();
    assert_eq!(updated["hash"], sheet["hash"]);
    assert_eq!(
        updated["sheetInputFingerprint"],
        sheet["sheetInputFingerprint"]
    );
    assert_ne!(updated["artifactId"], sheet["artifactId"]);
    args["expectedRevision"] = query["expectedRevision"].clone();
    refuse(args.clone(), "accepted shared sheet");
    args["sheetArtifactId"] = updated["artifactId"].clone();
    let second = call(&s, SHARED_IMPORT, args, None);
    assert_eq!(second["created"], true);
    assert_ne!(second["source"]["id"], first["source"]["id"]);
    assert_eq!(
        jobs::backup_files(&s.root)
            .unwrap()
            .iter()
            .filter(|(p, _)| p.starts_with(shared_sheet::MODEL_STORE))
            .count(),
        2
    );
    let index = s.root.join(jobs::INDEX);
    let original = projects::read_json::<J>(&index).unwrap();
    for (key, wrong) in [
        ("jobId", json!("another")),
        ("sheetHash", json!("0".repeat(64))),
        ("sheetInputFingerprint", json!("0".repeat(64))),
        ("id", second["source"]["id"].clone()),
        ("sheetArtifactId", updated["artifactId"].clone()),
    ] {
        let mut bad = original.clone();
        bad["sharedModelSources"][0][key] = wrong;
        fs::write(&index, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(jobs::open_drafts(&s.root, &s.id).is_err(), "{key}");
    }
}

fn sheet_args(s: &Scope, id: &str) -> J {
    let job = call(s, "asset_job_get", json!({"projectId":s.id, "id":id}), None);
    json!({"projectId":s.id, "id":id, "expectedRevision":job["workflow"]["revision"]})
}

fn check_sheet(s: &Scope, args: &J, error: Option<&str>) -> J {
    let before = hashes(&s.root);
    let data = call(s, SHEETS, args.clone(), error);
    assert_eq!(hashes(&s.root), before);
    data
}

#[test]
fn scoped_surface_crop_copies_exact_pixels_and_keeps_original_for_manual_review() {
    use crate::asset_studio_jobs::{
        self as jobs, Stage,
        catalog::{Decision, image_roles::{candidate, readiness, request}},
    };
    let temp = tempfile::tempdir().unwrap();
    let (project, geometry, _) = readiness::module_fixture(temp.path());
    let s = Scope { root:project.root, id:project.info.id };
    let images = jobs::set_stage(&s.root, &s.id, &geometry, Stage::Images).unwrap();
    let src = temp.path().join("crop-witness.png");
    let rgba = image::RgbaImage::from_fn(24, 21, |x, y| image::Rgba([x as u8 * 5, y as u8 * 7, (x+y) as u8, 255]));
    rgba.save(&src).unwrap();
    let draft = readiness::import_fixture_color(&s.root, &s.id, &images, "North wall", "image:front", &src, true);
    let detail = call(&s, "asset_job_get", json!({"projectId":s.id,"id":draft.id}), None);
    let item_id = uuid::Uuid::parse_str(detail["workflow"]["items"][0]["id"].as_str().unwrap()).unwrap();
    let target = request::Target {item_id, role:"image:front".into()};
    let (_, card) = candidate::open(&s.root, &s.id, &draft, target.clone()).unwrap();
    let source_id = card.accepted.unwrap().key.id();
    let source_hash = format!("{:x}", Sha256::digest(fs::read(&src).unwrap()));
    let frozen = hashes(&s.root);
    let mut args = sheet_args(&s, &draft.id);
    args["mode"] = json!("crop");
    args["itemId"] = json!(item_id);
    args["role"] = json!("image:front");
    args["sourceArtifactId"] = json!(source_id);
    args["expectedSourceSha256"] = json!(&source_hash);
    args["rect"] = json!({"x":3,"y":4,"width":12,"height":10});
    let mut bad = args.clone();
    bad["rect"]["width"] = json!(22);
    call(&s, "asset_job_surface_run", bad, Some("proper rectangle"));
    let mut bad = args.clone();
    bad["expectedSourceSha256"] = json!("c".repeat(64));
    call(&s, "asset_job_surface_run", bad, Some("not the current accepted color"));
    assert_eq!(hashes(&s.root), frozen);
    let cropped = call(&s, "asset_job_surface_run", args.clone(), None);
    assert_eq!(cropped["status"], "pending");
    assert_eq!(cropped["created"], true);
    assert_eq!(cropped["crop"]["sourceCandidateId"], json!(source_id));
    let current = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    assert_eq!(current.stage, Stage::Images);
    let (shown, card) = candidate::open(&s.root, &s.id, &current, target).unwrap();
    let pending = card.latest.unwrap();
    let accepted = card.accepted.unwrap();
    assert_eq!(accepted.key.id(), source_id);
    // The card holds a rescaled display preview. Check the managed original PNG
    // identified by the MCP receipt, not the UI preview or a fixture path.
    assert_eq!(json!(pending.key.id()), cropped["candidateId"]);
    let after = hashes(&s.root);
    let digest = cropped["sha256"].as_str().unwrap();
    let matches: Vec<_> = after.iter().filter(|(path, hash)| {
        path.starts_with(candidate::STORE) && hash.as_deref() == Some(digest)
    }).collect();
    assert_eq!(matches.len(), 1);
    let actual = image::open(s.root.join(matches[0].0)).unwrap().into_rgba8();
    assert_eq!(actual.dimensions(), (12, 10));
    assert!(
        actual.pixels().eq(image::imageops::crop_imm(&rgba, 3, 4, 12, 10).to_image().pixels()),
        "The stored crop must match every original pixel at the exact offset"
    );
    assert!(frozen.iter().filter(|(path, _)| path.starts_with(candidate::STORE)).all(|(p, h)| after.get(p) == Some(h)));
    args["expectedRevision"] = cropped["workflowRevision"].clone();
    let repeat = call(&s, "asset_job_surface_run", args, None);
    assert_eq!(repeat["created"], false);
    assert_eq!(repeat["candidateId"], cropped["candidateId"]);
    assert_eq!(hashes(&s.root), after);
    candidate::review_pending(&s.root, &s.id, &current, &shown, &pending.key, Decision::Accept).unwrap();

    let mut sibling = sheet_args(&s, &draft.id);
    sibling["mode"] = json!("crop");
    sibling["itemId"] = json!(item_id);
    sibling["role"] = json!("image:side");
    sibling["sourceArtifactId"] = cropped["candidateId"].clone();
    sibling["expectedSourceSha256"] = cropped["sha256"].clone();
    sibling["rect"] = json!({"x":1,"y":1,"width":3,"height":2});
    let before_sibling = hashes(&s.root);
    call(&s, "asset_job_surface_run", sibling.clone(), Some("not the current accepted color"));
    assert_eq!(hashes(&s.root), before_sibling);
    sibling["sourceRole"] = json!("image:front");
    let prepared = call(&s, "asset_job_surface_run", sibling, None);
    assert_eq!(prepared["role"], "image:side");
    assert_eq!(prepared["status"], "pending");
    assert_eq!(prepared["crop"]["sourceCandidateId"], cropped["candidateId"]);
    assert_eq!(prepared["crop"]["sourceView"]["role"], "image:front");
    let stored = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    let (_, side) = candidate::open(&s.root, &s.id, &stored, request::Target {
        item_id, role: "image:side".into(),
    }).unwrap();
    assert_eq!(side.accepted.unwrap().dimensions, (32, 32));
    assert_eq!(side.latest.unwrap().dimensions, (3, 2));
    let after_sibling = hashes(&s.root);
    let expected_hash = prepared["sha256"].as_str().unwrap();
    let (png_path, _) = after_sibling.iter().find(|(path, hash)| {
        path.starts_with(candidate::STORE) && hash.as_deref() == Some(expected_hash)
    }).unwrap();
    let other = image::open(s.root.join(png_path)).unwrap().into_rgba8();
    assert_eq!(other.dimensions(), (3, 2));
    assert!(other.pixels().eq(image::imageops::crop_imm(&rgba, 4, 5, 3, 2).to_image().pixels()));

    let original_job = call(&s, "asset_job_get", json!({"projectId":s.id,"id":draft.id}), None);
    let digest = original_job["job"]["sourceArtifactId"].clone();
    assert!(digest.as_str().is_some_and(|sha| sha.len() == 64));
    let mut original = sheet_args(&s, &draft.id);
    original["mode"] = json!("crop");
    original["itemId"] = json!(item_id);
    original["role"] = json!("image:front");
    original["sourceArtifactId"] = digest.clone();
    original["expectedSourceSha256"] = digest.clone();
    original["rect"] = json!({"x":2,"y":3,"width":7,"height":6});
    let original_frozen = hashes(&s.root);
    call(&s, "asset_job_surface_run", original.clone(), Some("native accepted color candidate ID"));
    original["sourceKind"] = json!("job-original");
    let mut foreign = original.clone();
    foreign["expectedSourceSha256"] = json!("c".repeat(64));
    call(&s, "asset_job_surface_run", foreign, Some("exact current job sourceArtifactId"));
    assert_eq!(hashes(&s.root), original_frozen);
    let prepared = call(&s, "asset_job_surface_run", original, None);
    assert_eq!(prepared["status"], "pending");
    assert_eq!(prepared["crop"]["jobOriginalSize"], json!([32, 32]));
    assert_eq!(prepared["crop"]["sourceSha256"], digest);
    assert!(prepared["crop"].get("sourceCandidateId").is_none());
    let saved = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    let (_, front) = candidate::open(&s.root, &s.id, &saved, request::Target {
        item_id, role: "image:front".into(),
    }).unwrap();
    assert_eq!(json!(front.accepted.unwrap().key.id()), cropped["candidateId"]);
    assert_eq!(front.latest.unwrap().dimensions, (7, 6));
    let after_original = hashes(&s.root);
    let expected_hash = prepared["sha256"].as_str().unwrap();
    let (png_path, _) = after_original.iter().find(|(path, hash)| {
        path.starts_with(candidate::STORE) && hash.as_deref() == Some(expected_hash)
    }).unwrap();
    let emitted = image::open(s.root.join(png_path)).unwrap().into_rgba8();
    assert_eq!(emitted.dimensions(), (7, 6));
    assert!(emitted.pixels().all(|p| *p == image::Rgba([100, 25, 30, 255])));
    assert!(original_frozen.iter().filter(|(p, _)| p.starts_with(jobs::SOURCES))
        .all(|(p, h)| after_original.get(p) == Some(h)));
}

#[test]
fn scoped_surface_normalize_saves_all_pending_views_or_none() {
    use crate::asset_studio_jobs::{
        self as jobs, Stage,
        catalog::image_roles::{candidate, readiness, request},
    };
    let temp = tempfile::tempdir().unwrap();
    let (project, geometry, _) = readiness::module_fixture(temp.path());
    let s = Scope { root: project.root, id: project.info.id };
    let draft = jobs::set_stage(&s.root, &s.id, &geometry, Stage::Images).unwrap();
    let mut originals = Vec::new();
    let mut draft = draft;
    for (role, width, height, seed) in [
        ("image:front", 11, 12, 31u8), ("image:side", 13, 14, 79u8),
    ] {
        let path = temp.path().join(format!("{seed}.png"));
        let rgba = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([x as u8, y as u8, seed, (x + y + 29) as u8])
        });
        rgba.save(&path).unwrap();
        let digest = format!("{:x}", Sha256::digest(fs::read(&path).unwrap()));
        draft = readiness::import_fixture_color(&s.root, &s.id, &draft, "North wall", role, &path, true);
        originals.push((role, rgba, digest));
    }
    let job = call(&s, "asset_job_get", json!({"projectId":s.id,"id":draft.id}), None);
    let id = uuid::Uuid::parse_str(job["workflow"]["items"][0]["id"].as_str().unwrap()).unwrap();
    let mut ids = Vec::new();
    for (role, _, _) in &originals {
        let (_, card) = candidate::open(&s.root, &s.id, &draft, request::Target {
            item_id: id, role: (*role).into(),
        }).unwrap();
        ids.push(card.accepted.unwrap().key.id());
    }
    let mut args = sheet_args(&s, &draft.id);
    args["mode"] = json!("normalize");
    args["itemId"] = json!(id);
    args["width"] = json!(128);
    args["height"] = json!(128);
    args["padding"] = json!(16);
    args["views"] = json!([
        {"role":"image:front","sourceArtifactId":ids[0],"expectedSourceSha256":originals[0].2,
         "bounds":{"x":2,"y":1,"width":6,"height":4},"landmarks":{"eye":[3,2]}},
        {"role":"image:side","sourceArtifactId":ids[1],"expectedSourceSha256":originals[1].2,
         "bounds":{"x":4,"y":3,"width":2,"height":6},"landmarks":{"eye":[5,7]}}
    ]);
    let before = hashes(&s.root);
    let mut bad = args.clone();
    bad["views"][1]["bounds"]["x"] = json!(13);
    call(&s, "asset_job_surface_run", bad, Some("outside its accepted Color source"));
    let mut bad = args.clone();
    bad["views"][1]["expectedSourceSha256"] = json!("c".repeat(64));
    call(&s, "asset_job_surface_run", bad, Some("not the current accepted Color"));
    assert_eq!(hashes(&s.root), before);
    let result = call(&s, "asset_job_surface_run", args.clone(), None);
    assert_eq!(result["status"], "pending");
    assert_eq!(result["views"].as_array().unwrap().len(), 2);
    assert_eq!(result["warnings"].as_array().unwrap().len(), 1);
    let saved = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    assert_eq!(saved.stage, Stage::Images);
    let after = hashes(&s.root);
    assert!(before.iter().filter(|(p, _)| p.starts_with(candidate::STORE))
        .all(|(p, h)| after.get(p) == Some(h)));
    for (i, (role, original, _)) in originals.iter().enumerate() {
        let (x, y, w, h, ox, oy, ow, oh) = if i == 0 {
            (16, 32, 96, 64, 2, 1, 6, 4)
        } else {
            (53, 32, 21, 64, 4, 3, 2, 6)
        };
        let row = &result["views"][i];
        assert_eq!(row["role"], *role);
        assert_eq!(row["normalization"]["sourceCandidateId"], json!(ids[i]));
        assert_eq!(row["normalization"]["rect"], json!({"x":x,"y":y,"width":w,"height":h}));
        assert_eq!(row["normalization"]["batchFingerprint"], result["batchFingerprint"]);
        let (_, card) = candidate::open(&s.root, &s.id, &saved, request::Target {
            item_id: id, role: (*role).into(),
        }).unwrap();
        assert_eq!(card.accepted.unwrap().key.id(), ids[i]);
        assert_eq!(json!(card.latest.unwrap().key.id()), row["candidateId"]);
        let digest = row["sha256"].as_str().unwrap();
        let (path, _) = after.iter().find(|(p,h)| p.starts_with(candidate::STORE) && h.as_deref() == Some(digest)).unwrap();
        let actual = image::open(s.root.join(path)).unwrap().into_rgba8();
        assert_eq!(actual.dimensions(), (128, 128));
        for (u, v, pixel) in actual.enumerate_pixels() {
            if u >= x && u < x + w && v >= y && v < y + h {
                assert_eq!(pixel, original.get_pixel(ox+(u-x)*ow/w, oy+(v-y)*oh/h));
            } else {
                assert_eq!(*pixel, image::Rgba([0; 4]));
            }
        }
    }
    args["expectedRevision"] = result["workflowRevision"].clone();
    call(&s, "asset_job_surface_run", args, Some("existing pending Color views"));
    assert_eq!(hashes(&s.root), after);
}

#[test]
fn scoped_surface_sheet_prepares_exact_pending_png_without_granting_review() {
    use crate::asset_studio_jobs::{
        self as jobs, Stage,
        catalog::{Decision, image_roles::{readiness, shared_sheet}},
    };
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, _) = readiness::ready_geometry_fixture(temp.path());
    let s = Scope { root: project.root, id: project.info.id };
    let detail = call(&s, "asset_job_get", json!({"projectId":s.id,"id":draft.id}), None);
    let item = &detail["workflow"]["items"][0]["id"];
    let mut args = sheet_args(&s, &draft.id);
    args["mode"] = json!("sheet");
    args["items"] = json!([{"itemId":item,"role":"depth:front"}]);
    let baseline = hashes(&s.root);
    let mut wrong = args.clone();
    wrong["items"][0]["role"] = json!("image:front");
    call(&s, "asset_job_surface_run", wrong, Some("every exact accepted shared prop Front"));
    let mut wrong = args.clone();
    wrong["items"].as_array_mut().unwrap().push(args["items"][0].clone());
    call(&s, "asset_job_surface_run", wrong, Some("every exact accepted shared prop Front"));
    assert_eq!(hashes(&s.root), baseline);
    let prepared = call(&s, "asset_job_surface_run", args.clone(), None);
    assert_eq!(prepared["status"], "pending");
    assert_eq!(prepared["created"], true);
    assert!(!prepared.to_string().contains("prop-sheet.png"));
    let pending = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    assert_eq!(pending.stage, Stage::Images);
    assert_eq!(check_sheet(&s, &sheet_args(&s, &draft.id), None), json!([]));
    assert!(jobs::set_stage(&s.root, &s.id, &pending, Stage::Geometry).is_err());
    let pending_baseline = hashes(&s.root);
    args["expectedRevision"] = prepared["workflowRevision"].clone();
    let replay = call(&s, "asset_job_surface_run", args.clone(), None);
    assert_eq!(replay["created"], false);
    assert_eq!(replay["artifactId"], prepared["artifactId"]);
    assert_eq!(hashes(&s.root), pending_baseline);
    let key = shared_sheet::open(&s.root, &s.id, &pending).unwrap().pending.unwrap().key;
    let (accepted, _) = shared_sheet::review_pending(&s.root, &s.id, &pending, &key, Decision::Accept).unwrap();
    let next = check_sheet(&s, &sheet_args(&s, &draft.id), None);
    assert_eq!(next[0]["artifactId"], prepared["artifactId"]);
    assert_eq!(next[0]["hash"], prepared["hash"]);
    args["expectedRevision"] = sheet_args(&s, &draft.id)["expectedRevision"].clone();
    let accepted_baseline = hashes(&s.root);
    call(&s, "asset_job_surface_run", args, Some("current accepted shared sheet already exists"));
    assert_eq!(hashes(&s.root), accepted_baseline);
    assert!(jobs::set_stage(&s.root, &s.id, &accepted, Stage::Geometry).is_ok());
}

#[test]
fn scoped_shared_sheets_over_stdio_only_lists_verified_fronts_without_a_lease() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::{
            Decision,
            image_roles::{candidate, depth_candidate, readiness, shared_sheet},
        },
    };
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, other, _, _) = readiness::mixed_sheet_fixture(temp.path());
    let s = Scope {
        root: project.root,
        id: project.info.id,
    };
    let tools = rpc(&s, "tools/list", json!({}));
    let spec = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == SHEETS)
        .unwrap();
    assert_eq!(spec["annotations"]["readOnlyHint"], true);
    assert_eq!(spec["annotations"]["idempotentHint"], true);
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        spec["inputSchema"]["required"],
        json!(["projectId", "id", "expectedRevision"])
    );
    for job in [&draft, &other] {
        assert_eq!(check_sheet(&s, &sheet_args(&s, &job.id), None), json!([]));
    }
    let (pending, view, _) = shared_sheet::build(&s.root, &s.id, &draft).unwrap();
    let first = sheet_args(&s, &draft.id);
    assert_eq!(check_sheet(&s, &first, None), json!([]));
    let (accepted, _) = shared_sheet::review_pending(
        &s.root,
        &s.id,
        &pending,
        &view.pending.unwrap().key,
        Decision::Accept,
    )
    .unwrap();
    let saved = serde_json::to_value(&accepted).unwrap();
    let sheet = &saved["sharedSheets"][0];
    let colors = &saved["colorCandidates"];
    let depth = &saved["depthCandidates"][0];
    let expected = json!([{
        "artifactId":sheet["id"], "hash":sheet["png"]["sha256"],
        "sheetInputFingerprint":sheet["sourceFingerprint"],"members":[
            {"itemId":depth["target"]["itemId"],"sourceRole":"depth:front","sourceType":"depth",
             "sourceArtifactId":depth["id"],"sourceHash":depth["sha256"],
             "sourceInputFingerprint":depth["lineageSha256"],"pairedColorHash":colors[0]["sha256"]},
            {"itemId":colors[1]["target"]["itemId"],"sourceRole":"image:front","sourceType":"color",
             "sourceArtifactId":colors[1]["id"],"sourceHash":colors[1]["sha256"],
             "sourceInputFingerprint":colors[1]["contextSha256"]}
        ]
    }]);
    let args = sheet_args(&s, &draft.id);
    fs::remove_file(s.root.join(".asset-studio-jobs.lock")).unwrap();
    assert_eq!(check_sheet(&s, &args, None), expected);
    check_sheet(&s, &first, Some("workflow changed"));
    for (key, value, why) in [
        ("projectId", json!("foreign"), "match this session"),
        ("id", json!("asset-studio-job-AABBCCDDEEFF"), "not found"),
        ("expectedRevision", json!(-1), "nonnegative"),
        ("path", json!("sheet-map.json"), "Unknown argument"),
    ] {
        let mut bad = args.clone();
        bad[key] = value;
        check_sheet(&s, &bad, Some(why));
    }

    // A new pending sheet with identical bytes cannot stand in for a damaged
    // accepted record. A broken paired color cannot fall back to color-only.
    shared_sheet::build(&s.root, &s.id, &accepted).unwrap();
    let query = sheet_args(&s, &draft.id);
    fs::remove_file(s.root.join(".asset-studio-jobs.lock")).unwrap();
    assert_eq!(check_sheet(&s, &query, None), expected);
    let sheet_folder = Path::new(shared_sheet::STORE)
        .join(&draft.id)
        .join(sheet["id"].as_str().unwrap());
    let paired = Path::new(candidate::STORE)
        .join(&draft.id)
        .join(depth["target"]["itemId"].as_str().unwrap());
    let mut checked = 0;
    for (file, _) in jobs::backup_files(&s.root).unwrap() {
        if file.starts_with(&sheet_folder)
            || file.starts_with(&paired)
            || file.starts_with(depth_candidate::STORE)
        {
            let path = s.root.join(file);
            let bytes = fs::read(&path).unwrap();
            fs::write(&path, b"damaged").unwrap();
            assert_eq!(check_sheet(&s, &query, None), json!([]));
            fs::write(&path, bytes).unwrap();
            checked += 1;
        }
    }
    assert_eq!(checked, 4); // mapping, sheet PNG, depth PNG and its color
    assert_eq!(check_sheet(&s, &query, None), expected);
}

#[test]
fn scoped_shared_sheets_over_stdio_follows_current_inputs_and_accepted_catalog() {
    use crate::asset_studio_jobs::{
        self as jobs, Stage,
        catalog::{
            Decision,
            image_roles::{readiness, set_depth, shared_sheet},
        },
    };
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, _) = readiness::ready_geometry_fixture(temp.path());
    let s = Scope {
        root: project.root,
        id: project.info.id,
    };
    let read = |error| check_sheet(&s, &sheet_args(&s, &draft.id), error);
    let (pending, view, _) = shared_sheet::build(&s.root, &s.id, &draft).unwrap();
    let (accepted, _) = shared_sheet::review_pending(
        &s.root,
        &s.id,
        &pending,
        &view.pending.unwrap().key,
        Decision::Accept,
    )
    .unwrap();
    let expected = read(None);
    assert_eq!(expected.as_array().unwrap().len(), 1);
    let geometry = jobs::set_stage(&s.root, &s.id, &accepted, Stage::Geometry).unwrap();
    assert_eq!(read(None), expected); // no photo export required
    let index = fs::read(s.root.join("asset-studio-jobs.json")).unwrap();
    let exported = call(&s, "asset_job_photos_export", sheet_args(&s, &draft.id), None);
    let package = s.root.join(exported["directory"].as_str().unwrap());
    let saved: J = projects::read_json(&package.join("photos.json")).unwrap();
    let map = &exported["sheetMap"];
    assert_eq!(map, &saved["sheetMap"]);
    assert_eq!(map["path"], "sheet-map.json");
    assert_eq!(map["sheetInputFingerprint"], expected[0]["sheetInputFingerprint"]);
    let bytes = fs::read(package.join("sheet-map.json")).unwrap();
    assert_eq!(map["sha256"], format!("{:x}", Sha256::digest(&bytes)));
    assert!(exported["entries"].as_array().unwrap().iter().any(|e| {
        e["purpose"] == "shared-geometry-sheet" && e["sha256"] == expected[0]["hash"]
    }));
    // A caller reconnecting with only the operation ID sees the verified old
    // map lineage, not the current export's metadata or a filesystem path.
    let mut saved_args = sheet_args(&s, &draft.id);
    saved_args["operationId"] = exported["operationId"].clone();
    let baseline = hashes(&s.root);
    let primary = call(&s, "asset_job_photos_read", saved_args.clone(), None);
    assert_eq!(hashes(&s.root), baseline);
    assert_eq!(primary["receipt"]["sheetMapSha256"], map["sha256"]);
    assert_eq!(
        primary["receipt"]["sheetMapInputFingerprint"],
        map["sheetInputFingerprint"]
    );
    assert!(!primary.to_string().contains("sheet-map.json"));
    let later = call(&s, "asset_job_photos_export", sheet_args(&s, &draft.id), None);
    let mut latest_args = saved_args.clone();
    latest_args["operationId"] = later["operationId"].clone();
    assert_ne!(saved_args["operationId"], latest_args["operationId"]);
    let historical = call(&s, "asset_job_photos_read", saved_args.clone(), None);
    assert_eq!(historical["status"], "outdated");
    assert_eq!(historical["receipt"], primary["receipt"]);
    let map_file = package.join("sheet-map.json");
    fs::write(&map_file, b"wrong historical sheet map").unwrap();
    let damaged = hashes(&s.root);
    call(&s, "asset_job_photos_read", saved_args, Some("Photo export verification failed"));
    let latest = call(&s, "asset_job_photos_read", latest_args, None);
    assert_eq!(latest["current"], true);
    assert_eq!(latest["receipt"]["sheetMapInputFingerprint"], later["sheetMap"]["sheetInputFingerprint"]);
    assert_eq!(hashes(&s.root), damaged);
    fs::write(&map_file, &bytes).unwrap();
    assert_eq!(fs::read(s.root.join("asset-studio-jobs.json")).unwrap(), index);
    let images = jobs::set_stage(&s.root, &s.id, &geometry, Stage::Images).unwrap();
    let off = set_depth(&s.root, &s.id, &images, false).unwrap();
    assert_eq!(read(None), json!([]));
    let on = set_depth(&s.root, &s.id, &off, true).unwrap();
    assert_eq!(read(None), expected);
    let compose = jobs::set_stage(&s.root, &s.id, &on, Stage::Composition).unwrap();
    let mut proposal = sheet_args(&s, &compose.id);
    proposal["items"] = json!([{"name":"Different","route":"module"}]);
    call(&s, "asset_job_catalog_submit", proposal, None);
    assert_eq!(read(None), expected); // still-current catalog under a proposal
    let current = jobs::open_drafts(&s.root, &s.id).unwrap().remove(0);
    jobs::set_stage(&s.root, &s.id, &current, Stage::Source).unwrap();
    read(Some("Accept the current catalog first"));
}

#[test]
fn scoped_photo_read_over_stdio_verifies_only_the_exact_registered_geometry_export() {
    use crate::asset_studio_jobs::{
        self as jobs,
        catalog::image_roles::{candidate, photo_export, readiness},
    };
    const TOOL: &str = "asset_job_photos_read";
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, _) = readiness::module_fixture(temp.path());
    let s = Scope {
        root: project.root,
        id: project.info.id,
    };
    let tools = rpc(&s, "tools/list", json!({}));
    let spec = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == TOOL)
        .unwrap();
    assert_eq!(spec["annotations"]["readOnlyHint"], true);
    assert_eq!(spec["annotations"]["idempotentHint"], true);
    assert_eq!(spec["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        spec["inputSchema"]["required"],
        json!(["projectId", "id", "expectedRevision", "operationId"])
    );
    let get = || {
        call(
            &s,
            "asset_job_get",
            json!({"projectId":s.id,"id":draft.id}),
            None,
        )
    };
    let before = get();
    assert_eq!(before["workflow"]["photoExport"], J::Null);
    let revision = &before["workflow"]["revision"];
    let mut args = json!({"projectId":s.id, "id":draft.id, "expectedRevision":revision});
    call(
        &s,
        TOOL,
        args.clone(),
        Some("Missing argument: operationId"),
    );
    let first = photo_export::export(&s.root, &s.id, &draft).unwrap();
    let job = get();
    assert_eq!(job["workflow"]["revision"], *revision);
    assert_eq!(
        job["workflow"]["photoExport"],
        json!({"operationId":first.id,"verified":false})
    );
    args["operationId"] = job["workflow"]["photoExport"]["operationId"].clone();
    // Not even a new lease file should appear while reading, including errors.
    fs::remove_file(s.root.join(".asset-studio-jobs.lock")).unwrap();
    let baseline = hashes(&s.root);
    let report = call(&s, TOOL, args.clone(), None);
    assert_eq!(report["status"], "ready");
    assert_eq!(report["current"], true);
    assert_eq!(report["operationId"], args["operationId"]);
    assert_eq!(report["receipt"]["verified"], true);
    assert_eq!(report["receipt"]["fileCount"], 2);
    assert!(report["receipt"]["sheetMapInputFingerprint"].is_null());
    let manifest = fs::read(first.directory.unwrap().join("photos.json")).unwrap();
    assert_eq!(
        report["receipt"]["manifestSha256"],
        format!("{:x}", Sha256::digest(&manifest))
    );
    let saved: J = serde_json::from_slice(&manifest).unwrap();
    let entries = report["receipt"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4); // 2 physical views, each for color and geometry
    for (row, exported) in entries.iter().zip(saved["entries"].as_array().unwrap()) {
        for key in [
            "itemId",
            "role",
            "purpose",
            "candidateId",
            "sha256",
            "pairedColorSha256",
        ] {
            assert_eq!(row[key], exported[key]);
        }
        assert!(row.get("path").is_none());
    }
    assert!(!report.to_string().contains("colored/"));
    for (key, wrong, why) in [
        ("projectId", json!("project-OtherProject"), "does not match"),
        ("id", json!("asset-studio-job-otherJob1234"), "not found"),
        (
            "expectedRevision",
            json!(revision.as_u64().unwrap() ^ 1),
            "workflow changed",
        ),
        (
            "operationId",
            json!("../photos.json"),
            "exact photo operationId",
        ),
        (
            "operationId",
            json!(uuid::Uuid::new_v4()),
            "Not a retained registered",
        ),
        ("directory", json!("not-allowed"), "Unknown argument"),
    ] {
        let mut bad = args.clone();
        bad[key] = wrong;
        call(&s, TOOL, bad, Some(why));
    }
    assert_eq!(hashes(&s.root), baseline);

    // A changed source invalidates currentness, not the integrity of the
    // already exported files. Don't mistake historical slots for today's gaps.
    let side = jobs::backup_files(&s.root)
        .unwrap()
        .into_iter()
        .map(|(p, _)| p)
        .find(|p| p.starts_with(candidate::STORE) && p.parent().unwrap().ends_with("image-side"))
        .unwrap();
    fs::write(s.root.join(side), b"changed side").unwrap();
    let old = call(&s, TOOL, args.clone(), None);
    assert_eq!(old["status"], "outdated");
    assert_eq!(old["current"], false);
    assert_eq!(old["receipt"], report["receipt"]);
    assert_eq!(old["waiting"][0]["role"], "image:side");
    assert_eq!(old["receipt"]["waiting"], json!([]));
    let second = photo_export::export(&s.root, &s.id, &draft).unwrap();
    assert_eq!(get()["workflow"]["photoExportHistory"], json!([second.id, first.id]));
    let retained = call(&s, TOOL, args.clone(), None);
    assert_eq!(retained["receipt"], report["receipt"]);
    assert_eq!(retained["status"], "outdated");
    assert_eq!(retained["latest"], false);
    args["operationId"] = json!(second.id);
    let partial = call(&s, TOOL, args.clone(), None);
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["current"], true);
    assert_eq!(partial["waiting"], old["waiting"]);
    assert_eq!(partial["receipt"]["waiting"], old["waiting"]);
    let export = second.directory.unwrap();
    let member = fs::read_dir(export.join("colored"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let original = fs::read(&member).unwrap();
    fs::write(&member, vec![0; original.len()]).unwrap();
    call(&s, TOOL, args.clone(), Some("verification failed"));
    fs::write(&member, original).unwrap();
    fs::write(export.join("photos.json"), b"{}").unwrap();
    call(&s, TOOL, args.clone(), Some("verification failed"));
    fs::remove_file(
        s.root
            .join("asset-studio-photo-export-receipts")
            .join(format!("{}.json", draft.id)),
    )
    .unwrap();
    let absent=get();
    assert_eq!(absent["workflow"]["photoExport"], J::Null);
    assert_eq!(absent["workflow"]["photoExportHistory"], json!([]));
    call(&s, TOOL, args, Some("No photo exports are registered"));
}

#[test]
fn scoped_review_versions_over_stdio_follow_actual_accept_and_restore() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(&d.path().join("alpha"), "project-ReviewAlphaa");
    let b = fixture(&d.path().join("beta"), "project-ReviewBetaaa");
    // Opaque test bytes prove this endpoint does not decode GLBs. For binary
    // QA the same scenario can use three distinct self-contained model files.
    let models = ["A", "B", "C", "D"].map(|v| {
        std::env::var_os(format!("AETHERFLOW_QA_REVIEW_GLB_{v}"))
            .map(|p| fs::read(p).unwrap())
            .unwrap_or_else(|| format!("opaque test object {v}").into_bytes())
    });
    let target = a.root.join("assets").join(CARD);
    let foreign = b.root.join("assets").join(CARD);
    let decoy = a.root.join("assets").join(DECOY);
    let character = a.root.join("characters").join(CHAR);
    let first = object(&target, &models[0]);
    let second = object(&target, &models[1]);
    let last = object(&foreign, &models[2]);
    object(&decoy, &models[0]);
    object(&character, &models[0]);
    crate::workspace::remember_selection(&target, None).unwrap();

    let list = |scope: &Scope, id: &str| {
        call(
            scope,
            "review_list_versions",
            json!({"projectId":scope.id,"id":id}),
            None,
        )
    };
    let query = |p: &Scope, id: &str, slot: &str, sha: &str| json!({"projectId":p.id,"id":id,"slot":slot,"expectedSha256":sha});
    let exact = |p: &Scope, id: &str, slot: &str, sha: &str, err: Option<&str>| {
        call(p, "review_get_manifest", query(p, id, slot, sha), err)
    };
    let slots = |result: &J| {
        result["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["slot"].as_str().unwrap().to_owned(),
                    s["sha256"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let pair = |s: &str, h: &str| (s.to_owned(), h.to_owned());
    let state = || Review::open(&target).unwrap();
    let first_file = state().get(Slot::Current).unwrap().path(&target);
    let b_start = hashes(&b.root);
    let before = hashes(&a.root);

    let catalog = rpc(&a, "tools/list", json!({}));
    let items = catalog["tools"].as_array().unwrap();
    println!("Native project MCP tools: {}", items.len());
    for name in ["review_list_versions", "review_get_manifest"] {
        let tool = items.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    let current = list(&a, CARD);
    assert_eq!(
        current["history"],
        "currentCandidatePreviousAndApprovedArchive"
    );
    assert_eq!(current["archived"], json!([]));
    assert_eq!(current["byteVerification"], "notChecked");
    assert_eq!(
        slots(&current),
        [pair("current", &first), pair("candidate", &second)]
    );
    let verified = exact(&a, CARD, "candidate", &second, None);
    assert_eq!(
        verified["object"],
        json!({
            "sizeBytes":models[1].len(), "format":"glb", "byteVerification":"sha256Matched"
        })
    );
    assert_eq!(
        verified["revision"],
        json!({"slot":"candidate","sha256":second,"name":"Model.glb"})
    );
    assert_eq!(
        list(&a, CHAR)["card"],
        json!({"id":CHAR,"kind":"character"})
    );
    exact(&a, CHAR, "current", &first, None);
    assert_eq!(hashes(&a.root), before);

    state().accept(&target).unwrap();
    assert_eq!(object(&target, &models[2]), last);
    state().accept(&target).unwrap();
    let rejected = object(&target, &models[3]);
    let rejected_file = state().get(Slot::Candidate).unwrap().path(&target);
    state().keep(&target).unwrap();
    assert!(rejected_file.is_file());
    assert!(first_file.is_file());
    assert_eq!(fs::read(&first_file).unwrap(), models[0]);
    let before = hashes(&a.root);
    assert_eq!(
        slots(&list(&a, CARD)),
        [pair("current", &last), pair("previous", &second)]
    );
    assert_eq!(slots(&list(&b, CARD)), [pair("current", &last)]);
    let arch = list(&a, CARD);
    assert_eq!(arch["archiveLimit"], crate::workspace::ARCHIVE_LIMIT);
    assert_eq!(
        arch["archived"],
        json!([{"slot":"archived","sha256":first,"name":"Model.glb"}])
    );
    let archived = exact(&a, CARD, "archived", &first, None);
    assert_eq!(archived["revision"], arch["archived"][0]);
    assert_eq!(archived["object"]["sizeBytes"], models[0].len());
    assert_eq!(archived["object"]["byteVerification"], "sha256Matched");
    assert_eq!(list(&b, CARD)["archived"], json!([]));
    exact(
        &a,
        CARD,
        "archived",
        &rejected,
        Some("not a registered archive"),
    );
    exact(
        &a,
        DECOY,
        "archived",
        &first,
        Some("not a registered archive"),
    );
    exact(
        &b,
        CARD,
        "archived",
        &first,
        Some("not a registered archive"),
    );
    assert!(
        call(&a, "asset_get", json!({"id":CARD}), None)["review"]
            .get("archived")
            .is_none()
    );

    for slot in ["current", "candidate", "previous"] {
        exact(
            &a,
            CARD,
            slot,
            &first,
            Some(if slot == "candidate" {
                "slot is empty"
            } else {
                "does not match"
            }),
        );
    }
    exact(&a, DECOY, "current", &last, Some("does not match"));
    exact(&a, "asset-ZZZZZZ", "current", &last, Some("not found"));
    exact(&a, CARD, "history", &last, Some("Choose current"));
    exact(&a, CARD, "current", "../file", Some("64-character"));
    call(
        &b,
        "review_get_manifest",
        query(&a, CARD, "current", &last),
        Some("project does not match"),
    );
    assert_eq!(hashes(&a.root), before);
    assert_eq!(hashes(&b.root), b_start);

    state().restore(&target).unwrap();
    let restored = hashes(&a.root);
    exact(&a, CARD, "current", &last, Some("does not match"));
    exact(&a, CARD, "current", &second, None);
    exact(&a, CARD, "previous", &last, None);
    exact(&a, CARD, "archived", &first, None);
    assert_eq!(hashes(&a.root), restored);

    let file = state().get(Slot::Current).unwrap().path(&target);
    let mut changed = models[1].clone();
    changed[0] ^= 0x80; // same length, distinct content
    fs::write(&file, changed).unwrap();
    let damaged = hashes(&a.root);
    assert_eq!(list(&a, CARD)["byteVerification"], "notChecked");
    exact(
        &a,
        CARD,
        "current",
        &second,
        Some("does not match its SHA-256"),
    );
    assert_eq!(hashes(&a.root), damaged);
    #[cfg(unix)]
    {
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&first_file, &file).unwrap();
        exact(&a, CARD, "current", &second, Some("regular project file"));
        fs::remove_file(&file).unwrap();
        fs::hard_link(&first_file, &file).unwrap();
        exact(&a, CARD, "current", &second, Some("regular project file"));
        fs::remove_file(&file).unwrap();
    }
    fs::write(&file, &models[1]).unwrap();
    assert_eq!(hashes(&a.root), restored);
    assert_eq!(hashes(&b.root), b_start);
    let index = target.join("review.json");
    let saved = fs::read(&index).unwrap();
    fs::write(&index, "{\"/never/expose/this/file.glb\":42}").unwrap();
    let broken = hashes(&a.root);
    call(
        &a,
        "review_list_versions",
        json!({"projectId":a.id,"id":CARD}),
        Some("Cannot read the saved Review index"),
    );
    exact(
        &a,
        CARD,
        "current",
        &second,
        Some("Cannot read the saved Review index"),
    );
    assert_eq!(hashes(&a.root), broken);
    fs::write(index, saved).unwrap();
    assert_eq!(hashes(&a.root), restored);

    // A native portable backup includes the linked archival bytes and excludes
    // the orphaned rejected Candidate, even though its blob still exists.
    let project = projects::Project::open(&a.root).unwrap();
    let library = projects::Library::at(d.path().join("library"));
    let backup = library.backup(&project, None).unwrap();
    let payload = backup.join("files");
    let relative_first = first_file.strip_prefix(&a.root).unwrap();
    let relative_rejected = rejected_file.strip_prefix(&a.root).unwrap();
    assert_eq!(fs::read(payload.join(relative_first)).unwrap(), models[0]);
    assert!(!payload.join(relative_rejected).exists());
    let copy = library.restore(&backup).unwrap();
    assert_ne!(copy.info.id, a.id);
    let restored_card = Scope {
        root: copy.root.clone(),
        id: copy.info.id.clone(),
    };
    let before_copy = hashes(&copy.root);
    exact(&restored_card, CARD, "archived", &first, None);
    exact(
        &restored_card,
        CARD,
        "archived",
        &rejected,
        Some("not a registered archive"),
    );
    assert_eq!(hashes(&copy.root), before_copy);

    let mut broken = models[0].clone();
    broken[0] ^= 0x80;
    fs::write(&first_file, &broken).unwrap();
    let damaged = hashes(&a.root);
    exact(
        &a,
        CARD,
        "archived",
        &first,
        Some("does not match its SHA-256"),
    );
    assert!(library.backup(&project, None).is_err());
    assert_eq!(hashes(&a.root), damaged);
    fs::write(&first_file, &models[0]).unwrap();
    fs::write(payload.join(relative_first), broken).unwrap();
    let home = library.home().unwrap();
    let before_failed_restore = fs::read_dir(&home).unwrap().count();
    assert!(library.restore(&backup).is_err());
    assert_eq!(fs::read_dir(home).unwrap().count(), before_failed_restore);
}

#[test]
fn scoped_module_workbench_context_over_stdio_only_reads_exact_approved_geometry() {
    use crate::asset_studio_jobs::{self as jobs, catalog::Decision};
    use std::borrow::Cow;
    let t = tempfile::tempdir().unwrap();
    let (s, _, draft, model, mut args) = module_registration_fixture(t.path());
    let raw = fs::read(&model).unwrap();
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    doc["nodes"][0]["name"] = json!("Exact Module mesh");
    glb.json = Cow::Owned(serde_json::to_vec(&doc).unwrap());
    let bytes = glb.to_vec().unwrap();
    fs::write(s.root.join("production-model-inbox/model.glb"),&bytes).unwrap();
    let hash=format!("{:x}",Sha256::digest(&bytes));
    args["expectedSha256"]=json!(hash);
    let req=register_for_submit(&s,&args);
    let pending=call(&s,RETURN_SUBMIT,req.clone(),None);
    let waiting=json!({"projectId":s.id,"mode":"asset-module",
        "assetJobId":draft.id,"assetItemId":args["itemId"],"expectedRevision":pending["workflowRevision"]});
    let waiting_files=hashes(&s.root);
    call(&s,"model_workbench_get_context",waiting,Some("Review the current pending Module"));
    assert_eq!(hashes(&s.root),waiting_files);
    let approved=review_submitted(&s,Decision::Accept);
    let stage=jobs::get(&s.root,&s.id,&draft.id).unwrap();
    let input=json!({"projectId":s.id,"mode":"asset-module",
        "assetJobId":approved.id,"assetItemId":args["itemId"],"expectedRevision":stage["workflow"]["revision"]});
    let before=hashes(&s.root);
    let result=call(&s,"model_workbench_get_context",input.clone(),None);
    assert_eq!(result["mode"],"asset-module");
    assert_eq!(result["assetJobId"],approved.id);
    assert_eq!(result["assetItemId"],args["itemId"]);
    assert_eq!(result["source"]["artifactId"],hash);
    assert_eq!(result["source"]["acceptedCandidateId"],pending["candidateIds"][0]);
    assert_eq!(result["targets"],json!([{"node":0,"name":"Exact Module mesh"}]));
    assert_eq!(result["rendererConfirmed"],false);
    assert_eq!(result["startsBlender"],false);
    assert_eq!(result["mutatesProject"],false);
    let mut bound=input.clone();bound["artifactId"]=json!(hash);
    assert_eq!(call(&s,"model_workbench_get_context",bound.clone(),None),result);
    bound["artifactId"]=json!("f".repeat(64));
    let refusal=call(&s,"model_workbench_get_context",bound,Some("approved inputs changed"));
    assert!(!refusal.to_string().contains(&s.root.to_string_lossy().to_string()));
    let mut wrong=input.clone();wrong["assetItemId"]=json!(uuid::Uuid::new_v4());
    call(&s,"model_workbench_get_context",wrong,Some("does not belong"));
    let mut mixed=input.clone();mixed["id"]=json!("character-wrong");
    call(&s,"model_workbench_get_context",mixed,Some("exact Module mode"));
    let mut stale=input.clone();stale["expectedRevision"]=req["expectedRevision"].clone();
    call(&s,"model_workbench_get_context",stale,Some("approved inputs changed"));
    assert_eq!(hashes(&s.root),before);
    let shown=jobs::archive::prepare(&s.root,&s.id,&approved).unwrap();
    jobs::archive::confirm(&shown,||Ok(())).unwrap();
    let archived=hashes(&s.root);
    call(&s,"model_workbench_get_context",input.clone(),Some("not in Geometry"));
    assert_eq!(hashes(&s.root),archived);
    let rows=jobs::archive::list(&s.root,&s.id).unwrap();
    jobs::archive::restore(&rows,&approved.id,||Ok(())).unwrap();
    let restored=hashes(&s.root);
    call(&s,"model_workbench_get_context",input,Some("approved inputs changed"));
    assert_eq!(hashes(&s.root),restored);
}

#[test]
fn scoped_module_preview_status_decodes_only_the_approved_direct_glb() {
    use crate::asset_studio_jobs::{self as jobs,catalog::{Decision,image_roles::module_return}};
    let t=tempfile::tempdir().unwrap();
    let (scope,_,draft,model,mut source)=module_registration_fixture(t.path());
    let raw=fs::read(model).unwrap();
    let mut glb=gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc:J=serde_json::from_slice(&glb.json).unwrap();
    doc["nodes"][0]["name"]=json!("Audited direct-preview mesh");
    let mut encoded=serde_json::to_vec(&doc).unwrap();
    encoded.resize(encoded.len().next_multiple_of(4),b' ');
    glb.json=std::borrow::Cow::Owned(encoded);
    let model=glb.to_vec().unwrap();
    fs::write(scope.root.join("production-model-inbox/model.glb"),&model).unwrap();
    let expected_sha=format!("{:x}",Sha256::digest(&model));
    source["expectedSha256"]=json!(expected_sha);
    let submitted=call(&scope,RETURN_SUBMIT,register_for_submit(&scope,&source),None);
    let args=|revision:J|json!({"projectId":scope.id,"assetJobId":draft.id,"assetItemId":source["itemId"],
        "expectedRevision":revision,"artifactId":expected_sha});
    let tool="model_workbench_asset_preview_status";
    let pending=hashes(&scope.root);
    call(&scope,tool,args(submitted["workflowRevision"].clone()),Some("Review the current pending Module"));
    assert_eq!(hashes(&scope.root),pending);
    let accepted=review_submitted(&scope,Decision::Accept);
    let rev=jobs::get(&scope.root,&scope.id,&draft.id).unwrap()["workflow"]["revision"].clone();
    let bound=args(rev.clone());
    let before=hashes(&scope.root);
    let context=call(&scope,"model_workbench_get_context",json!({"projectId":scope.id,"mode":"asset-module",
        "assetJobId":draft.id,"assetItemId":source["itemId"],"expectedRevision":rev}),None);
    assert_eq!(context["previewStatus"]["arguments"],bound);
    let status=call(&scope,tool,bound.clone(),None);
    assert_eq!(status["status"],"ready-for-native-preview");
    assert_eq!(status["previewKind"],"direct-accepted-glb");
    assert_eq!(status["sourceSha256"],expected_sha);
    assert_eq!(status["acceptedCandidateId"],submitted["candidateIds"][0]);
    assert!(status["triangles"].as_u64().unwrap()>0);
    assert_eq!(status["rendererConfirmed"],false);
    assert_eq!(status["startsBlender"],false);
    let mut wrong=bound.clone();wrong["assetItemId"]=json!(uuid::Uuid::new_v4());
    call(&scope,tool,wrong,Some("does not belong"));
    let mut wrong=bound.clone();wrong["artifactId"]=json!("0".repeat(64));
    call(&scope,tool,wrong,Some("approved inputs changed"));
    assert_eq!(hashes(&scope.root),before);
    let source_path=scope.root.join(module_return::STORE).join(&accepted.id).join(source["itemId"].as_str().unwrap())
        .join(format!("{}.glb",submitted["candidateIds"][0].as_str().unwrap()));
    let mut damaged=fs::read(&source_path).unwrap();damaged[12]^=1;
    fs::write(&source_path,&damaged).unwrap();
    let frozen=hashes(&scope.root);
    call(&scope,tool,bound,Some("exact approved Module GLB changed"));
    assert_eq!(hashes(&scope.root),frozen);
}

#[test]
fn scoped_module_workbench_prepares_exact_color_brief_without_writes() {
    use crate::asset_studio_jobs::{self as jobs, catalog::Decision};
    use std::borrow::Cow;
    let temp=tempfile::tempdir().unwrap();
    let (s,_,draft,model,mut args)=module_registration_fixture(temp.path());
    let raw=fs::read(&model).unwrap();
    let mut glb=gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc:J=serde_json::from_slice(&glb.json).unwrap();
    doc["nodes"][0]["name"]=json!("Stable Module mesh");
    glb.json=Cow::Owned(serde_json::to_vec(&doc).unwrap());
    let bytes=glb.to_vec().unwrap();
    fs::write(s.root.join("production-model-inbox/model.glb"),&bytes).unwrap();
    let digest=format!("{:x}",Sha256::digest(&bytes));
    args["expectedSha256"]=json!(digest);
    let req=register_for_submit(&s,&args);
    let pending=call(&s,RETURN_SUBMIT,req,None);
    let waiting=json!({"projectId":s.id,"assetJobId":draft.id,"assetItemId":args["itemId"],
        "expectedRevision":pending["workflowRevision"],"artifactId":digest,"purpose":"inspection"});
    let pending_files=hashes(&s.root);
    call(&s,"model_workbench_prepare_request",waiting.clone(),Some("Review the current pending Module"));
    assert_eq!(hashes(&s.root),pending_files);
    let current=review_submitted(&s,Decision::Accept);
    let mut input=waiting;
    input["expectedRevision"]=json!(current.exact_view_revision(&s.id));
    let before=hashes(&s.root);
    let result=call(&s,"model_workbench_prepare_request",input.clone(),None);
    let ctx=&result["context"];
    assert_eq!(ctx["acceptedCandidateId"],pending["candidateIds"][0]);
    assert_eq!(ctx["artifactId"],digest);
    assert_eq!(ctx["colorReferences"].as_array().unwrap().len(),3);
    for role in ["original","image:front","image:side"] {
        assert!(ctx["colorReferences"].as_array().unwrap().iter().any(|entry| entry["role"]==role));
    }
    assert_eq!(ctx["userNote"],"");
    assert_eq!(result["startsBlender"],false);
    assert_eq!(result["mutatesProject"],false);
    let markdown=result["markdown"].as_str().unwrap();
    assert!(markdown.contains("Do not edit the approved source"));
    assert!(!markdown.contains(&s.root.display().to_string()));
    assert_eq!(call(&s,"model_workbench_prepare_request",input.clone(),None),result);
    let mut wrong=input.clone();wrong["artifactId"]=json!("a".repeat(64));
    call(&s,"model_workbench_prepare_request",wrong,Some("approved inputs changed"));
    let mut wrong=input.clone();wrong["assetItemId"]=json!(uuid::Uuid::new_v4());
    call(&s,"model_workbench_prepare_request",wrong,Some("does not belong"));
    let mut wrong=input.clone();wrong["purpose"]=json!("textures");
    call(&s,"model_workbench_prepare_request",wrong,Some("supported purpose"));
    let mut wrong=input.clone();wrong["purpose"]=json!("geometry");
    call(&s,"model_workbench_prepare_request",wrong.clone(),Some("short edit note"));
    wrong["note"]=json!("Move the N edge.\nKeep UVs unchanged.");
    let prepared=call(&s,"model_workbench_prepare_request",wrong,None);
    assert_eq!(prepared["context"]["userNote"],"Move the N edge.\nKeep UVs unchanged.");
    assert_eq!(hashes(&s.root),before);
    let stage=jobs::get(&s.root,&s.id,&current.id).unwrap();
    assert_eq!(stage["workflow"]["revision"],current.exact_view_revision(&s.id));
}

#[test]
fn checkpoint_preserves_displaced_exact_glb_and_restores_only_as_candidate() {
    use crate::{assets_catalog::{Catalog,Kind},asset_studio_jobs::catalog::image_roles::readiness,workspace::{Review,Slot,ARCHIVE_LIMIT}};
    use std::borrow::Cow;
    let temp=tempfile::tempdir().unwrap();
    let library=projects::Library::at(temp.path().join("library"));
    let project=library.create("Exact checkpoint and portable restore").unwrap();
    let art=readiness::textured_fixture(false);
    let (cat,initial)=Catalog::open(&project.root).unwrap().add(&project.root,"Same name.glb",Kind::Prop,&art).unwrap();
    let original=cat.selected().unwrap().id.clone();
    let (_,same)=cat.add(&project.root,"Same name.glb",Kind::Prop,&art).unwrap();
    let catalog=Catalog::open(&project.root).unwrap();
    let other=catalog.selected().unwrap().id.clone();
    let folder=catalog.get(&original).unwrap().path(&project.root);
    let old=initial.current.as_ref().unwrap().clone();
    assert_eq!(same.current.as_ref().unwrap().id(),old.id());
    let s=Scope {root:project.root.clone(),id:project.info.id.clone()};
    let pin=json!({"projectId":s.id,"id":original,"slot":"current",
        "artifactId":old.id(),"expectedCurrentSha256":old.id()});
    let receipt=call(&s,"checkpoint_create",pin.clone(),None);
    assert_eq!(receipt["created"],true);
    let saved_id=receipt["checkpoint"]["id"].clone();
    assert_eq!(call(&s,"checkpoint_create",pin,None)["created"],false);
    let mut live=Review::open(&folder).unwrap();
    for i in 0..ARCHIVE_LIMIT+3 {
        let mut glb=gltf::binary::Glb::from_slice(&art).unwrap();
        let mut doc:J=serde_json::from_slice(&glb.json).unwrap();
        doc["asset"]["extras"]=json!(i);
        glb.json=Cow::Owned(serde_json::to_vec(&doc).unwrap());
        let newer=glb.to_vec().unwrap();
        live=live.stage(&folder,"Same name.glb",&newer).unwrap().0.accept(&folder).unwrap();
    }
    assert!(live.archived().iter().all(|r|r.id()!=old.id()));
    assert_eq!(live.checkpoints().len(),1);
    let restore=json!({"projectId":s.id,"id":original,"checkpointId":saved_id,
        "expectedCurrentSha256":live.current.as_ref().unwrap().id()});
    let mut wrong=restore.clone(); wrong["id"]=json!(other); wrong["expectedCurrentSha256"]=json!(old.id());
    call(&s,"checkpoint_restore",wrong,Some("not owned by this active card"));
    let backup=library.backup(&project,None).unwrap();
    let portable=library.restore(&backup).unwrap();
    let ps=Scope {root:portable.root.clone(),id:portable.info.id.clone()};
    let mut carried=restore.clone(); carried["projectId"]=json!(ps.id);
    let outcome=call(&ps,"checkpoint_restore",carried.clone(),None);
    assert_eq!(outcome["staged"],true);
    assert_eq!(outcome["approved"],false);
    let restored_folder=portable.root.join("assets").join(&original);
    let resulting=Review::open(&restored_folder).unwrap();
    assert_eq!(resulting.candidate.as_ref().unwrap().id(),old.id());
    assert_eq!(resulting.current,live.current);
    assert_eq!(resulting.checkpoints(),live.checkpoints());
    assert_eq!(fs::read(old.path(&restored_folder)).unwrap(),art);
    assert_eq!(call(&ps,"checkpoint_restore",carried.clone(),None)["staged"],false);
    let mut tampered=art.clone();
    *tampered.last_mut().unwrap()^=1;
    fs::write(old.path(&restored_folder),tampered).unwrap();
    let before=hashes(&ps.root);
    let value=rpc(&ps,"tools/call",json!({"name":"checkpoint_restore","arguments":carried}));
    assert_eq!(value["isError"],true);
    assert_eq!(hashes(&ps.root),before);
    assert!(Review::open(&folder).unwrap().candidate.is_none());
}

#[test]
fn scoped_storage_audit_reports_real_checksum_errors_without_reading_unknown_content() {
    let t = tempfile::tempdir().unwrap();
    let scope = fixture(&t.path().join("project"), "project-AABBCCDDEEFF");
    let character = scope.root.join("characters").join(CHAR);
    let id = object(&character, &crate::asset_studio_jobs::catalog::image_roles::readiness::textured_fixture(false));
    fs::write(scope.root.join("unregistered-secret.txt"),b"never part of a native storage report").unwrap();
    let call_local = |name: &str, args: J| scope.call(name, args.as_object().unwrap());
    let diag = call_local("mcp_diagnostics_get",json!({"projectId":scope.id})).unwrap();
    assert_eq!(diag["scope"], "verified-for-this-request");
    assert_eq!(diag["currentClient"], "unknown");
    let mut args = json!({"projectId":scope.id,"kind":"character","id":CHAR});
    let layout = call_local("storage_layout_status",args.clone()).unwrap();
    assert_eq!(layout["paths"]["productionFiles"], format!("characters/{CHAR}/production-files"));
    assert_eq!(layout["existenceChecked"], false);
    let steady = call_local("storage_audit", args.clone()).unwrap();
    assert!(!steady.to_string().contains("unregistered-secret"));
    assert!(!steady.to_string().contains(scope.root.to_str().unwrap()));
    assert_eq!(steady["audit"]["allRecordedChecksumsVerified"],true);
    assert_eq!(steady["audit"]["checksumVerifiedFiles"],1);
    let path = character.join("objects").join(format!("{id}.glb"));
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path,&bytes).unwrap();
    let changed = call_local("storage_audit",args.clone()).unwrap();
    assert_eq!(changed["audit"]["allRecordedChecksumsVerified"],false);
    assert!(changed["audit"]["entries"].as_array().unwrap().iter().any(|e| e["byteStatus"]=="checksumMismatch"));
    args["maxEntries"] = json!(1);
    let first = call_local("storage_audit",args.clone()).unwrap();
    assert_eq!(first["audit"]["truncated"],true);
    assert_eq!(first["audit"]["nextOffset"],1);
    args["offset"] = json!(1);
    let next = call_local("storage_audit",args.clone()).unwrap();
    assert_eq!(next["audit"]["entries"][0]["path"],format!("characters/{CHAR}/review.json"));
    assert_eq!(next["audit"]["allRecordedChecksumsVerified"],false);
    args["projectId"] = json!("project-WrongOwner");
    assert!(call_local("storage_audit",args).is_err());
    assert_eq!(fs::read(&path).unwrap(),bytes);
    assert!(scope.root.join("unregistered-secret.txt").is_file());
}

#[test]
fn manual_asset_version_import_preserves_exact_parent_and_only_stages_candidate() {
    use crate::asset_studio_jobs::catalog::image_roles::readiness;
    use crate::assets_catalog::{Catalog,Kind};
    use std::borrow::Cow;
    let t=tempfile::tempdir().unwrap();
    let library=projects::Library::at(t.path().join("lib"));
    let project=library.create("Asset version import").unwrap();
    let original=readiness::textured_fixture(false);
    let (catalog,before)=Catalog::open(&project.root).unwrap()
        .add(&project.root,"Source.glb",Kind::Prop,&original).unwrap();
    let card=catalog.selected().unwrap();
    let folder=card.path(&project.root);
    let parent=before.current.as_ref().unwrap().id().to_owned();
    let mut mesh=gltf::binary::Glb::from_slice(&original).unwrap();
    let mut doc:J=serde_json::from_slice(&mesh.json).unwrap();
    doc["asset"]["generator"]=json!("Independent Manual GLB fixture");
    let mut j=serde_json::to_vec(&doc).unwrap();
    j.resize(j.len().next_multiple_of(4),b' ');
    mesh.json=Cow::Owned(j);
    let bytes=mesh.to_vec().unwrap();
    let sha=format!("{:x}",Sha256::digest(&bytes));
    let s=Scope{root:project.root.clone(),id:project.info.id.clone()};
    let inbox=s.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let model=inbox.join("new.glb");
    fs::write(&model,&bytes).unwrap();
    let good=json!({"projectId":s.id,"id":card.id,"parentArtifactId":parent,
        "relativePath":"production-model-inbox/new.glb","expectedSha256":sha});
    let mut stale=good.clone();stale["parentArtifactId"]=json!("f".repeat(64));
    call(&s,"artifact_register_version",stale,Some("Current changed"));
    let mut other=good.clone();other["relativePath"]=json!("../new.glb");
    call(&s,"artifact_register_version",other,Some("production-model-inbox"));
    assert!(Review::open(&folder).unwrap().candidate.is_none());
    let pending=call(&s,"artifact_register_version",good.clone(),None);
    assert_eq!(pending["approved"],false);
    assert_eq!(pending["productionAuditRecorded"],false);
    assert_eq!(pending["idempotent"],false);
    let after=Review::open(&folder).unwrap();
    assert_eq!(after.current,before.current);
    assert_eq!(after.previous,before.previous);
    let candidate=after.candidate.as_ref().unwrap();
    assert_eq!(fs::read(candidate.path(&folder)).unwrap(),bytes);
    assert_eq!(candidate.manual_version.as_ref().unwrap().baseline_sha256,parent);
    let result=call(&s,"review_get_manifest",json!({"projectId":s.id,"id":card.id,"slot":"candidate",
        "expectedSha256":sha}),None);
    assert_eq!(result["revision"]["manualVersion"]["parentArtifactId"],parent);
    let family=|artifact:&str,limit:u64,offset:u64|json!({"projectId":s.id,"id":card.id,
        "artifactId":artifact,"limit":limit,"offset":offset});
    let manifest=|artifact:&str,slot:&str|json!({"projectId":s.id,"id":card.id,"artifactId":artifact,"slot":slot});
    let frozen_before=hashes(&s.root);
    let family_of_child=call(&s,"artifact_list_versions",family(&sha,10,0),None);
    assert_eq!(family_of_child["retainedRootArtifactId"],parent);
    assert_eq!(family_of_child["lineageComplete"],true);
    assert_eq!(family_of_child["versions"][0]["sha256"],parent);
    assert_eq!(family_of_child["versions"][1]["sha256"],sha);
    assert_eq!(family_of_child["byteVerification"],"notChecked");
    let second_page=call(&s,"artifact_list_versions",family(&parent,1,1),None);
    assert_eq!(second_page["total"],2);
    assert_eq!(second_page["versions"][0]["sha256"],sha);
    let proof=call(&s,"artifact_get_manifest",manifest(&sha,"candidate"),None);
    assert_eq!(proof["object"]["byteVerification"],"sha256Matched");
    assert_eq!(proof["dependencies"][0]["sha256"],parent);
    assert_eq!(proof["dependencies"][0]["byteVerification"],"notChecked");
    let reported=candidate.path(&folder);
    let mut altered=bytes.clone(); altered[12]^=1;
    fs::write(&reported,&altered).unwrap();
    let damage_snapshot=hashes(&s.root);
    call(&s,"artifact_get_manifest",manifest(&sha,"candidate"),Some("does not match its SHA-256"));
    assert_eq!(call(&s,"artifact_list_versions",family(&sha,10,0),None)["byteVerification"],"notChecked");
    assert_eq!(hashes(&s.root),damage_snapshot);
    fs::write(&reported,&bytes).unwrap();
    call(&s,"artifact_get_manifest",manifest(&sha,"current"),Some("does not match"));
    let mut foreign=family(&sha,10,0);foreign["projectId"]=json!("another");
    call(&s,"artifact_list_versions",foreign,Some("not match"));
    call(&s,"artifact_list_versions",family(&"a".repeat(64),10,0),Some("not a retained version"));
    assert_eq!(hashes(&s.root),frozen_before);
    assert_eq!(call(&s,"artifact_register_version",good.clone(),None)["idempotent"],true);
    let mut damaged=bytes.clone();
    *damaged.last_mut().unwrap()^=1;
    fs::write(&model,damaged).unwrap();
    call(&s,"artifact_register_version",good,Some("SHA-256"));
    assert_eq!(Review::open(&folder).unwrap(),after);
    assert_eq!(fs::read(after.current.as_ref().unwrap().path(&folder)).unwrap(),original);

    // Approve only explicitly, then compact old Review history. Each new
    // native return becomes Current while keeping the retained parent of
    // the manually imported revision (which now sits at the archive tail).
    let mut live=after.accept(&folder).unwrap();
    for i in 0..=crate::workspace::ARCHIVE_LIMIT {
        doc["asset"]["generator"]=json!(format!("Compaction fixture {i}"));
        let mut json=serde_json::to_vec(&doc).unwrap();
        json.resize(json.len().next_multiple_of(4),b' ');
        mesh.json=Cow::Owned(json);
        live=live.stage(&folder,"Independent later.glb",&mesh.to_vec().unwrap()).unwrap().0
            .accept(&folder).unwrap();
    }
    assert!(live.archived().iter().any(|r|r.id()==sha));
    assert!(!live.archived().iter().any(|r|r.id()==parent));
    let frozen=hashes(&s.root);
    let retained=call(&s,"artifact_list_versions",family(&sha,10,0),None);
    assert_eq!(retained["retainedRootArtifactId"],sha);
    assert_eq!(retained["lineageComplete"],false);
    assert_eq!(retained["total"],1);
    assert_eq!(call(&s,"artifact_get_manifest",manifest(&sha,"archived"),None)["dependencies"][0]["sha256"],parent);
    call(&s,"artifact_list_versions",family(&parent,10,0),Some("not a retained version"));
    assert_eq!(hashes(&s.root),frozen);
    let parent_dir=t.path().join("backups");
    fs::create_dir(&parent_dir).unwrap();
    let backup=project.backup(&parent_dir).unwrap();
    let parent_path=Path::new("assets").join(&card.id).join("objects").join(format!("{parent}.glb"));
    assert_eq!(fs::read(backup.join("files").join(parent_path)).unwrap(),original);
}

#[test]
fn scoped_photo_recovery_restores_exact_receipt_without_replacing_partial_files() {
    let t=tempfile::tempdir().unwrap();
    let (s,_project,draft,_model,source)=module_registration_fixture(t.path());
    let op=&source["operationId"];
    let relative=format!("asset-studio-photo-exports/{}/{}",draft.id,op.as_str().unwrap());
    let directory=s.root.join(&relative);
    let args=json!({"projectId":s.id,"id":draft.id,"expectedRevision":source["expectedRevision"],"operationId":op});
    let frozen=hashes(&s.root);
    let bytes=hashes(&directory);
    assert!(!bytes.is_empty());
    let data=call(&s,"asset_job_photos_recreate",args.clone(),None);
    assert_eq!(data["status"],"already-intact");
    assert_eq!(data["newOperationRegistered"],false);
    assert_eq!(hashes(&s.root),frozen);

    let mut foreign=args.clone();foreign["operationId"]=json!(uuid::Uuid::new_v4());
    call(&s,"asset_job_photos_recreate",foreign,Some("no longer registered"));
    let mut stale=args.clone();stale["expectedRevision"]=json!(0);
    assert!(s.call("asset_job_photos_recreate",stale.as_object().unwrap()).is_err());
    assert_eq!(hashes(&s.root),frozen);

    let outside=t.path().join("removed-original-managed-copy");
    fs::rename(&directory,&outside).unwrap();
    // An existing empty/partially damaged folder is not permission to replace
    // its contents, even though a valid detached receipt remains.
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("keep-me.txt"),b"fixture marker").unwrap();
    let partial=hashes(&s.root);
    call(&s,"asset_job_photos_recreate",args.clone(),Some("not overwritten"));
    assert_eq!(hashes(&s.root),partial);
    fs::remove_file(directory.join("keep-me.txt")).unwrap();
    fs::remove_dir(&directory).unwrap();

    let data=call(&s,"asset_job_photos_recreate",args.clone(),None);
    assert_eq!(data["status"],"recreated");
    assert_eq!(data["operationId"],*op);
    assert_eq!(data["directory"],relative);
    assert_eq!(data["newOperationRegistered"],false);
    assert_eq!(hashes(&directory),bytes);
    assert_eq!(hashes(&s.root),frozen);
    let read=call(&s,"asset_job_photos_read",args,None);
    assert_eq!(read["operationId"],*op);
    assert_eq!(read["current"],true);
}

#[test]
fn native_character_stage_artifacts_verify_exact_index_and_never_use_fallback_bytes() {
    use crate::production::{Route,Part,Face,Slot};
    let temp=tempfile::tempdir().unwrap();
    let lib=projects::Library::at(temp.path().join("library"));
    let p=lib.create("Native production stage history").unwrap();
    let s=Scope{root:p.root.clone(),id:p.info.id.clone()};
    let first=temp.path().join("first.png");
    let second=temp.path().join("second.png");
    image::RgbImage::from_pixel(36,32,image::Rgb([81,45,120])).save(&first).unwrap();
    image::RgbImage::from_pixel(36,32,image::Rgb([71,55,110])).save(&second).unwrap();
    let cat=characters::Catalog::default().create(&s.root,"Character").unwrap();
    let id=cat.selected().unwrap().id.clone();
    let cat=cat.import_reference(&s.root,&id,&first).unwrap().create(&s.root,"Character").unwrap();
    let other=cat.selected().unwrap().id.clone();
    let cat=cat.import_reference(&s.root,&other,&first).unwrap();
    let card=cat.get(&id).unwrap();
    let refs=card.references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
    let folder=card.path(&s.root);
    let slot=Slot::View(Part::Head,Face::Front,false);
    let same_pixels_elsewhere=Slot::View(Part::Body,Face::Front,false);
    let old=Route::open(&folder).unwrap().advance(&folder,&refs).unwrap().ingest(&folder,slot,&first).unwrap();
    let first_sha=old.get(slot).unwrap().sha256.clone();
    let current=old.ingest(&folder,slot,&second).unwrap().ingest(&folder,same_pixels_elsewhere,&first).unwrap();
    let second_sha=current.get(slot).unwrap().sha256.clone();
    let b=|v,h:&str|json!({"projectId":s.id,"id":id,"mode":"character-stage","expectedRevision":current.revision,
        "expectedSourceSha256s":refs,"stageSlot":slot.key(),"artifactId":h,"version":v});
    let pinned=hashes(&s.root);
    let history=call(&s,"artifact_list_versions",b(0,&first_sha),None);
    assert_eq!(history["versions"].as_array().unwrap().len(),2);
    assert_eq!(history["versions"][0]["state"],"retained");
    assert_eq!(history["versions"][1]["state"],"current");
    let exact=call(&s,"artifact_get_manifest",b(0,&first_sha),None);
    assert_eq!(exact["byteVerification"],"sha256Matched");
    assert!(exact.get("path").is_none());
    call(&s,"artifact_get_manifest",b(1,&first_sha),Some("does not match"));
    let mut other_slot=b(1,&second_sha);other_slot["stageSlot"]=json!(same_pixels_elsewhere.key());
    call(&s,"artifact_get_manifest",other_slot,Some("does not match"));
    let mut foreign=b(0,&first_sha);foreign["id"]=json!(other);
    call(&s,"artifact_get_manifest",foreign,Some("Cannot read the saved production route"));
    let mut stale=b(0,&first_sha);stale["expectedRevision"]=json!(old.revision);
    call(&s,"artifact_list_versions",stale,Some("revision changed"));
    assert_eq!(hashes(&s.root),pinned);
    let target=current.get(slot).unwrap().path(&folder);
    let mut damaged=fs::read(&target).unwrap();
    damaged[12]^=1;
    fs::write(&target,damaged).unwrap();
    let inactive=hashes(&s.root);
    call(&s,"artifact_get_manifest",b(1,&second_sha),Some("does not match its SHA-256"));
    assert_eq!(call(&s,"artifact_list_versions",b(1,&second_sha),None)["byteVerification"],"notChecked");
    assert_eq!(hashes(&s.root),inactive);
}

#[test]
fn scoped_single_texture_note_package_is_exact_and_never_overwrites() {
    use crate::{asset_studio_jobs::catalog::image_roles::readiness::textured_fixture,
        assets_catalog::{Catalog,Kind},workbench::{MapRole,managed_maps},workbench_asset::Request,
        workbench_asset_notes::{Book,INDEX},workbench_map_notes::{Edit,ImagePoint}};
    let t=tempfile::tempdir().unwrap();
    let lib=projects::Library::at(t.path().join("library"));
    let p=lib.create("Exact packaged texture note").unwrap();
    let scope=Scope{root:p.root.clone(),id:p.info.id.clone()};
    let raw=match std::env::var_os("AETHERFLOW_QA_TEXTURE_NOTE_GLB"){
        Some(real)=>fs::read(real).unwrap(),None=>textured_fixture(false),
    };
    let (catalog,source)=Catalog::default().add(&scope.root,"Same",Kind::Prop,&raw).unwrap();
    let (catalog,_)=catalog.add(&scope.root,"Same",Kind::Prop,&raw).unwrap();
    let id=&catalog.entries[0].id;
    let other=&catalog.entries[1].id;
    let binding=Request{root:scope.root.clone(),asset:id.to_owned(),slot:Slot::Current,
        digest:source.current.as_ref().unwrap().id().into()};
    let (open,_)=binding.clone().open().unwrap();
    let maps=managed_maps(&open).unwrap();
    let map=maps.iter().find(|m|m.request.channel==MapRole::BaseColor).unwrap();
    let book=Book::load(&open).unwrap().write(&open,map,
        Edit::Add(ImagePoint{u:0.4,v:0.6},"Burr on the lower edge".into())).unwrap();
    book.write(&open,map,Edit::Add(ImagePoint{u:0.9,v:0.8},"do not include second note".into())).unwrap();
    let notes=fs::read(scope.root.join(INDEX)).unwrap();
    let ids=json!({"projectId":scope.id,"assetId":id,"slot":"current",
        "expectedSha256":binding.digest,"noteId":1});
    let result=call(&scope,"texture_annotation_get",ids.clone(),None);
    let mut arg=ids;
    arg["expectedNoteSha256"]=result["noteSha256"].clone();
    assert!(result["noteSha256"].as_str().is_some_and(characters::valid_digest));
    let prepare="texture_annotation_prepare_repair";
    let before=hashes(&scope.root);
    for (key,value,error) in [
        ("projectId",json!("different"),"does not match this session"),
        ("assetId",json!(other),"does not belong"),
        ("noteId",json!(2),"receipt SHA-256"),
        ("expectedNoteSha256",json!("0".repeat(64)),"receipt SHA-256"),
        ("destination",json!("/not-authorized"),"Unknown argument"),
    ] {
        let mut wrong=arg.clone(); wrong[key]=value;
        call(&scope,prepare,wrong,Some(error));
        assert_eq!(hashes(&scope.root),before);
    }
    let out=call(&scope,prepare,arg.clone(),None);
    assert_eq!(out["status"],"prepared-only");
    assert_eq!(out["repairPerformed"],false);
    let folder=scope.root.join(out["packageDirectory"].as_str().unwrap());
    let manifest=fs::read(folder.join("manifest.json")).unwrap();
    assert_eq!(out["requestSha256"],format!("{:x}",Sha256::digest(&manifest)));
    let desc:J=serde_json::from_slice(&manifest).unwrap();
    assert_eq!(desc["detail"]["x"],result["note"]["x"]);
    assert_eq!(desc["detail"]["y"],result["note"]["y"]);
    assert_eq!(desc["detail"]["defectReport"],"Burr on the lower edge");
    assert_eq!(desc["maskIncluded"],false);
    assert!(!String::from_utf8_lossy(&manifest).contains("second note"));
    let original=folder.join(desc["original"]["path"].as_str().unwrap());
    map.with_export_pixels(&open,|bytes,_,_|{
        assert_eq!(fs::read(&original).unwrap(),bytes);
        Ok(())
    }).unwrap();
    assert_eq!(fs::read_dir(&folder).unwrap().count(),3);
    assert_eq!(fs::read(scope.root.join(INDEX)).unwrap(),notes);
    assert_eq!(Review::open(&binding.folder()).unwrap(),source);
    let after=hashes(&scope.root);
    assert_eq!(call(&scope,prepare,arg.clone(),None)["status"],"already-intact");
    assert_eq!(hashes(&scope.root),after);
    let mut changed=fs::read(&original).unwrap();
    changed[17]^=1;
    fs::write(&original,&changed).unwrap();
    let damaged=hashes(&scope.root);
    call(&scope,prepare,arg.clone(),Some("no file was overwritten"));
    assert_eq!(hashes(&scope.root),damaged);
    fs::remove_dir_all(&folder).unwrap();
    assert_eq!(call(&scope,prepare,arg.clone(),None)["requestSha256"],out["requestSha256"]);
    assert_eq!(fs::read(folder.join("manifest.json")).unwrap(),manifest);
    let portable=lib.backup(&p,None).unwrap();
    let restored=lib.restore(&portable).unwrap();
    let restored_scope=Scope{root:restored.root,id:restored.info.id};
    assert_ne!(restored_scope.id,scope.id);
    assert!(!restored_scope.root.join("texture-note-requests").exists());
    let mut restore_args=arg.clone();
    restore_args["projectId"]=json!(restored_scope.id);
    call(&restored_scope,prepare,restore_args.clone(),Some("receipt SHA-256"));
    restore_args.as_object_mut().unwrap().remove("expectedNoteSha256");
    let restored_note=call(&restored_scope,"texture_annotation_get",restore_args.clone(),None);
    restore_args["expectedNoteSha256"]=restored_note["noteSha256"].clone();
    assert_ne!(restored_note["noteSha256"],out["noteSha256"]);
    let packet=call(&restored_scope,prepare,restore_args,None);
    let restored_folder=restored_scope.root.join(packet["packageDirectory"].as_str().unwrap());
    assert_eq!(fs::read(restored_folder.join(desc["original"]["path"].as_str().unwrap())).unwrap(),
        fs::read(&original).unwrap());
    let latest=Book::load(&open).unwrap();
    latest.write(&open,map,Edit::Remove(1)).unwrap();
    let final_state=hashes(&scope.root);
    call(&scope,prepare,arg,Some("does not belong"));
    assert_eq!(hashes(&scope.root),final_state);
}

#[test]
#[ignore="requires stock Blender 5.3 and the authored two-mesh Assets GLB"]
fn static_join_scoped_mcp_adopts_candidate_and_restores_verified_editable_bundle() {
    use crate::assets_catalog::{Catalog,Kind};
    let t=tempfile::tempdir().unwrap();
    let lib=projects::Library::at(t.path().join("library"));
    let p=lib.create("Verify static join").unwrap();
    let scope=Scope{root:p.root.clone(),id:p.info.id.clone()};
    let raw=fs::read(std::env::var_os("AETHERFLOW_QA_STATIC_JOIN_SOURCE").unwrap()).unwrap();
    let (catalog,review)=Catalog::default().add(&scope.root,"Two physical parts",Kind::Modular,&raw).unwrap();
    let card=catalog.selected().unwrap();
    let folder=card.path(&scope.root);
    let current=review.current.as_ref().unwrap();
    let args=json!({"projectId":scope.id,"id":card.id,"expectedCurrentSha256":current.id(),
        "objects":["Correct this node","Sibling"]});
    const TOOL:&str="blender_assembly_join";
    let before=hashes(&scope.root);
    call(&scope,TOOL,args.clone(),Some("approved Current"));
    assert_eq!(hashes(&scope.root),before);
    catalog.approve(&scope.root,&card.id,current.id()).unwrap();
    let before=hashes(&scope.root);
    for (field,value,message) in [
        ("projectId",json!("foreign-project"),"does not match"),
        ("expectedCurrentSha256",json!("a".repeat(64)),"asset slot changed"),
        ("objects",json!(["Correct this node","Correct this node"]),"exact full set"),
        ("path",json!("/invalid/attempt"),"Unknown argument"),
    ] {
        let mut bad=args.clone();bad[field]=value;
        call(&scope,TOOL,bad,Some(message));
        assert_eq!(hashes(&scope.root),before);
    }
    let r=call(&scope,TOOL,args.clone(),None);
    assert_eq!(r["status"],"pending-review");
    assert_eq!(r["approved"],false);
    assert_eq!(r["triangles"],28);
    assert_eq!(fs::read(current.path(&folder)).unwrap(),raw);
    let saved=Review::open(&folder).unwrap();
    assert_eq!(saved.current.as_ref().unwrap().id(),current.id());
    let chosen=saved.candidate.as_ref().unwrap();
    assert_eq!(chosen.id(),r["artifactId"]);
    let receipt=chosen.manual_version.as_ref().unwrap().static_join.as_ref().unwrap();
    let files=receipt.paths(&folder,chosen.id()).unwrap();
    for (path,expected) in &files{
        assert_eq!(format!("{:x}",Sha256::digest(fs::read(path).unwrap())),*expected);
    }
    let manifest=call(&scope,"artifact_get_manifest",json!({"projectId":scope.id,"id":card.id,
        "artifactId":chosen.id(),"slot":"candidate"}),None);
    assert_eq!(manifest["revision"]["manualVersion"]["provenance"],"native-static-assembly-join");
    assert_eq!(manifest["dependencies"][0]["kind"],"joinBaseline");
    let registered=hashes(&scope.root);
    assert_eq!(call(&scope,TOOL,args.clone(),None)["idempotent"],true);
    assert_eq!(hashes(&scope.root),registered);
    let backup=lib.backup(&p,None).unwrap();
    let reopened=lib.restore(&backup).unwrap();
    let reopened_folder=reopened.root.join("assets").join(&card.id);
    assert_eq!(Review::open(&reopened_folder).unwrap(),saved);
    for (path,_) in &files{
        assert_eq!(fs::read(reopened.root.join(path.strip_prefix(&scope.root).unwrap())).unwrap(),
            fs::read(path).unwrap());
    }
    let report=&files[1].0;
    let mut changed=fs::read(report).unwrap();changed[32]^=1;
    fs::write(report,&changed).unwrap();
    assert!(lib.backup(&p,None).is_err());
    let tampered=hashes(&scope.root);
    call(&scope,TOOL,args,Some("editable output or proof changed"));
    assert_eq!(hashes(&scope.root),tampered);
}

#[test]
#[ignore="requires the representative 87 MiB embedded-texture GLB fixture"]
fn representative_inbox_import_replays_and_stages_exact_heavy_glb() {
    let input=PathBuf::from(std::env::var_os("AETHERFLOW_QA_REPRESENTATIVE_GLB").unwrap());
    let t=tempfile::tempdir().unwrap();
    let lib=projects::Library::at(t.path().join("library"));
    let project=lib.create("Representative heavy Asset").unwrap();
    let scope=Scope{root:project.root.clone(),id:project.info.id.clone()};
    let bytes=fs::read(&input).unwrap();
    assert!((64*1024*1024+1..=crate::glb::ASSET_INBOX_FILE as usize).contains(&bytes.len()));
    let sha=format!("{:x}",Sha256::digest(&bytes));
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    fs::write(inbox.join("source.glb"),&bytes).unwrap();
    let reg=json!({"projectId":scope.id,"relativePath":"production-model-inbox/source.glb",
        "expectedSha256":sha,"kind":"modular","name":"Representative asset",
        "idempotencyKey":"representative-heavy-1"});
    let big=inbox.join("oversized.glb");
    fs::File::create(&big).unwrap().set_len(crate::glb::ASSET_INBOX_FILE+1).unwrap();
    let mut too_big=reg.clone();
    too_big["relativePath"]=json!("production-model-inbox/oversized.glb");
    call(&scope,"asset_register",too_big,Some("128 MiB"));
    assert!(!scope.root.join("assets.json").exists());
    fs::remove_file(big).unwrap();
    let reply=call(&scope,"asset_register",reg.clone(),None);
    assert_eq!(reply["created"],true);
    assert_eq!(reply["selectionChanged"],false);
    let id=reply["assetId"].as_str().unwrap();
    let folder=scope.root.join("assets").join(id);
    let review=Review::open(&folder).unwrap();
    let saved=review.current.as_ref().unwrap();
    assert_eq!(saved.id(),sha);
    assert_eq!(projects::stream(fs::File::open(saved.path(&folder)).unwrap(),std::io::sink(),
        bytes.len() as u64).unwrap().1,sha);
    let request=|slot:&str,digest:&str|json!({"projectId":scope.id,"id":id,"slot":slot,"artifactId":digest});
    assert_eq!(call(&scope,"artifact_get_manifest",request("current",&sha),None)["object"]["byteVerification"],"sha256Matched");
    assert_eq!(call(&scope,"asset_register",reg,None)["replayed"],true);
    let mut envelope=gltf::binary::Glb::from_slice(&bytes).unwrap();
    let mut info:J=serde_json::from_slice(&envelope.json).unwrap();
    info["asset"]["generator"]=json!("Native representative metadata-only review witness");
    let mut encoded=serde_json::to_vec(&info).unwrap();
    encoded.resize(encoded.len().next_multiple_of(4),b' ');
    envelope.json=encoded.into();
    let candidate=envelope.to_vec().unwrap();
    drop(envelope);
    drop(bytes);
    let candidate_sha=format!("{:x}",Sha256::digest(&candidate));
    fs::write(inbox.join("return.glb"),&candidate).unwrap();
    drop(candidate);
    let args=json!({"projectId":scope.id,"id":id,"parentArtifactId":sha,
        "relativePath":"production-model-inbox/return.glb","expectedSha256":candidate_sha});
    let out=call(&scope,"artifact_register_version",args.clone(),None);
    assert_eq!(out["approved"],false);
    assert_eq!(out["artifactId"],candidate_sha);
    let now=Review::open(&folder).unwrap();
    assert_eq!(now.current.as_ref().unwrap(),saved);
    assert_eq!(now.candidate.as_ref().unwrap().id(),candidate_sha);
    assert_eq!(call(&scope,"artifact_register_version",args,None)["idempotent"],true);
    assert_eq!(call(&scope,"artifact_get_manifest",request("candidate",&candidate_sha),None)["object"]["byteVerification"],"sha256Matched");
}

#[test]
#[ignore="requires stock Blender 5.3.1 and the real native six-influence Character portable backup"]
fn rigged_character_inspection_join_keeps_approved_route_and_restores_both_outputs(){
    use crate::production::Route;
    let t=tempfile::tempdir().unwrap();
    let l=projects::Library::at(t.path().join("library"));
    let backup=PathBuf::from(std::env::var_os("AETHERFLOW_QA_STAGE15_APPROVED_BACKUP").unwrap());
    let project=l.restore(&backup).unwrap();
    let scope=Scope{root:project.root.clone(),id:project.info.id.clone()};
    let ch=characters::Catalog::open(&scope.root).unwrap().entries.into_iter().next().unwrap();
    let dir=ch.path(&scope.root);
    assert_eq!(Route::open(&dir).unwrap().completed,16);
    let before=Route::open(&dir).unwrap().reopen(&dir,14).unwrap();
    let approved=before.texture_model().unwrap().clone();
    let sha=approved.sha256.clone();
    let orig=fs::read(approved.path(&dir)).unwrap();
    assert_eq!(orig.len() as u64,approved.bytes);
    let args=json!({"projectId":scope.id,"id":ch.id,"expectedRevision":before.revision,
        "expectedTextureSha256":sha,"objects":["Atelier_upper_body","Atelier_trim","Atelier_head","Atelier_lower_body"]});
    const TOOL:&str="guided_rigged_join_prepare";
    let snapshot=hashes(&scope.root);
    for (field,value,why) in [
        ("projectId",json!("wrong-scope"),"does not match"),("expectedRevision",json!(before.revision-1),"revision changed"),
        ("objects",json!(["Atelier_upper_body","Atelier_upper_body"]),"distinct full mesh"),
        ("expectedTextureSha256",json!("a".repeat(64)),"master changed"),
        ("destination",json!("/never/write"),"Unknown argument"),
    ] {
        let mut b=args.clone(); b[field]=value;
        call(&scope,TOOL,b,Some(why));
        assert_eq!(hashes(&scope.root),snapshot);
    }
    let ok=call(&scope,TOOL,args.clone(),None);
    assert_eq!(ok["status"],"pending-inspection");
    assert_eq!(ok["stageAdvanced"],false);
    assert_eq!(ok["weightMasterChanged"],false);
    assert_eq!(ok["approved"],false);
    assert_eq!(ok["triangles"],4);
    assert_eq!(ok["bones"],6);
    let next=Route::open(&dir).unwrap();
    assert_eq!(next.completed,14);
    assert_eq!(next.revision,before.revision+1);
    assert_eq!(next.texture_model(),Some(&approved));
    assert!(next.weight_candidate().is_none());
    assert_eq!(fs::read(approved.path(&dir)).unwrap(),orig);
    let root_files=["blend","glb","audit"].map(|k|PathBuf::from(ok[k].as_str().unwrap()));
    let hashes_before=root_files.iter().map(|p| {
        let full=scope.root.join(p);
        assert!(full.starts_with(&dir)); fs::read(full).unwrap()
    }).collect::<Vec<_>>();
    let get=call(&scope,"guided_workflow_get",json!({"id":ch.id}),None);
    assert_eq!(get["riggedJoinPreviews"][0]["candidatePreviewSha256"],ok["candidatePreviewSha256"]);
    assert_eq!(get["riggedJoinPreviews"][0]["matchesActiveTextureMaster"],true);
    let mut repeat=args;
    repeat["expectedRevision"]=json!(next.revision);
    let after=hashes(&scope.root);
    assert_eq!(call(&scope,TOOL,repeat.clone(),None)["replayed"],true);
    assert_eq!(hashes(&scope.root),after);
    let saved=l.backup(&project,None).unwrap();
    let restored=l.restore(&saved).unwrap();
    let reopened=Route::open(&ch.path(&restored.root)).unwrap();
    assert_eq!(next,reopened);
    for (p,want) in root_files.iter().zip(hashes_before){
        assert_eq!(fs::read(restored.root.join(p)).unwrap(),want);
    }
    let restored_scope=Scope{root:restored.root.clone(),id:restored.info.id.clone()};
    let earlier=reopened.reopen(&ch.path(&restored.root),13).unwrap();
    assert_eq!(earlier.live_rigged_join_previews().count(),0);
    let archived=call(&restored_scope,"guided_workflow_get",json!({"id":ch.id}),None);
    assert_eq!(archived["riggedJoinPreviews"][0]["status"],"earlier-inspection");
    assert_eq!(archived["riggedJoinPreviews"][0]["matchesActiveTextureMaster"],false);
    assert_eq!(archived["riggedJoinPreviews"][0]["candidatePreviewSha256"],ok["candidatePreviewSha256"]);
    let badfile=scope.root.join(&root_files[2]);
    let mut bad=fs::read(&badfile).unwrap();bad[32]^=1;fs::write(&badfile,bad).unwrap();
    let protected=hashes(&scope.root);
    call(&scope,TOOL,repeat,Some("failed its SHA-256 check"));
    assert_eq!(hashes(&scope.root),protected);
    assert!(l.backup(&project,None).is_err());
}

#[test]
#[ignore="requires stock Blender 5.3.1 and a verified portable weighted-character backup"]
fn joined_weight_input_flows_to_final_without_replacing_original_textures(){
    use crate::production::Route;
    let t=tempfile::tempdir().unwrap();
    let l=projects::Library::at(t.path().join("library"));
    let backup=PathBuf::from(std::env::var_os("AETHERFLOW_QA_STAGE15_APPROVED_BACKUP").unwrap());
    let project=l.restore(&backup).unwrap();
    let scope=Scope{root:project.root.clone(),id:project.info.id.clone()};
    let ch=characters::Catalog::open(&scope.root).unwrap().entries.into_iter().next().unwrap();
    let dir=ch.path(&scope.root);
    let refs=ch.references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
    let before=Route::open(&dir).unwrap().reopen(&dir,14).unwrap();
    let approved=before.texture_model().unwrap().clone();
    let orig=fs::read(approved.path(&dir)).unwrap();
    let info=call(&scope,"guided_rigged_join_prepare",json!({
        "projectId":scope.id,"id":ch.id,"expectedRevision":before.revision,
        "expectedTextureSha256":approved.sha256,
        "objects":["Atelier_upper_body","Atelier_trim","Atelier_head","Atelier_lower_body"]
    }),None);
    let review=Route::open(&dir).unwrap();
    let audit=info["joinAuditSha256"].as_str().unwrap();
    let wrong=info["candidatePreviewSha256"].as_str().unwrap();
    let before_negative=hashes(&scope.root);
    assert!(review.verify_rigged_join_preview(&dir,wrong).is_err());
    assert!(review.select_joined_weight_input(&dir,Some(wrong)).is_err());
    assert_eq!(hashes(&scope.root),before_negative);
    let view=review.verify_rigged_join_preview(&dir,audit).unwrap();
    assert_eq!((view.nodes.len(),view.bones,view.triangles),(1,6,4));
    let joined=review.select_joined_weight_input(&dir,Some(audit)).unwrap();
    assert_eq!(joined.completed,14);
    assert_eq!(joined.joined_weight_audit(),Some(audit));
    assert_eq!(joined.texture_model(),Some(&approved));
    assert_eq!(joined,joined.select_joined_weight_input(&dir,Some(audit)).unwrap());
    let original=joined.select_joined_weight_input(&dir,None).unwrap();
    assert_eq!(original.joined_weight_audit(),None);
    assert!(joined.select_joined_weight_input(&dir,Some(audit)).is_err());
    let joined=original.select_joined_weight_input(&dir,Some(audit)).unwrap();
    assert!(joined.weight_candidate().is_none());
    let guarded=hashes(&scope.root);
    call(&scope,"guided_weight_prepare",json!({"projectId":scope.id,"id":ch.id,
        "expectedRevision":joined.revision,"expectedTextureMasterSha256":approved.sha256,"choice":"cap"}),
        Some("requires the original weight source"));
    assert_eq!(hashes(&scope.root),guarded);
    let status=call(&scope,"guided_workflow_get",json!({"id":ch.id}),None);
    assert_eq!(status["riggedJoinPreviews"][0]["usedByWeightCleanup"],true);
    assert_eq!(status["weightInput"]["auditSha256"],audit);
    for key in ["weightPrepare","weightRepairPrepare","weightTransferPrepare"] {
        assert!(status.get(key).is_none(),"{key} cannot use the original master after selection");
    }
    let weights=joined.cleanup_weights(&dir,true).unwrap();
    let c=weights.weight_candidate().unwrap();
    assert_eq!((c.before_max,c.after_max,c.changed_vertices,c.vertices),(6,4,4,12));
    let row:serde_json::Value=serde_json::from_slice(&fs::read(c.report.path(&dir)).unwrap()).unwrap();
    assert_eq!(row["sourceHash"],info["editableBlendSha256"]);
    assert_eq!(row["inputJoinAuditSha256"],audit);
    assert_eq!(row["inputTextureAuditSha256"].as_str().unwrap().len(),64);
    assert_eq!(row["deformationQualityVerified"],false);
    assert!(weights.select_joined_weight_input(&dir,None).is_err());
    let approved_weights=weights.advance(&dir,&refs).unwrap();
    assert_eq!(approved_weights.completed,15);
    let final_preview=approved_weights.prepare_final(&dir).unwrap();
    let f=final_preview.final_candidate().unwrap();
    assert_eq!((f.triangles,f.bones),(4,6));
    let asset=crate::glb::parse_staged_bytes("joined-final.glb".into(),fs::read(f.glb.path(&dir)).unwrap()).unwrap();
    assert_eq!((asset.nodes.len(),asset.bones,asset.triangles),(1,6,4));
    let final_approved=final_preview.advance(&dir,&refs).unwrap();
    assert_eq!(final_approved.completed,16);
    assert_eq!(fs::read(approved.path(&dir)).unwrap(),orig);
    let saved=l.backup(&project,None).unwrap();
    let restored=l.restore(&saved).unwrap();
    let folder=ch.path(&restored.root);
    let again=Route::open(&folder).unwrap();
    assert_eq!(again,final_approved);
    for (a,path) in [
        (&approved,approved.path(&folder)),
        (&c.model,c.model.path(&folder)),
        (&f.glb,f.glb.path(&folder)),
    ] {
        assert_eq!(fs::read(path).unwrap(),fs::read(a.path(&dir)).unwrap());
    }
    let new_cycle=again.reopen(&folder,14).unwrap();
    assert_eq!(new_cycle.joined_weight_audit(),None);
    assert!(new_cycle.weight_candidate().is_none());
    assert_eq!(new_cycle.texture_model(),Some(&approved));
    assert_eq!(new_cycle.verify_rigged_join_preview(&folder,audit).unwrap().nodes.len(),1);
}

#[test]
fn exact_texture_archive_preserves_approved_group_fbx_and_both_original_images() {
    use async_zip::base::read::mem::ZipFileReader;
    use futures_lite::{future::block_on,io::AsyncReadExt};
    use crate::production::{self as p,texture_handoff_fixture};
    let (_temp,view,route)=texture_handoff_fixture();
    let s=Scope{root:view.root.clone(),id:view.project.clone()};
    let card=s.root.join("characters").join(&view.card);
    let inspect_args=texture_handoff_args(&s,&view.card);
    let before=call(&s,HANDOFF_INSPECT,inspect_args.clone(),None);
    assert_eq!(before["localPackage"]["status"],"missing");
    assert!(before.get("textureArchivePrepare").is_none());
    let ready=call(&s,HANDOFF_PREPARE,inspect_args.clone(),None);
    let verified=call(&s,HANDOFF_INSPECT,inspect_args,None);
    let args=verified["textureArchivePrepare"]["arguments"].clone();
    let tool=verified["textureArchivePrepare"]["tool"].as_str().unwrap();
    assert_eq!(tool,"guided_handoff_archive_prepare");
    let clean=hashes(&s.root);
    let mut wrong=args.clone();wrong["expectedReceiptSha256"]=json!("f".repeat(64));
    call(&s,tool,wrong,Some("exact texture group folder"));
    assert_eq!(hashes(&s.root),clean);
    let created=call(&s,tool,args.clone(),None);
    assert_eq!(created["group"],"head");
    assert_eq!(created["stageAdvanced"],false);
    assert_eq!(created["startsBlender"],false);
    assert_eq!(created["uploaded"],false);
    let path=s.root.join(created["packageDirectory"].as_str().unwrap()).join(created["archive"]["name"].as_str().unwrap());
    let archive=fs::read(&path).unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(&archive)), created["archive"]["sha256"]);
    let zip=block_on(ZipFileReader::new(archive.clone())).unwrap();
    let members=ready["localPackage"]["files"].as_array().unwrap();
    let approved=s.root.join(ready["localPackage"]["directory"].as_str().unwrap());
    assert_eq!(zip.file().entries().len(),3);
    for (i,row) in members.iter().enumerate(){
        let name=row["name"].as_str().unwrap();
        assert_eq!(zip.file().entries()[i].filename().as_bytes(),name.as_bytes());
        let data=block_on(async{
            let mut entry=zip.reader_with_entry(i).await.unwrap();
            let mut stored=Vec::new();entry.read_to_end(&mut stored).await.unwrap();stored
        });
        assert_eq!(data,fs::read(approved.join(name)).unwrap());
        assert_eq!(format!("{:x}", Sha256::digest(&data)), row["sha256"]);
    }
    assert_eq!(call(&s,tool,args.clone(),None)["status"],"already-intact");
    let mut changed=archive;changed[12]^=1;fs::write(&path,&changed).unwrap();
    let after=hashes(&s.root);
    call(&s,tool,args,Some("no files were overwritten"));
    assert_eq!(hashes(&s.root),after);
    assert_eq!(fs::read(path).unwrap(),changed);
    assert_eq!(p::Route::open(&card).unwrap(),route);
}

#[test]
#[ignore = "requires genuine stock Blender-derived manual rig source in the approved portable fixture"]
fn manual_rig_archive_keeps_exact_fbx_and_blender_baseline() {
    use crate::{characters, production::Route, projects};
    use async_zip::base::read::mem::ZipFileReader;
    use futures_lite::{future::block_on, io::AsyncReadExt};

    let seed = PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
    let temp = tempfile::tempdir().unwrap();
    let project = projects::Library::at(temp.path().join("library")).restore(&seed).unwrap();
    let roster = characters::Catalog::open(&project.root).unwrap();
    let ch = roster.selected().or_else(||roster.entries.first()).unwrap();
    let folder = ch.path(&project.root);
    let s = Scope { root:project.root.clone(),id:project.info.id.clone() };
    let rest = Route::open(&folder).unwrap().reopen(&folder, 11).unwrap();
    assert!(rest.rig_handoff_receipt().is_none());
    let context = call(&s,"guided_workflow_get",json!({"id":ch.id}),None);
    assert!(context.get("rigHandoffArchivePrepare").is_none());
    let prepare = &context["rigHandoffPrepare"];
    call(&s,prepare["tool"].as_str().unwrap(),prepare["commonArguments"].clone(),None);
    let before = Route::open(&folder).unwrap();
    let rig = before.rig_source().unwrap();
    let mesh = fs::read(rig.mesh.path(&folder)).unwrap();
    let blend = fs::read(rig.baseline.path(&folder)).unwrap();
    assert!(mesh.starts_with(b"Kaydara FBX Binary"));
    let context = call(&s,"guided_workflow_get",json!({"id":ch.id}),None);
    let action = &context["rigHandoffArchivePrepare"];
    let name = action["tool"].as_str().unwrap();
    assert_eq!(name,"guided_handoff_archive_prepare");
    let args = action["arguments"].clone();
    let mut stale = args.clone();
    stale["expectedReceiptSha256"] = json!("0".repeat(64));
    call(&s,name,stale,Some("exact local manual rig receipt"));
    assert!(!folder.join("rig-studio-archives").exists());
    let mut damaged_baseline=blend.clone();
    let last=damaged_baseline.len()-1;
    damaged_baseline[last]^=1;
    fs::write(rig.baseline.path(&folder),&damaged_baseline).unwrap();
    call(&s,name,args.clone(),Some("its SHA-256 check"));
    assert!(!folder.join("rig-studio-archives").exists());
    fs::write(rig.baseline.path(&folder),&blend).unwrap();
    let created = call(&s,name,args.clone(),None);
    assert_eq!(created["startsBlender"],false);
    assert_eq!(created["stageAdvanced"],false);
    assert_eq!(created["uploaded"],false);
    let archive=s.root.join(created["packageDirectory"].as_str().unwrap())
        .join(created["archive"]["name"].as_str().unwrap());
    let mut bytes=fs::read(&archive).unwrap();
    let zip=block_on(ZipFileReader::new(bytes.clone())).unwrap();
    assert_eq!(zip.file().entries().len(),2);
    for (i,(leaf,original)) in [("character-mesh-only.fbx",&mesh),("geometry-baseline.blend",&blend)].into_iter().enumerate() {
        assert_eq!(zip.file().entries()[i].filename().as_bytes(),leaf.as_bytes());
        let unzipped=block_on(async{
            let mut entry=zip.reader_with_entry(i).await.unwrap();
            let mut unzipped=Vec::new();
            entry.read_to_end(&mut unzipped).await.unwrap();
            unzipped
        });
        assert_eq!(&unzipped,original);
    }
    assert_eq!(call(&s,name,args.clone(),None)["status"], "already-intact");
    bytes[9]^=1;fs::write(&archive,&bytes).unwrap();
    call(&s,name,args,Some("no files were overwritten"));
    assert_eq!(fs::read(&archive).unwrap(),bytes);
    assert_eq!(Route::open(&folder).unwrap(),before);
    assert_eq!(fs::read(rig.mesh.path(&folder)).unwrap(),mesh);
    assert_eq!(fs::read(rig.baseline.path(&folder)).unwrap(),blend);
}

#[test]
fn offline_unity_report_keeps_exact_evidence_and_unlocks_only_after_explicit_done() {
    use crate::{plan, unity_report::{self as u, Role}};

    let temp = tempfile::tempdir().unwrap();
    let project = projects::Library::at(temp.path().join("projects")).create("Unity flow fixture").unwrap();
    let s = Scope { root: project.root.clone(), id: project.info.id.clone() };
    let gate = call(&s, "task_create", json!({"name":"Verify the scene","idempotencyKey":"offline-unity-gate"}), None);
    let decoy = call(&s, "task_create", json!({"name":"Verify the scene","idempotencyKey":"offline-unity-decoy"}), None);
    let next = call(&s, "task_create", json!({"name":"Tune follow-up",
        "idempotencyKey":"offline-unity-next","data":{"dependencies":[gate["id"]]}}), None);
    assert_ne!(gate["id"], decoy["id"]);
    let unity = s.root.join("Unity-fixture-folder");
    let inbox = s.root.join("unity-evidence-inbox");
    fs::create_dir(&unity).unwrap();
    fs::create_dir(&inbox).unwrap();
    for (name, rgba) in [
        ("before.png", [20_u8, 30, 40, 255]),
        ("after.png", [50_u8, 60, 70, 255]),
    ] {
        image::RgbaImage::from_pixel(32, 24, image::Rgba(rgba)).save(inbox.join(name)).unwrap();
    }
    let args = json!({"name":"Offline evidence","summary":"Fixture only; Unity did not run.",
        "unityProjectPath":unity,"projectId":s.id,"category":"Scene",
        "checks":["Compare before and after"],"taskIds":[gate["id"]],
        "evidence":{"before":"before.png","after":"after.png"},
        "missingEvidence":{"gif":"Not part of this fixture."},"idempotencyKey":"offline-unity-report"});
    let before = plan::Board::load(&s.root).unwrap();
    let published = call(&s, "unity_report_publish", args.clone(), None);
    assert_eq!(published["report"]["taskIds"], json!([gate["id"]]));
    assert_eq!(published["report"]["draft"], false);
    let replay = call(&s, "unity_report_publish", args, None);
    assert_eq!(replay["report"]["id"], published["report"]["id"]);
    assert_eq!(replay["replayed"], true);
    let stored = u::Book::open(&s.root).unwrap();
    assert_eq!(stored.reports.len(), 1);
    let report = &stored.reports[0];
    let after_report = plan::Board::load(&s.root).unwrap();
    assert_eq!(after_report.revision(), before.revision());
    let gate_native = after_report.tasks.iter().find(|t| t.id.to_string() == report.task_ids[0]).unwrap();
    let next_task = after_report.tasks.iter().find(|t| t.name == "Tune follow-up").unwrap();
    assert_eq!(gate_native.status, plan::Status::Todo);
    assert_eq!(after_report.blockers(next_task).iter().map(|t| t.id).collect::<Vec<_>>(), vec![gate_native.id]);
    for (role, name) in [(Role::Before, "before.png"), (Role::After, "after.png")] {
        assert_eq!(fs::read(s.root.join(report.evidence[&role].relative_path())).unwrap(), fs::read(inbox.join(name)).unwrap());
    }
    let done = call(&s, "task_update", json!({"id":gate["id"],
        "expectedRevision":next["revision"],"status":"Done"}), None);
    assert_eq!(done["data"]["status"], "Done");
    let final_board = plan::Board::load(&s.root).unwrap();
    assert!(final_board.blockers(final_board.task(next_task.id).unwrap()).is_empty());
    assert_eq!(final_board.tasks.iter().filter(|t| t.name == "Verify the scene" && t.status == plan::Status::Todo).count(), 1);
    assert_eq!(u::Book::open(&s.root).unwrap().reports[0].task_ids, report.task_ids);
}

#[test]
#[ignore="requires real Blender to create and convert a binary static FBX"]
fn scoped_module_fbx_registration_preserves_source_mapping_and_backup(){
    use crate::asset_studio_jobs::{self as jobs,catalog::image_roles::module_return as m};
    let temp=tempfile::tempdir().unwrap();
    let (scope,project,draft,_model,mut args)=module_registration_fixture(temp.path());
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let member="production-model-inbox/real-module.fbx";
    let inbox=scope.root.join(member);
    let r=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(&inbox).output().unwrap();
    assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
    let original=fs::read(&inbox).unwrap();
    let original_sha=format!("{:x}",Sha256::digest(&original));
    args["paths"]=json!([member]);args["expectedSha256"]=json!(original_sha);
    let binding_before=jobs::open_drafts(&scope.root,&scope.id).unwrap();
    let mut wrong=args.clone();wrong["expectedSha256"]=json!("a".repeat(64));
    let before=hashes(&scope.root);
    call(&scope,MODEL_IMPORT,wrong,Some("SHA-256 does not match"));
    assert_eq!(hashes(&scope.root),before);
    let returned=call(&scope,MODEL_IMPORT,args.clone(),None);
    assert_eq!(returned["created"],true);
    for key in ["pending","reviewApproved","stageAdvanced"]{assert_eq!(returned[key],false);}
    let source=&returned["source"];
    assert_eq!(source["sourceFormat"],"fbx");assert_eq!(source["originalSha256"],original_sha);
    assert_ne!(source["sha256"],original_sha);
    assert_eq!(jobs::open_drafts(&scope.root,&scope.id).unwrap(),binding_before);
    let path=Path::new(m::STORE).join(&draft.id).join(args["itemId"].as_str().unwrap())
        .join(format!("{}.fbx",source["id"].as_str().unwrap()));
    let canonical=path.with_extension("glb");
    assert_eq!(fs::read(scope.root.join(&path)).unwrap(),original);
    let glb_bytes=fs::read(scope.root.join(&canonical)).unwrap();
    assert_eq!(source["sha256"],format!("{:x}",Sha256::digest(&glb_bytes)));
    let registered=hashes(&scope.root);
    let replay=call(&scope,MODEL_IMPORT,args.clone(),None);
    assert_eq!(replay["created"],false);
    assert_eq!(replay["source"],*source);
    assert_eq!(hashes(&scope.root),registered);
    let backups=temp.path().join("backups");
    fs::create_dir(&backups).unwrap();
    let backup=project.backup(&backups).unwrap();
    let restored=projects::Library::at(temp.path().join("restored")).restore(&backup).unwrap();
    assert_eq!(jobs::backup_files(&restored.root).unwrap(),jobs::backup_files(&scope.root).unwrap());
    assert_eq!(fs::read(restored.root.join(&path)).unwrap(),original);
    assert_eq!(fs::read(restored.root.join(&canonical)).unwrap(),glb_bytes);
    assert!(!restored.root.join(member).exists());
    let map=json!({"projectId":scope.id,"id":draft.id,"expectedRevision":args["expectedRevision"],
        "stage":"geometry","operationId":args["operationId"],"itemId":args["itemId"],"artifactIds":[source["id"]]});
    assert_eq!(call(&scope,RETURN_MAP,map.clone(),None)["rows"][0]["blocked"],false);
    fs::write(scope.root.join(&path),b"corrupt retained fbx").unwrap();
    let damaged=hashes(&scope.root);
    assert_eq!(call(&scope,RETURN_MAP,map.clone(),None)["rows"][0]["blocker"],"damaged");
    assert!(project.backup(&backups).is_err());
    let submit=json!({"projectId":scope.id,"id":draft.id,"expectedRevision":args["expectedRevision"],
        "stage":"geometry","operationId":args["operationId"],
        "assignments":[{"itemId":args["itemId"],"artifactId":source["id"]}]});
    call(&scope,RETURN_SUBMIT,submit.clone(),Some("failed verification"));
    assert_eq!(hashes(&scope.root),damaged);
    fs::write(scope.root.join(&path),&original).unwrap();
    let pending=call(&scope,RETURN_SUBMIT,submit,None);
    assert_eq!(pending["candidateIds"].as_array().unwrap().len(),1);
    let row=m::rows(&scope.root,&scope.id,&jobs::open_drafts(&scope.root,&scope.id).unwrap()[0]).unwrap().remove(0);
    assert!(row.review.is_some());
    assert!(row.accepted_name.is_none());

    let dir = temp.path().join("native-fbx");
    fs::create_dir(&dir).unwrap();
    let (native, native_project, native_draft, _, native_args) = module_registration_fixture(&dir);
    fs::remove_dir_all(native.root.join("production-model-inbox")).unwrap();
    let path = temp.path().join("selected-module.fbx");
    let binding = m::rows(&native.root, &native.id, &native_draft).unwrap().remove(0).binding.unwrap();
    fs::write(&path, b"not FBX").unwrap();
    let before = hashes(&native.root);
    assert!(m::import(&native.root, &native.id, &native_draft, &binding, &path).is_err());
    assert_eq!(hashes(&native.root), before);
    fs::write(&path, &original).unwrap();
    let (saved, created) = m::import(&native.root, &native.id, &native_draft, &binding, &path).unwrap();
    assert!(created);
    assert_eq!(saved.stage, native_draft.stage);
    let rows = m::rows(&native.root, &native.id, &saved).unwrap();
    assert!(rows[0].review.is_some() && rows[0].accepted_name.is_none());
    let after = hashes(&native.root);
    assert!(!m::import(&native.root, &native.id, &saved, &binding, &path).unwrap().1);
    assert_eq!(hashes(&native.root), after);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(!native.root.join("production-model-inbox").exists());
    let folder = Path::new(m::STORE).join(&saved.id).join(native_args["itemId"].as_str().unwrap());
    let registered = fs::read_dir(native.root.join(&folder)).unwrap().map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "fbx")).unwrap();
    let restored = projects::Library::at(temp.path().join("restored-native-fbx"))
        .restore(&native_project.backup(&backups).unwrap()).unwrap();
    let relative = registered.strip_prefix(&native.root).unwrap();
    assert_eq!(fs::read(restored.root.join(relative)).unwrap(), original);
    assert_eq!(fs::read(restored.root.join(relative.with_extension("glb"))).unwrap(),
        fs::read(registered.with_extension("glb")).unwrap());
    eprintln!("native_module_fbx_atomic_pending_and_restore_verified");
}

#[test]
#[ignore="requires native Blender OBJ conversion and registered module photo fixture"]
fn scoped_module_obj_registration_pins_every_original_and_uses_derived_glb(){
    use crate::asset_studio_jobs::{self as jobs,catalog::image_roles::module_return as m};
    let temp=tempfile::tempdir().unwrap();
    let (scope,project,draft,_model,mut args)=module_registration_fixture(temp.path());
    let inbox=scope.root.join("production-model-inbox");
    let mesh=b"mtllib material.mtl\no CheckedMesh\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl TestMat\nf 1/1 2/2 3/3\n";
    let mat=b"newmtl TestMat\nKd 1 1 1\nmap_Kd maps/paint.png\n";
    fs::create_dir(inbox.join("maps")).unwrap();
    fs::write(inbox.join("checked.obj"),mesh).unwrap();
    fs::write(inbox.join("material.mtl"),mat).unwrap();
    image::RgbImage::from_pixel(8,8,image::Rgb([174,69,128])).save(inbox.join("maps/paint.png")).unwrap();
    let png=fs::read(inbox.join("maps/paint.png")).unwrap();
    let hash=|data:&[u8]|format!("{:x}",Sha256::digest(data));
    args["paths"]=json!(["production-model-inbox/checked.obj"]);args["expectedSha256"]=json!(hash(mesh));
    args["expectedSidecars"]=json!([
        {"relativePath":"material.mtl","expectedSha256":hash(mat)},
        {"relativePath":"maps/paint.png","expectedSha256":hash(&png)}
    ]);
    let before=hashes(&scope.root);
    let mut invalid=args.clone();
    invalid["expectedSidecars"][1]["expectedSha256"]=json!("0".repeat(64));
    let bad=rpc(&scope,"tools/call",json!({"name":MODEL_IMPORT,"arguments":invalid}));
    assert_eq!(bad["isError"],true,"{bad:?}");
    assert_eq!(hashes(&scope.root),before);
    let mut missing=args.clone();
    missing.as_object_mut().unwrap().remove("expectedSidecars");
    call(&scope,MODEL_IMPORT,missing,Some("exact expectedSidecars"));
    assert_eq!(hashes(&scope.root),before);
    let r=call(&scope,MODEL_IMPORT,args.clone(),None);
    assert_eq!(r["created"],true);
    assert_eq!(r["pending"],false);
    let source=&r["source"];
    assert_eq!(source["sourceFormat"],"obj");
    assert_eq!(source["originalFiles"],3);
    let base=Path::new(m::STORE).join(&draft.id).join(args["itemId"].as_str().unwrap())
        .join(source["id"].as_str().unwrap());
    let originals=[("obj",mesh.as_slice()),("mtl",mat.as_slice()),("png",png.as_slice())];
    let model=base.with_extension("glb");
    let stored=|ext,data:&[u8]|base.join(format!("{}.{}",hash(data),ext));
    for (ext,data) in originals {
        assert_eq!(fs::read(scope.root.join(stored(ext,data))).unwrap(),data);
    }
    let glb=fs::read(scope.root.join(&model)).unwrap();
    assert_eq!(source["sha256"],hash(&glb));
    let replay=call(&scope,MODEL_IMPORT,args.clone(),None);
    assert_eq!(replay["created"],false);
    assert_eq!(replay["source"],*source);
    fs::remove_dir_all(&inbox).unwrap();
    let backup_dir=temp.path().join("backups");fs::create_dir(&backup_dir).unwrap();
    let backup=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(temp.path().join("restored")).restore(&backup).unwrap();
    assert_eq!(jobs::backup_files(&restored.root).unwrap(),jobs::backup_files(&scope.root).unwrap());
    for (ext,data) in originals {
        assert_eq!(fs::read(restored.root.join(stored(ext,data))).unwrap(),data);
    }
    assert_eq!(fs::read(restored.root.join(&model)).unwrap(),glb);
    assert!(!restored.root.join("production-model-inbox").exists());
    let query=json!({"projectId":scope.id,"id":draft.id,"expectedRevision":args["expectedRevision"],
        "stage":"geometry","operationId":args["operationId"],"itemId":args["itemId"],"artifactIds":[source["id"]]});
    assert_eq!(call(&scope,RETURN_MAP,query.clone(),None)["rows"][0]["blocked"],false);
    let submit=json!({"projectId":scope.id,"id":draft.id,"expectedRevision":args["expectedRevision"],
        "stage":"geometry","operationId":args["operationId"],
        "assignments":[{"itemId":args["itemId"],"artifactId":source["id"]}]});
    for (ext,data) in [("mtl",mat.as_slice()),("png",png.as_slice())] {
        let file=scope.root.join(stored(ext,data));
        fs::write(&file,b"tampered").unwrap();
        let damaged=hashes(&scope.root);
        assert_eq!(call(&scope,RETURN_MAP,query.clone(),None)["rows"][0]["blocker"],"damaged");
        assert!(project.backup(&backup_dir).is_err());
        call(&scope,RETURN_SUBMIT,submit.clone(),Some("failed verification"));
        assert_eq!(hashes(&scope.root),damaged);
        fs::write(file,data).unwrap();
    }
    let pending=call(&scope,RETURN_SUBMIT,submit,None);
    assert_eq!(pending["candidateIds"].as_array().unwrap().len(),1);
    let row=m::rows(&scope.root,&scope.id,&jobs::open_drafts(&scope.root,&scope.id).unwrap()[0]).unwrap().remove(0);
    assert!(row.review.is_some()&&row.accepted_name.is_none());
    let dir = temp.path().join("native-obj-module");
    fs::create_dir(&dir).unwrap();
    let (native, native_project, native_draft, _, native_args) = module_registration_fixture(&dir);
    fs::remove_dir_all(native.root.join("production-model-inbox")).unwrap();
    let bundle = temp.path().join("selected-obj");
    fs::create_dir_all(bundle.join("maps")).unwrap();
    let selected = bundle.join("local-module.obj");
    fs::write(&selected,mesh).unwrap();
    fs::write(bundle.join("material.mtl"),mat).unwrap();
    let binding = m::rows(&native.root,&native.id,&native_draft).unwrap().remove(0).binding.unwrap();
    let before = hashes(&native.root);
    assert!(m::import(&native.root,&native.id,&native_draft,&binding,&selected).is_err());
    assert_eq!(hashes(&native.root),before);
    fs::write(bundle.join("maps/paint.png"),&png).unwrap();
    let (saved,created)=m::import(&native.root,&native.id,&native_draft,&binding,&selected).unwrap();
    assert!(created);
    assert_eq!(saved.stage,native_draft.stage);
    assert!(m::rows(&native.root,&native.id,&saved).unwrap().iter().any(|r|r.review.is_some()&&r.accepted_name.is_none()));
    let after=hashes(&native.root);
    assert!(!m::import(&native.root,&native.id,&saved,&binding,&selected).unwrap().1);
    assert_eq!(hashes(&native.root),after);
    assert!(!native.root.join("production-model-inbox").exists());
    assert_eq!(fs::read(&selected).unwrap(),mesh);
    assert_eq!(fs::read(bundle.join("material.mtl")).unwrap(),mat);
    assert_eq!(fs::read(bundle.join("maps/paint.png")).unwrap(),png);
    let folder=Path::new(m::STORE).join(&saved.id).join(native_args["itemId"].as_str().unwrap());
    let source_dir=fs::read_dir(native.root.join(folder)).unwrap().map(|e|e.unwrap().path()).find(|p|p.is_dir()).unwrap();
    let restored=projects::Library::at(temp.path().join("restored-native-module-obj"))
        .restore(&native_project.backup(&backup_dir).unwrap()).unwrap();
    let relative=source_dir.strip_prefix(&native.root).unwrap();
    let canonical=relative.with_extension("glb");
    assert_eq!(fs::read(restored.root.join(&canonical)).unwrap(),fs::read(native.root.join(&canonical)).unwrap());
    for (ext,data) in originals {
        let path=relative.join(format!("{}.{}",hash(data),ext));
        assert_eq!(fs::read(restored.root.join(path)).unwrap(),data);
    }
    eprintln!("native_module_obj_atomic_pending_dependencies_and_restore_verified");

}

#[test]
#[ignore = "requires real Blender and native stdio for archived FBX and OBJ"]
fn scoped_module_zip_pins_the_archive_and_exact_single_model() {
    use crate::asset_studio_jobs::{self as jobs, catalog::image_roles::module_return as m};
    use async_zip::{Compression, ZipEntryBuilder, base::write::ZipFileWriter};
    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        futures_lite::future::block_on(async {
            let mut bytes = Vec::new();
            let mut writer = ZipFileWriter::new(&mut bytes);
            for &(name, contents) in entries {
                let entry = ZipEntryBuilder::new(name.into(), Compression::Stored);
                writer.write_entry_whole(entry, contents).await.unwrap();
            }
            writer.close().await.unwrap();
            bytes
        })
    }
    let temp = tempfile::tempdir().unwrap();
    let (scope, project, draft, model, mut args) = module_registration_fixture(temp.path());
    let inbox = scope.root.join("production-model-inbox");
    let glb = fs::read(model).unwrap();
    let fbx_path = inbox.join("cube.fbx");
    let blender = std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let worker = Command::new(blender).args(["--background", "--factory-startup", "--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(&fbx_path).output().unwrap();
    assert!(worker.status.success(), "{}", String::from_utf8_lossy(&worker.stderr));
    let fbx = fs::read(fbx_path).unwrap();
    let obj = b"mtllib paint.mtl\no Cube\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl Paint\nf 1/1 2/2 3/3\n";
    let mtl = b"newmtl Paint\nKd 1 1 1\nmap_Kd maps/paint.png\n";
    let png_path = inbox.join("sample.png");
    image::RgbImage::from_pixel(8,8,image::Rgb([181,69,128])).save(&png_path).unwrap();
    let png = fs::read(png_path).unwrap();
    let hash = |data: &[u8]| format!("{:x}", Sha256::digest(data));
    args["paths"] = json!(["production-model-inbox/returned.zip"]);
    let payload = inbox.join("returned.zip");
    let bad = archive(&[("a.glb", &glb), ("b.glb", &glb)]);
    fs::write(&payload, &bad).unwrap();
    args["expectedSha256"] = json!(hash(&bad));
    let before = hashes(&scope.root);
    call(&scope, MODEL_IMPORT, args.clone(), Some("exactly one"));
    assert_eq!(hashes(&scope.root), before);
    let mut sources = Vec::new();
    let mut expected = Vec::new();
    for (format, member, packed) in [
        ("GLB", glb.as_slice(), archive(&[("model/a.glb", &glb)])),
        ("FBX", fbx.as_slice(), archive(&[("model/a.fbx", &fbx)])),
        ("OBJ", obj.as_slice(), archive(&[("model/a.obj", obj), ("model/paint.mtl", mtl), ("model/maps/paint.png", &png)])),
    ] {
        fs::write(&payload, &packed).unwrap();
        args["expectedSha256"] = json!(hash(&packed));
        let before = hashes(&scope.root);
        let mut pin = args.clone();
        pin["expectedSha256"] = json!("0".repeat(64));
        call(&scope, MODEL_IMPORT, pin, Some("SHA-256"));
        assert_eq!(hashes(&scope.root), before);
        let receipt = call(&scope, MODEL_IMPORT, args.clone(), None);
        assert_eq!(receipt["created"], true);
        for f in ["pending", "reviewApproved", "stageAdvanced"] {
            assert_eq!(receipt[f], false);
        }
        let source = &receipt["source"];
        assert_eq!(source["sourceFormat"], "zip");
        assert_eq!(source["memberFormat"], format);
        assert_eq!(source["originalSha256"], hash(&packed));
        assert_eq!(source["memberSha256"], hash(member));
        let replay = call(&scope, MODEL_IMPORT, args.clone(), None);
        assert_eq!(replay["created"], false);
        assert_eq!(replay["source"], *source);
        let base = Path::new(m::STORE).join(&draft.id).join(args["itemId"].as_str().unwrap())
            .join(source["id"].as_str().unwrap());
        let derived = base.with_extension("glb");
        let derived_bytes = fs::read(scope.root.join(&derived)).unwrap();
        assert_eq!(source["sha256"], hash(&derived_bytes));
        if format == "GLB" {
            assert_eq!(derived_bytes, member);
        }
        expected.push((derived, derived_bytes));
        expected.push((base.with_extension("zip"), packed.clone()));
        if format == "FBX" {
            expected.push((base.with_extension("fbx"), fbx.clone()));
        }
        if format == "OBJ" {
            for (ext,data) in [("obj",obj.as_slice()),("mtl",mtl.as_slice()),("png",png.as_slice())] {
                expected.push((base.join(format!("{}.{}",hash(data),ext)),data.to_vec()));
            }
        }
        sources.push((source["id"].clone(), base.with_extension("zip"), packed));
    }
    fs::remove_dir_all(&inbox).unwrap();
    let backups = temp.path().join("backups");
    fs::create_dir(&backups).unwrap();
    let backup = project.backup(&backups).unwrap();
    let restored = projects::Library::at(temp.path().join("restored")).restore(&backup).unwrap();
    assert_eq!(jobs::backup_files(&restored.root).unwrap(), jobs::backup_files(&scope.root).unwrap());
    for (path, bytes) in expected {
        assert_eq!(fs::read(scope.root.join(&path)).unwrap(), bytes);
        assert_eq!(fs::read(restored.root.join(path)).unwrap(), bytes);
    }
    assert!(!restored.root.join("production-model-inbox").exists());
    for (source, path, packed) in sources {
        let query = json!({"projectId":scope.id,"id":draft.id,"expectedRevision":args["expectedRevision"],
            "stage":"geometry","operationId":args["operationId"],"itemId":args["itemId"],"artifactIds":[source]});
        assert_eq!(call(&scope, RETURN_MAP, query.clone(), None)["rows"][0]["blocked"], false);
        let path = scope.root.join(path);
        fs::write(&path,b"tampered archive").unwrap();
        let damaged=hashes(&scope.root);
        assert_eq!(call(&scope, RETURN_MAP, query, None)["rows"][0]["blocker"], "damaged");
        assert!(project.backup(&backups).is_err());
        assert_eq!(hashes(&scope.root), damaged);
        fs::write(path, packed).unwrap();
    }
    for (kind, packed) in [
        ("GLB", archive(&[("model/a.glb", &glb)])),
        ("FBX", archive(&[("model/a.fbx", &fbx)])),
        ("OBJ", archive(&[("model/a.obj", obj), ("model/paint.mtl", mtl), ("model/maps/paint.png", &png)])),
    ] {
        let dir = temp.path().join(format!("native-module-zip-{kind}"));
        fs::create_dir(&dir).unwrap();
        let (native, native_project, draft, _, native_args) = module_registration_fixture(&dir);
        fs::remove_dir_all(native.root.join("production-model-inbox")).unwrap();
        let selected = dir.join("selected-model.zip");
        let binding = m::rows(&native.root, &native.id, &draft).unwrap().remove(0).binding.unwrap();
        fs::write(&selected, &bad).unwrap();
        let before = hashes(&native.root);
        assert!(m::import(&native.root, &native.id, &draft, &binding, &selected).is_err());
        assert_eq!(hashes(&native.root), before);
        fs::write(&selected, &packed).unwrap();
        let (saved, created) = m::import(&native.root, &native.id, &draft, &binding, &selected).unwrap();
        assert!(created);
        assert_eq!(saved.stage, draft.stage);
        let rows = m::rows(&native.root, &native.id, &saved).unwrap();
        assert!(rows[0].review.is_some() && rows[0].accepted_name.is_none());
        let after = hashes(&native.root);
        assert!(!m::import(&native.root, &native.id, &saved, &binding, &selected).unwrap().1);
        assert_eq!(hashes(&native.root), after);
        assert_eq!(fs::read(&selected).unwrap(), packed);
        assert!(!native.root.join("production-model-inbox").exists());
        let folder = Path::new(m::STORE).join(&saved.id).join(native_args["itemId"].as_str().unwrap());
        let archive_path = fs::read_dir(native.root.join(folder)).unwrap().map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "zip")).unwrap();
        let backup_dir = dir.join("backups");
        fs::create_dir(&backup_dir).unwrap();
        let restored = projects::Library::at(dir.join("restore"))
            .restore(&native_project.backup(&backup_dir).unwrap()).unwrap();
        let rel = archive_path.strip_prefix(&native.root).unwrap();
        assert_eq!(fs::read(restored.root.join(rel)).unwrap(), packed);
        let canonical = rel.with_extension("glb");
        let restored_glb = fs::read(restored.root.join(&canonical)).unwrap();
        assert_eq!(restored_glb, fs::read(native.root.join(&canonical)).unwrap());
        match kind {
            "GLB" => assert_eq!(restored_glb, glb),
            "FBX" => assert_eq!(fs::read(restored.root.join(rel.with_extension("fbx"))).unwrap(), fbx),
            "OBJ" => for (ext,data) in [("obj",obj.as_slice()), ("mtl",mtl.as_slice()), ("png",png.as_slice())] {
                let member = rel.with_extension("").join(format!("{}.{}", hash(data), ext));
                assert_eq!(fs::read(restored.root.join(member)).unwrap(), data);
            },
            _ => unreachable!(),
        }
        eprintln!("native_module_zip_atomic_pending_and_restore_verified_{kind}");
    }
}

#[test]
fn texture_reference_image_stage_uses_exact_group_and_current_lineage_over_stdio() {
    use crate::production::{Face, Route, Slot, empty_texture_prompt_fixture};
    const TOOL: &str = "guided_texture_reference_image_stage";
    const CONTEXT: &str = "guided_manual_image_prompts_context";
    let (_temp, view, route) = empty_texture_prompt_fixture();
    let scope = Scope { root: view.root.clone(), id: view.project.clone() };
    let slots = [Slot::Texture(1, Face::Front), Slot::Texture(1, Face::Back)];
    let character_folder = scope.root.join("characters").join(&view.card);
    let locks = [scope.root.join(".characters.lock"), character_folder.join(".production.lock")];
    for lock in &locks {
        if lock.exists() {
            fs::remove_file(lock).unwrap();
        }
    }
    let context_req = json!({"projectId":scope.id,"id":view.card,
        "expectedRevision":view.revision,"expectedSourceSha256s":view.source,
        "groupId":view.texture_group,"purpose":"texture-reference"});
    let context = call(&scope, CONTEXT, context_req.clone(), None);
    let front = &context["targets"][0];
    let back = &context["targets"][1];
    assert_eq!(front["blocked"], true);
    assert_eq!(back["blocked"], false);
    assert_eq!(front["slotId"], slots[0].key());
    assert_eq!(back["slotId"], slots[1].key());
    let inbox = scope.root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    let input = inbox.join("test-reference.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([33, 55, 79, 128])).save(&input).unwrap();
    let bytes = fs::read(&input).unwrap();
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let args = json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":view.revision,
        "expectedSourceSha256s":view.source,"groupId":view.texture_group,"slot":back["slotId"],
        "expectedLineageHash":back["lineageHash"],"fileName":"test-reference.png","expectedSha256":hash});
    let before = hashes(&scope.root);
    for (field, value) in [
        ("groupId", json!("head")),
        ("slot", front["slotId"].clone()),
        ("expectedRevision", json!(view.revision + 1)),
        ("expectedLineageHash", front["lineageHash"].clone()),
        ("expectedSha256", json!("0".repeat(64))),
        ("fileName", json!("../never/expose.png")),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        assert_eq!(rpc(&scope, "tools/call", json!({"name":TOOL,"arguments":bad}))["isError"], true, "{field}");
        assert_eq!(hashes(&scope.root), before, "{field}");
    }
    let partition = context["partitionManifestSha256"].as_str().unwrap();
    let partition_file = fs::read_dir(character_folder.join("production-files")).unwrap()
        .map(|e| e.unwrap().path()).find(|p| p.file_stem().and_then(|s|s.to_str()) == Some(partition)).unwrap();
    let exact_partition = fs::read(&partition_file).unwrap();
    fs::write(&partition_file, b"changed partition").unwrap();
    let damaged = hashes(&scope.root);
    call(&scope, TOOL, args.clone(), Some("partition manifest"));
    assert_eq!(hashes(&scope.root), damaged);
    fs::write(partition_file, exact_partition).unwrap();
    assert!(locks.iter().all(|p| !p.exists()), "first valid insert must create its lease files");
    let receipt = call(&scope, TOOL, args.clone(), None);
    assert!(locks.iter().all(|p| p.is_file()));
    assert_eq!(receipt["status"], "pending-review");
    assert_eq!(receipt["imageSha256"], hash);
    assert_eq!(receipt["reviewApproved"], false);
    assert_eq!(receipt["stageAdvanced"], false);
    assert_eq!(receipt["revision"], route.revision + 1);
    let saved = Route::read_owned_review_route(&scope.root, &view.card).unwrap();
    assert_eq!(saved.completed, route.completed);
    assert_eq!(saved.get(slots[0]), route.get(slots[0]));
    let artifact = saved.get(slots[1]).unwrap();
    assert_eq!(artifact.sha256, hash);
    assert_eq!(fs::read(artifact.path(&scope.root.join("characters").join(&view.card))).unwrap(), bytes);
    let mut duplicate = args.clone();
    duplicate["expectedRevision"] = receipt["revision"].clone();
    let after = hashes(&scope.root);
    call(&scope, TOOL, duplicate, Some("empty texture reference slot"));
    assert_eq!(hashes(&scope.root), after);

    let listing=call(&scope,"guided_texture_reference_history_list",json!({
        "projectId":scope.id,"characterId":view.card,"expectedRevision":receipt["revision"],
        "expectedSourceSha256s":view.source,"groupId":view.texture_group,"slot":slots[1].key()}),None);
    assert_eq!(listing["pendingRevision"]["expectedCurrentVersion"],0);
    assert_eq!(listing["pendingRevision"]["expectedCurrentSha256"],hash);
    let fresh=inbox.join("replacement.png");
    image::RgbaImage::from_pixel(32,32,image::Rgba([66,88,43,255])).save(&fresh).unwrap();
    let fresh_sha=format!("{:x}",Sha256::digest(fs::read(&fresh).unwrap()));
    let mut pins=args;
    pins["expectedRevision"]=receipt["revision"].clone();
    pins["expectedLineageHash"]=listing["lineageHash"].clone();
    pins["expectedCurrentVersion"]=json!(1);
    pins["expectedCurrentSha256"]=json!(hash);
    pins["fileName"]=json!("replacement.png");
    pins["expectedSha256"]=json!(fresh_sha);
    let before=hashes(&scope.root);
    call(&scope,TOOL,pins.clone(),Some("pending Texture version"));
    assert_eq!(hashes(&scope.root),before);
    pins["expectedCurrentVersion"]=json!(0);
    let revised=call(&scope,TOOL,pins,None);
    assert_eq!(revised["imageSha256"],fresh_sha);
    assert_eq!(revised["reviewApproved"],false);
    assert_eq!(revised["stageAdvanced"],false);
    let revised_route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(revised_route.get(slots[0]),route.get(slots[0]));
    assert_eq!(revised_route.view_history(slots[1]).next().unwrap().1.sha256,hash);
}

#[test]
fn texture_reference_history_can_restore_only_the_exact_verified_variant_as_pending_over_stdio() {
    use crate::production::{Face, Route, Slot, texture_handoff_fixture};
    const LIST: &str = "guided_texture_reference_history_list";
    const RESTORE: &str = "guided_texture_reference_history_restore";
    let (_temp, view, baseline) = texture_handoff_fixture();
    let scope = Scope { root: view.root.clone(), id: view.project.clone() };
    let front = Slot::Texture(0, Face::Front);
    let back = Slot::Texture(0, Face::Back);
    assert!(baseline.texture_accepted(front) && baseline.texture_accepted(back));
    let original = baseline.get(front).unwrap();
    let (version, past) = baseline.view_history(front).next().unwrap();
    assert_ne!(past.sha256, original.sha256);
    let req = json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":view.revision,
        "expectedSourceSha256s":view.source,"groupId":"head","slot":front.key()});
    let before = hashes(&scope.root);
    let history = call(&scope, LIST, req.clone(), None);
    assert_eq!(history["versions"][0]["version"], version);
    assert_eq!(history["versions"][0]["imageSha256"], past.sha256);
    assert_eq!(hashes(&scope.root), before);
    let mut args = req.clone();
    args["version"] = json!(version);
    args["expectedSha256"] = json!(past.sha256);
    args["expectedLineageHash"] = history["lineageHash"].clone();
    let mut cross = args.clone();
    cross["slot"] = json!(back.key());
    assert_eq!(rpc(&scope,"tools/call",json!({"name":RESTORE,"arguments":cross}))["isError"], true);
    let mut wrong = args.clone();
    wrong["expectedLineageHash"] = json!("0".repeat(64));
    call(&scope, RESTORE, wrong, Some("different group, face or partition"));
    assert_eq!(Route::read_owned_review_route(&scope.root,&view.card).unwrap(), baseline);
    let file = past.path(&scope.root.join("characters").join(&view.card));
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, b"damaged historical reference").unwrap();
    let damaged = hashes(&scope.root);
    call(&scope, LIST, req.clone(), Some("image file size changed"));
    call(&scope, RESTORE, args.clone(), Some("image file size changed"));
    assert_eq!(hashes(&scope.root),damaged);
    fs::write(&file,&bytes).unwrap();
    let result = call(&scope, RESTORE, args, None);
    assert_eq!(result["status"],"pending-review");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    assert_eq!(result["imageSha256"],past.sha256);
    assert_eq!(result["revision"],baseline.revision+1);
    let saved = Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert!(saved.texture_accepted(back));
    assert!(!saved.texture_accepted(front));
    assert_eq!(saved.get(back),baseline.get(back));
    assert_eq!(saved.completed,baseline.completed);
    assert_eq!(saved.get(front).unwrap(),past);
    assert_eq!(fs::read(&file).unwrap(),bytes);
}

#[test]
fn texture_reference_batch_is_atomic_across_exact_groups_over_stdio() {
    use crate::production::{Face, Route, Slot, empty_texture_batch_fixture};
    const TOOL: &str = "guided_texture_reference_batch_stage";
    let (_tmp, view, original) = empty_texture_batch_fixture();
    let scope = Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox = scope.root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    let mut rows = Vec::new();
    let mut originals = Vec::new();
    for (index, group) in ["head","upper_body"].into_iter().enumerate() {
        let file = format!("group-reference-{index}.png");
        let full = inbox.join(&file);
        image::RgbaImage::from_pixel(16,16,image::Rgba([35+index as u8,81,127,212])).save(&full).unwrap();
        let bytes = fs::read(full).unwrap();
        let sha = format!("{:x}",Sha256::digest(&bytes));
        let context = call(&scope, "guided_manual_image_prompts_context", json!({
            "projectId":scope.id,"id":view.card,"expectedRevision":view.revision,"expectedSourceSha256s":view.source,
            "groupId":group,"purpose":"texture-reference"
        }), None);
        let slot = Slot::Texture(index as u8,Face::Back);
        let target = context["targets"].as_array().unwrap().iter()
            .find(|t|t["slotId"]==slot.key()).unwrap();
        assert_eq!(target["blocked"],false);
        rows.push(json!({"groupId":group,"slot":slot.key(),"expectedLineageHash":target["lineageHash"],
            "fileName":file,"expectedSha256":sha}));
        originals.push((slot,sha,bytes));
    }
    // Keep client order rather than sorting by internal identity.
    rows.reverse();
    let args = json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":view.revision,
        "expectedSourceSha256s":view.source,"images":rows,"idempotencyKey":"texture-view-batch"});
    let pristine = hashes(&scope.root);
    let mut bad = args.clone();
    bad["images"][1]["expectedSha256"] = json!("0".repeat(64));
    call(&scope,TOOL,bad,Some("SHA-256 does not match"));
    assert_eq!(hashes(&scope.root),pristine);
    let mut duplicate = args.clone();
    duplicate["images"][1] = duplicate["images"][0].clone();
    call(&scope,TOOL,duplicate,Some("distinct exact slots"));
    assert_eq!(hashes(&scope.root),pristine);
    let r=call(&scope,TOOL,args.clone(),None);
    assert_eq!(r["status"],"pending-review");
    assert_eq!(r["revision"],view.revision+1);
    assert_eq!(r["images"][0]["groupId"],"upper_body");
    assert_eq!(r["images"][1]["groupId"],"head");
    assert_eq!(r["reviewApproved"],false);
    assert_eq!(r["stageAdvanced"],false);
    fs::remove_dir_all(&inbox).unwrap();
    let after=hashes(&scope.root);
    assert_eq!(call(&scope,TOOL,args.clone(),None),r);
    let mut changed=args.clone();
    changed["images"].as_array_mut().unwrap().reverse();
    call(&scope,TOOL,changed,Some("saved request"));
    assert_eq!(hashes(&scope.root),after);
    let newer = Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(newer.completed,original.completed);
    for (slot,sha,bytes) in originals {
        let artifact = newer.get(slot).unwrap();
        assert_eq!(artifact.sha256,sha);
        assert_eq!(fs::read(artifact.path(&scope.root.join("characters").join(&view.card))).unwrap(),bytes);
        assert!(!newer.texture_accepted(slot));
    }
    for index in 0..2 {
        let slot = Slot::Texture(index,Face::Front);
        assert_eq!(newer.get(slot),original.get(slot));
    }
    let damaged = newer.get(Slot::Texture(1,Face::Back)).unwrap()
        .path(&scope.root.join("characters").join(&view.card));
    let original_bytes=fs::read(&damaged).unwrap();
    fs::write(&damaged,b"changed").unwrap();
    let after_damage=hashes(&scope.root);
    call(&scope,TOOL,args.clone(),Some("saved view file"));
    assert_eq!(hashes(&scope.root),after_damage);
    fs::write(&damaged,original_bytes).unwrap();

    fs::create_dir(&inbox).unwrap();
    let mut revise=args;
    revise["expectedRevision"]=r["revision"].clone();
    revise["idempotencyKey"]=json!("texture-view-revision-batch");
    for (index, item) in revise["images"].as_array_mut().unwrap().iter_mut().enumerate() {
        let name=format!("revised-{index}.png");
        let path=inbox.join(&name);
        image::RgbaImage::from_pixel(16,16,image::Rgba([92+index as u8,17,210,255])).save(&path).unwrap();
        item["expectedCurrentVersion"]=json!(0);
        item["expectedCurrentSha256"]=item["expectedSha256"].clone();
        item["fileName"]=json!(name);
        item["expectedSha256"]=json!(format!("{:x}",Sha256::digest(fs::read(path).unwrap())));
    }
    let stable=hashes(&scope.root);
    let mut bad=revise.clone();
    bad["images"][1]["expectedCurrentVersion"]=json!(1);
    call(&scope,TOOL,bad,Some("pending Texture version"));
    assert_eq!(hashes(&scope.root),stable);
    let batch=call(&scope,TOOL,revise.clone(),None);
    assert_eq!(batch["revision"],newer.revision+1);
    assert_eq!(batch["reviewApproved"],false);
    assert_eq!(batch["stageAdvanced"],false);
    let current=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    for index in 0..2 {
        let slot=Slot::Texture(index,Face::Back);
        assert_eq!(current.view_history(slot).next().unwrap().1,newer.get(slot).unwrap());
        assert_ne!(current.get(slot),newer.get(slot));
        assert_eq!(current.get(Slot::Texture(index,Face::Front)),original.get(Slot::Texture(index,Face::Front)));
    }
    fs::remove_dir_all(&inbox).unwrap();
    let saved=hashes(&scope.root);
    assert_eq!(call(&scope,TOOL,revise.clone(),None),batch);
    assert_eq!(hashes(&scope.root),saved);
    fs::write(&damaged,b"changed prior version").unwrap();
    let after=hashes(&scope.root);
    call(&scope,TOOL,revise,Some("saved view file"));
    assert_eq!(hashes(&scope.root),after);
}

#[test]
fn color_depth_history_over_stdio_distinguishes_same_bytes_under_different_color_versions() {
    use crate::production::{Face, Part, Route, Slot, DepthPairState, appearance_history_fixture};
    let (_tmp, view, route) = appearance_history_fixture();
    let scope = Scope {root:view.root.clone(),id:view.project.clone()};
    const LIST: &str = "guided_view_history_list";
    const RESTORE: &str = "guided_view_history_restore";
    let depth=Slot::View(Part::Head,Face::Front,true);
    let color=Slot::View(Part::Head,Face::Front,false);
    let read = |slot:Slot,revision:u64| json!({"projectId":scope.id,"characterId":view.card,
        "expectedRevision":revision,"expectedSourceSha256s":view.source,"slot":slot.key()});
    let start=hashes(&scope.root);
    let history=call(&scope,LIST,read(depth,view.revision),None);
    assert_eq!(hashes(&scope.root),start);
    let rows=history["versions"].as_array().unwrap();
    assert_eq!(rows.len(),2);
    assert_eq!(rows[0]["version"],1);
    assert_eq!(rows[1]["version"],0);
    assert_eq!(rows[0]["imageSha256"],rows[1]["imageSha256"]);
    assert_eq!(rows[0]["restorable"],true);
    assert_eq!(rows[1]["restorable"],false);
    assert_eq!(rows[1]["depthPairStatus"],"depthParentChanged");
    let mut args=read(depth,view.revision);
    args["version"]=json!(0);
    args["expectedSha256"]=rows[0]["imageSha256"].clone();
    args["expectedColorVersion"]=history["currentPairedColor"]["version"].clone();
    args["expectedColorSha256"]=history["currentPairedColor"]["sha256"].clone();
    call(&scope, RESTORE, args.clone(), Some("earlier Color"));
    assert_eq!(hashes(&scope.root),start);
    args["version"]=json!(1);
    let mut wrong=args.clone();
    wrong["expectedColorVersion"]=json!(0);
    call(&scope,RESTORE,wrong,Some("exact current paired Color version"));
    assert_eq!(hashes(&scope.root),start);
    let result=call(&scope,RESTORE,args,None);
    assert_eq!(result["version"],3);
    assert_eq!(result["depthPairStatus"],"matched");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let resumed=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(resumed.get(color),route.get(color));
    assert_eq!(resumed.depth_pair_state(depth,None),DepthPairState::Matched);
    let color_history=call(&scope,LIST,read(color,resumed.revision),None);
    let mut args=read(color,resumed.revision);
    args["version"]=color_history["versions"][0]["version"].clone();
    args["expectedSha256"]=color_history["versions"][0]["imageSha256"].clone();
    let color_result=call(&scope,RESTORE,args,None);
    assert_eq!(color_result["version"],2);
    assert_eq!(color_result["depthPairStatus"],"depthParentChanged");
    let after=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(after.get(depth),resumed.get(depth));
    assert_eq!(after.depth_pair_state(depth,None),DepthPairState::EarlierColor);
    assert_eq!(after.completed,route.completed);
}

#[test]
#[ignore = "uses a real reviewed Blender executable for binary FBX conversion"]
fn guided_character_fbx_mesh_slot_preserves_original_and_exact_backup_over_stdio() {
    use crate::production::{Face, Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp, view, baseline) = character_mesh_inbox_fixture();
    let scope = Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let relative="production-model-inbox/Editable Head.fbx";
    let input=scope.root.join(relative);
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let worked=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(&input).output().unwrap();
    assert!(worked.status.success(),"{}",String::from_utf8_lossy(&worked.stderr));
    let raw=fs::read(&input).unwrap();
    let pin=format!("{:x}",Sha256::digest(&raw));
    const TOOL: &str="guided_mesh_slot_stage";
    let args=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,"slot":"mesh-head","relativePath":relative,"expectedSha256":pin});
    let before=hashes(&scope.root);
    let mut bad=args.clone(); bad["expectedSha256"]=json!("0".repeat(64));
    call(&scope,TOOL,bad,Some("FBX SHA-256 does not match"));
    let mut wrong=args.clone(); wrong["slot"]=json!("segmented-head");
    call(&scope,TOOL,wrong,Some("active production"));
    assert_eq!(hashes(&scope.root),before);
    let receipt=call(&scope,TOOL,args.clone(),None);
    assert_eq!(receipt["sourceFormat"],"fbx");
    assert_eq!(receipt["originalSha256"],pin);
    assert_eq!(receipt["reviewApproved"],false);
    assert_eq!(receipt["stageAdvanced"],false);
    let saved=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    let head=Slot::Mesh(Part::Head,false);
    let body=Slot::Mesh(Part::Body,false);
    assert_eq!(saved.completed,baseline.completed);
    assert_eq!(saved.revision,baseline.revision+1);
    assert_eq!(saved.get(body),baseline.get(body));
    assert_eq!(saved.get(Slot::View(Part::Head,Face::Front,true)),baseline.get(Slot::View(Part::Head,Face::Front,true)));
    let prefix=Path::new("characters").join(&view.card);
    let stored=prefix.join("production-files").join(format!("{pin}.fbx"));
    assert_eq!(fs::read(scope.root.join(&stored)).unwrap(),raw);
    let artifact=saved.get(head).unwrap();
    let canonical=artifact.path(&prefix);
    let glb=fs::read(scope.root.join(&canonical)).unwrap();
    assert_eq!(artifact.sha256,format!("{:x}",Sha256::digest(&glb)));
    let mut replay=args;
    replay["expectedRevision"]=json!(saved.revision);
    let before=hashes(&scope.root);
    call(&scope,TOOL,replay,Some("already has a current model"));
    assert_eq!(hashes(&scope.root),before);
    fs::remove_dir_all(&inbox).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let backup_dir=tmp.path().join("mesh-backup");
    fs::create_dir(&backup_dir).unwrap();
    let backup=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("restored-mesh")).restore(&backup).unwrap();
    assert_eq!(fs::read(restored.root.join(&stored)).unwrap(),raw);
    assert_eq!(fs::read(restored.root.join(&canonical)).unwrap(),glb);
    assert!(!restored.root.join("production-model-inbox").exists());
    fs::write(scope.root.join(stored),b"damaged Character FBX").unwrap();
    assert!(project.backup(&backup_dir).is_err());
}

#[test]
#[ignore = "uses real Blender for a textured loose OBJ conversion"]
fn guided_character_obj_mesh_slot_pins_sidecars_and_restores_originals_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp, view, baseline) = character_mesh_inbox_fixture();
    let scope = Scope { root: view.root.clone(), id: view.project.clone() };
    let inbox = scope.root.join("production-model-inbox");
    fs::create_dir_all(inbox.join("materials/maps")).unwrap();
    let members = ["Body.obj", "materials/cloth.mtl", "materials/maps/cloth.png"];
    fs::write(inbox.join(members[0]), b"mtllib materials/cloth.mtl\no Coat\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Cloth\nf 1/1/1 2/2/1 3/3/1\n").unwrap();
    fs::write(inbox.join(members[1]), b"newmtl Cloth\nKd 1 1 1\nmap_Kd maps/cloth.png\n").unwrap();
    image::save_buffer(inbox.join(members[2]), &[214, 31, 51], 1, 1, image::ColorType::Rgb8).unwrap();
    let raw = members.map(|name| fs::read(inbox.join(name)).unwrap());
    let pins = raw.each_ref().map(|bytes| format!("{:x}", Sha256::digest(bytes)));
    let manifest = members.into_iter().zip(pins.iter().cloned()).collect::<std::collections::BTreeMap<_,_>>();
    let request = json!({"projectId":scope.id,"characterId":view.card,
        "expectedRevision":baseline.revision,"expectedSourceSha256s":view.source,
        "slot":"mesh-body","relativePath":"production-model-inbox/Body.obj",
        "expectedSha256":pins[0],"objManifest":manifest});
    let before = hashes(&scope.root);
    let mut bad = request.clone();
    bad["objManifest"][members[2]] = json!("0".repeat(64));
    call(&scope,"guided_mesh_slot_stage",bad,Some("SHA-256"));
    let mut missing = request.clone();
    missing["objManifest"].as_object_mut().unwrap().remove(members[2]);
    call(&scope,"guided_mesh_slot_stage",missing,Some("not pinned"));
    assert_eq!(hashes(&scope.root),before);
    let receipt = call(&scope,"guided_mesh_slot_stage",request,None);
    assert_eq!(receipt["sourceFormat"],"obj");
    assert_eq!(receipt["sourceMemberCount"],3);
    assert_eq!(receipt["reviewApproved"],false);
    assert_eq!(receipt["stageAdvanced"],false);
    let saved = Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(saved.revision,baseline.revision+1);
    assert_eq!(saved.completed,baseline.completed);
    let head=Slot::Mesh(Part::Head,false);
    let body=Slot::Mesh(Part::Body,false);
    assert_eq!(saved.get(head),baseline.get(head));
    let prefix=Path::new("characters").join(&view.card);
    let paths=["obj","mtl","png"].into_iter().zip(pins.iter())
        .map(|(ext,pin)| prefix.join("production-files").join(format!("{pin}.{ext}")))
        .collect::<Vec<_>>();
    for (path, bytes) in paths.iter().zip(&raw) {
        assert_eq!(&fs::read(scope.root.join(path)).unwrap(),bytes);
    }
    let artifact=saved.get(body).unwrap();
    let canonical=artifact.path(&prefix);
    let glb=fs::read(scope.root.join(&canonical)).unwrap();
    assert_eq!(artifact.sha256,format!("{:x}",Sha256::digest(&glb)));
    fs::remove_dir_all(&inbox).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let backup_dir=tmp.path().join("obj-backup");
    fs::create_dir(&backup_dir).unwrap();
    let backup=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("restored-obj")).restore(&backup).unwrap();
    for (path, bytes) in paths.iter().zip(&raw) {
        assert_eq!(&fs::read(restored.root.join(path)).unwrap(),bytes);
    }
    assert_eq!(fs::read(restored.root.join(canonical)).unwrap(),glb);
    fs::write(scope.root.join(&paths[2]),b"damaged OBJ sidecar").unwrap();
    assert!(project.backup(&backup_dir).is_err());
}

#[test]
#[ignore = "uses real Blender to test one atomic mixed Character mesh pair and restore"]
fn guided_character_mixed_mesh_pairs_cover_initial_and_segmented_stages_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp, view, baseline) = character_mesh_inbox_fixture();
    let scope = Scope { root: view.root.clone(), id: view.project.clone() };
    let inbox = scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let head_name="Editable Head.fbx";
    let body_name="Plain Body.glb";
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-2],use_selection=True,object_types={'MESH'},bake_anim=False); bpy.data.objects['Cube'].scale=(1,2,1); bpy.ops.export_scene.gltf(filepath=sys.argv[-1],export_format='GLB',use_selection=True)",
        "--"]).arg(inbox.join(head_name)).arg(inbox.join(body_name)).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let fbx=fs::read(inbox.join(head_name)).unwrap();
    let glb=fs::read(inbox.join(body_name)).unwrap();
    let fbx_pin=format!("{:x}",Sha256::digest(&fbx));
    let glb_pin=format!("{:x}",Sha256::digest(&glb));
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,
        "head":{"fileName":head_name,"expectedSha256":fbx_pin},
        "body":{"fileName":body_name,"expectedSha256":glb_pin}});
    let before=hashes(&scope.root);
    let mut bad=request.clone();
    bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let receipt=call(&scope,"guided_mesh_pair_stage",request,None);
    assert_eq!(receipt["models"][0]["sourceFormat"],"fbx");
    assert_eq!(receipt["models"][1]["sourceFormat"],"glb");
    assert_eq!(receipt["reviewApproved"],false);
    assert_eq!(receipt["stageAdvanced"],false);
    let saved=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(saved.revision,baseline.revision+1);
    assert_eq!(saved.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let head=saved.get(Slot::Mesh(Part::Head,false)).unwrap().path(&prefix);
    let body=saved.get(Slot::Mesh(Part::Body,false)).unwrap().path(&prefix);
    let original=prefix.join("production-files").join(format!("{fbx_pin}.fbx"));
    assert_eq!(fs::read(scope.root.join(&body)).unwrap(),glb);
    assert_eq!(fs::read(scope.root.join(&original)).unwrap(),fbx);
    let derived=fs::read(scope.root.join(&head)).unwrap();
    fs::remove_dir_all(&inbox).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let backup_dir=tmp.path().join("mixed-backup");
    fs::create_dir(&backup_dir).unwrap();
    let backup=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("mixed-restore")).restore(&backup).unwrap();
    assert_eq!(fs::read(restored.root.join(original)).unwrap(),fbx);
    assert_eq!(fs::read(restored.root.join(head)).unwrap(),derived);
    assert_eq!(fs::read(restored.root.join(body)).unwrap(),glb);

    // Enter Receive Segments through the actual approval and handoff.
    let folder=scope.root.join(&prefix);
    let approved=saved.advance(&folder,&view.source).unwrap();
    let outside=tmp.path().join("segmentation-out");
    fs::create_dir(&outside).unwrap();
    let (segments,_)=approved.handoff(&folder,&outside).unwrap();
    assert_eq!(segments.completed,6);
    fs::create_dir(&inbox).unwrap();
    fs::write(inbox.join(head_name),&fbx).unwrap();
    fs::write(inbox.join(body_name),&glb).unwrap();
    let mut segmented=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":segments.revision,
        "expectedSourceSha256s":view.source,
        "head":{"fileName":body_name,"expectedSha256":glb_pin},
        "body":{"fileName":head_name,"expectedSha256":fbx_pin}});
    let before=hashes(&scope.root);
    call(&scope,"guided_mesh_pair_stage",segmented.clone(),Some("active production"));
    assert_eq!(hashes(&scope.root),before);
    segmented["expectedStage"]=json!("receive-segments");
    let mut bad=segmented.clone();
    bad["head"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let receipt=call(&scope,"guided_mesh_pair_stage",segmented,None);
    assert_eq!(receipt["stage"],"receive-segments");
    assert_eq!(receipt["models"][0]["slot"],"segmented-head");
    assert_eq!(receipt["models"][1]["slot"],"segmented-body");
    assert_eq!(receipt["models"][1]["sourceFormat"],"fbx");
    assert_eq!(receipt["reviewApproved"],false);
    assert_eq!(receipt["stageAdvanced"],false);
    let checked=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(checked.revision,segments.revision+1);
    assert_eq!(checked.completed,6);
    for part in [Part::Head,Part::Body] {
        assert_eq!(checked.get(Slot::Mesh(part,false)),saved.get(Slot::Mesh(part,false)));
        assert!(checked.get(Slot::Mesh(part,true)).is_some());
    }
    fs::remove_dir_all(&inbox).unwrap();
    let backup_dir=tmp.path().join("segments-backup");
    fs::create_dir(&backup_dir).unwrap();
    let backup=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("segments-restore")).restore(&backup).unwrap();
    let after=Route::read_owned_review_route(&restored.root,&view.card).unwrap();
    assert_eq!(after.get(Slot::Mesh(Part::Body,true)),checked.get(Slot::Mesh(Part::Body,true)));
    assert_eq!(fs::read(restored.root.join(&prefix).join("production-files").join(format!("{fbx_pin}.fbx"))).unwrap(),fbx);
}


#[test]
#[ignore = "uses real Blender to verify two original binary FBXs in one native route publication"]
fn guided_character_dual_binary_fbx_preserves_both_originals_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,baseline)=character_mesh_inbox_fixture();
    let scope=Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let names=["Head Raw.fbx","Body Raw.fbx"];
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); obj=bpy.data.objects['Cube']; obj.select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-2],use_selection=True,object_types={'MESH'},bake_anim=False); obj.scale=(1,2,3); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(inbox.join(names[0])).arg(inbox.join(names[1])).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let originals=names.map(|name|fs::read(inbox.join(name)).unwrap());
    let pins=originals.each_ref().map(|bytes|format!("{:x}",Sha256::digest(bytes)));
    assert_ne!(pins[0],pins[1]);
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,
        "head":{"fileName":names[0],"expectedSha256":pins[0]},
        "body":{"fileName":names[1],"expectedSha256":pins[1]}});
    let before=hashes(&scope.root);
    let mut bad=request.clone();bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_mesh_pair_stage",request,None);
    for i in 0..2 {
        assert_eq!(result["models"][i]["sourceFormat"],"fbx");
        assert_eq!(result["models"][i]["originalSha256"],pins[i]);
    }
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,baseline.revision+1);
    assert_eq!(route.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let derived=[Part::Head,Part::Body].map(|part|route.get(Slot::Mesh(part,false)).unwrap().path(&prefix));
    let derivatives=derived.each_ref().map(|p|fs::read(scope.root.join(p)).unwrap());
    let stored=pins.each_ref().map(|pin|prefix.join("production-files").join(format!("{pin}.fbx")));
    for i in 0..2 { assert_eq!(fs::read(scope.root.join(&stored[i])).unwrap(),originals[i]); }
    fs::remove_dir_all(&inbox).unwrap();
    let backup_dir=tmp.path().join("dual-fbx-backup");
    fs::create_dir(&backup_dir).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let archive=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("dual-fbx-restore")).restore(&archive).unwrap();
    for i in 0..2 {
        assert_eq!(fs::read(restored.root.join(&stored[i])).unwrap(),originals[i]);
        assert_eq!(fs::read(restored.root.join(&derived[i])).unwrap(),derivatives[i]);
    }
}

#[test]
#[ignore = "uses real Blender to verify intact textured OBJ and GLB pair staging"]
fn guided_character_obj_glb_pair_preserves_exact_sources_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,baseline)=character_mesh_inbox_fixture();
    let scope=Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir_all(inbox.join("m/maps")).unwrap();
    let names=["Head.obj","m/cloth.mtl","m/maps/cloth.png"];
    fs::write(inbox.join(names[0]),b"mtllib m/cloth.mtl\no Head\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Cloth\nf 1/1/1 2/2/1 3/3/1\n").unwrap();
    fs::write(inbox.join(names[1]),b"newmtl Cloth\nKd 1 1 1\nmap_Kd maps/cloth.png\n").unwrap();
    image::save_buffer(inbox.join(names[2]),&[49,111,255],1,1,image::ColorType::Rgb8).unwrap();
    let original=names.map(|name|fs::read(inbox.join(name)).unwrap());
    let pins=original.each_ref().map(|bytes|format!("{:x}",Sha256::digest(bytes)));
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.gltf(filepath=sys.argv[-1],export_format='GLB',use_selection=True)",
        "--"]).arg(inbox.join("Body.glb")).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let body=fs::read(inbox.join("Body.glb")).unwrap();
    let body_pin=format!("{:x}",Sha256::digest(&body));
    let manifest=names.into_iter().zip(pins.iter().cloned()).collect::<std::collections::BTreeMap<_,_>>();
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,
        "head":{"fileName":names[0],"expectedSha256":pins[0],"objManifest":manifest},
        "body":{"fileName":"Body.glb","expectedSha256":body_pin}});
    let before=hashes(&scope.root);
    let mut bad=request.clone();bad["head"]["objManifest"][names[2]]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    let mut bad=request.clone();bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_mesh_pair_stage",request,None);
    assert_eq!(result["models"][0]["sourceFormat"],"obj");
    assert_eq!(result["models"][1]["sourceFormat"],"glb");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,baseline.revision+1);
    assert_eq!(route.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let output=route.get(Slot::Mesh(Part::Head,false)).unwrap().path(&prefix);
    let body_path=route.get(Slot::Mesh(Part::Body,false)).unwrap().path(&prefix);
    let glb=fs::read(scope.root.join(&output)).unwrap();
    let stored=["obj","mtl","png"].into_iter().zip(pins.iter())
        .map(|(ext,pin)|prefix.join("production-files").join(format!("{pin}.{ext}"))).collect::<Vec<_>>();
    fs::remove_dir_all(&inbox).unwrap();
    let backup_dir=tmp.path().join("pair-obj-backup");
    fs::create_dir(&backup_dir).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let archive=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("pair-obj-restore")).restore(&archive).unwrap();
    for (path,bytes) in stored.iter().zip(&original) {
        assert_eq!(&fs::read(restored.root.join(path)).unwrap(),bytes);
    }
    assert_eq!(fs::read(restored.root.join(output)).unwrap(),glb);
    assert_eq!(fs::read(restored.root.join(body_path)).unwrap(),body);
}

#[test]
#[ignore = "requires real Blender for two exact textured OBJ bundles"]
fn guided_character_dual_obj_pair_preserves_distinct_bundles_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,baseline)=character_mesh_inbox_fixture();
    let scope=Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let mut originals=Vec::new();
    let mut inputs=Vec::new();
    for (side,color) in [("head",[209,64,82]),("body",[21,216,90])] {
        fs::create_dir(inbox.join(side)).unwrap();
        let paths=[format!("{side}.obj"),format!("{side}/cloth.mtl"),format!("{side}/cloth.png")];
        fs::write(inbox.join(&paths[0]),format!("mtllib {}\no {side}\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Cloth\nf 1/1/1 2/2/1 3/3/1\n",paths[1])).unwrap();
        fs::write(inbox.join(&paths[1]),format!("# {side}\nnewmtl Cloth\nKd 1 1 1\nmap_Kd cloth.png\n")).unwrap();
        image::save_buffer(inbox.join(&paths[2]),&color,1,1,image::ColorType::Rgb8).unwrap();
        let mut manifest=std::collections::BTreeMap::new();
        for (name,ext) in paths.iter().zip(["obj","mtl","png"]) {
            let bytes=fs::read(inbox.join(name)).unwrap();
            let pin=format!("{:x}",Sha256::digest(&bytes));
            originals.push((format!("{pin}.{ext}"),bytes));
            manifest.insert(name.clone(),pin);
        }
        inputs.push(json!({"fileName":paths[0],"expectedSha256":manifest[&paths[0]],"objManifest":manifest}));
    }
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,"head":inputs[0],"body":inputs[1]});
    let before=hashes(&scope.root);
    let mut bad=request.clone();
    bad["body"]["objManifest"]["body/cloth.png"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_mesh_pair_stage",request,None);
    assert_eq!(result["models"][0]["sourceMemberCount"],3);
    assert_eq!(result["models"][1]["sourceMemberCount"],3);
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,baseline.revision+1);
    assert_eq!(route.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let converted=[Part::Head,Part::Body].map(|part| {
        let path=route.get(Slot::Mesh(part,false)).unwrap().path(&prefix);
        let bytes=fs::read(scope.root.join(&path)).unwrap();
        (path,bytes)
    });
    assert_ne!(converted[0].0,converted[1].0);
    fs::remove_dir_all(&inbox).unwrap();
    let backup_dir=tmp.path().join("dual-obj-backup");
    fs::create_dir(&backup_dir).unwrap();
    let archive=projects::Project::open(&scope.root).unwrap().backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("dual-obj-restore")).restore(&archive).unwrap();
    for (name,bytes) in originals {
        assert_eq!(fs::read(restored.root.join(&prefix).join("production-files").join(name)).unwrap(),bytes);
    }
    for (path,bytes) in converted { assert_eq!(fs::read(restored.root.join(path)).unwrap(),bytes); }
}

#[test]
#[ignore = "uses real Blender to verify intact textured OBJ and FBX pair staging"]
fn guided_character_obj_fbx_pair_preserves_all_originals_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,baseline)=character_mesh_inbox_fixture();
    let scope=Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir_all(inbox.join("m/maps")).unwrap();
    let names=["Head.obj","m/cloth.mtl","m/maps/cloth.png"];
    fs::write(inbox.join(names[0]),b"mtllib m/cloth.mtl\no Head\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Cloth\nf 1/1/1 2/2/1 3/3/1\n").unwrap();
    fs::write(inbox.join(names[1]),b"newmtl Cloth\nKd 1 1 1\nmap_Kd maps/cloth.png\n").unwrap();
    image::save_buffer(inbox.join(names[2]),&[49,111,255],1,1,image::ColorType::Rgb8).unwrap();
    let original=names.map(|name|fs::read(inbox.join(name)).unwrap());
    let pins=original.each_ref().map(|bytes|format!("{:x}",Sha256::digest(bytes)));
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(inbox.join("Body.fbx")).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let body=fs::read(inbox.join("Body.fbx")).unwrap();
    let body_pin=format!("{:x}",Sha256::digest(&body));
    let manifest=names.into_iter().zip(pins.iter().cloned()).collect::<std::collections::BTreeMap<_,_>>();
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"obj-fbx-retry-1",
        "head":{"fileName":names[0],"expectedSha256":pins[0],"objManifest":manifest},
        "body":{"fileName":"Body.fbx","expectedSha256":body_pin}});
    let before=hashes(&scope.root);
    let mut bad=request.clone();bad["head"]["objManifest"][names[2]]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    let mut bad=request.clone();bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_mesh_pair_stage",request.clone(),None);
    assert_eq!(result["models"][0]["sourceFormat"],"obj");
    assert_eq!(result["models"][1]["sourceFormat"],"fbx");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,baseline.revision+1);
    assert_eq!(route.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let output=route.get(Slot::Mesh(Part::Head,false)).unwrap().path(&prefix);
    let body_path=route.get(Slot::Mesh(Part::Body,false)).unwrap().path(&prefix);
    let glb=fs::read(scope.root.join(&output)).unwrap();
    let derived_body=fs::read(scope.root.join(&body_path)).unwrap();
    let original_fbx=prefix.join("production-files").join(format!("{body_pin}.fbx"));
    let stored=["obj","mtl","png"].into_iter().zip(pins.iter())
        .map(|(ext,pin)|prefix.join("production-files").join(format!("{pin}.{ext}"))).collect::<Vec<_>>();
    fs::remove_dir_all(&inbox).unwrap();
    let saved=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_mesh_pair_stage",request.clone(),None),result);
    let mut different=request.clone();different["body"]["expectedSha256"]=json!("e".repeat(64));
    call(&scope,"guided_mesh_pair_stage",different,Some("does not match"));
    assert_eq!(hashes(&scope.root),saved);
    let damaged=scope.root.join(&stored[2]);
    fs::write(&damaged, vec![0u8; original[2].len()]).unwrap();
    call(&scope,"guided_mesh_pair_stage",request,Some("checksum mismatch"));
    fs::write(&damaged,&original[2]).unwrap();
    let backup_dir=tmp.path().join("pair-obj-backup");
    fs::create_dir(&backup_dir).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let archive=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("pair-obj-restore")).restore(&archive).unwrap();
    for (path,bytes) in stored.iter().zip(&original) {
        assert_eq!(&fs::read(restored.root.join(path)).unwrap(),bytes);
    }
    assert_eq!(fs::read(restored.root.join(output)).unwrap(),glb);
    assert_eq!(fs::read(restored.root.join(body_path)).unwrap(),derived_body);
    assert_eq!(fs::read(restored.root.join(original_fbx)).unwrap(),body);
}

#[test]
#[ignore = "requires real Blender for portable mixed Character ZIP pair"]
fn guided_character_zip_fbx_glb_preserves_originals_over_stdio() {
    use async_zip::{Compression,ZipEntryBuilder,base::write::ZipFileWriter};
    use crate::production::{Part,Route,Slot,character_mesh_inbox_fixture};
    let (tmp,view,before)=character_mesh_inbox_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    let external=tmp.path().join("source-assets");
    fs::create_dir(&external).unwrap();
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-2],use_selection=True,object_types={'MESH'},bake_anim=False); bpy.ops.export_scene.gltf(filepath=sys.argv[-1],export_format='GLB',use_selection=True)",
        "--"]).arg(external.join("Head.fbx")).arg(external.join("Body.glb")).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let head=fs::read(external.join("Head.fbx")).unwrap();
    let body=fs::read(external.join("Body.glb")).unwrap();
    let entries=[("head/Head.fbx",head.as_slice()),("body/Body.glb",body.as_slice())];
    let zip=futures_lite::future::block_on(async {
        let mut archive=Vec::new();
        let mut writer=ZipFileWriter::new(&mut archive);
        for (name,bytes) in entries {
            writer.write_entry_whole(ZipEntryBuilder::new(name.into(),Compression::Stored),bytes).await.unwrap();
        }
        writer.close().await.unwrap();
        archive
    });
    let file="Pair.zip";
    fs::write(inbox.join(file),&zip).unwrap();
    let pin=|bytes:&[u8]|format!("{:x}",Sha256::digest(bytes));
    let base=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":before.revision,
        "expectedSourceSha256s":view.source,"archive":{"fileName":file,"expectedSha256":pin(&zip)}});
    let mut list=base.clone();
    list["entryNames"]=json!([entries[0].0,entries[1].0]);
    let items=call(&scope,"guided_mesh_zip_list",list,None);
    assert_eq!(items["entries"][0]["format"],"FBX");
    assert_eq!(items["entries"][0]["sha256"],pin(&head));
    assert_eq!(items["entries"][1]["format"],"GLB");
    let mut stage=base;
    stage["idempotencyKey"]=json!("initial-character-zip");
    stage["head"]=json!({"entryName":entries[0].0,"expectedSha256":pin(&head)});
    stage["body"]=json!({"entryName":entries[1].0,"expectedSha256":pin(&body)});
    let unchanged=hashes(&scope.root);
    let mut bad=stage.clone();bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_zip_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),unchanged);
    let result=call(&scope,"guided_mesh_zip_stage",stage.clone(),None);
    assert_eq!(result["models"][0]["sourceFormat"],"fbx");
    assert_eq!(result["models"][1]["sourceFormat"],"glb");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,before.revision+1);
    assert_eq!(route.completed,before.completed);
    let folder=Path::new("characters").join(&view.card);
    let original=folder.join("production-files").join(format!("{}.fbx",pin(&head)));
    let head_derived=route.get(Slot::Mesh(Part::Head,false)).unwrap().path(&folder);
    let body_saved=route.get(Slot::Mesh(Part::Body,false)).unwrap().path(&folder);
    let head_glb=fs::read(scope.root.join(&head_derived)).unwrap();
    fs::remove_dir_all(&inbox).unwrap();
    let after_import=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_mesh_zip_stage",stage.clone(),None),result);
    let mut conflict=stage.clone();
    conflict["archive"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_zip_stage",conflict,Some("saved request"));
    assert_eq!(hashes(&scope.root),after_import);
    let backup_dir=tmp.path().join("paired-zip-backup");
    fs::create_dir(&backup_dir).unwrap();
    let archive=projects::Project::open(&scope.root).unwrap().backup(&backup_dir).unwrap();
    let recovered=projects::Library::at(tmp.path().join("paired-zip-restore")).restore(&archive).unwrap();
    assert_eq!(fs::read(recovered.root.join(original)).unwrap(),head);
    assert_eq!(fs::read(recovered.root.join(head_derived)).unwrap(),head_glb);
    assert_eq!(fs::read(recovered.root.join(body_saved)).unwrap(),body);

    // Reach segmented review through the native approval and handoff,
    // then stage two distinct binary FBXs from one fresh pinned archive.
    let directory=scope.root.join(&folder);
    let approved=route.advance(&directory,&view.source).unwrap();
    let handoff=tmp.path().join("segmented-pair-handoff");
    fs::create_dir(&handoff).unwrap();
    let (segmented,_)=approved.handoff(&directory,&handoff).unwrap();
    assert_eq!(segmented.completed,6);
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let second_path=external.join("Segmented Body.fbx");
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); obj=bpy.data.objects['Cube']; obj.select_set(True); obj.scale=(2,1,3); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(&second_path).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let second=fs::read(second_path).unwrap();
    assert_ne!(pin(&head),pin(&second));
    let names=["head/Head.fbx","body/Segmented Body.fbx"];
    let zip=futures_lite::future::block_on(async {
        let mut bytes=Vec::new();
        let mut writer=ZipFileWriter::new(&mut bytes);
        for (name,source) in names.into_iter().zip([head.as_slice(),second.as_slice()]) {
            writer.write_entry_whole(ZipEntryBuilder::new(name.into(),Compression::Stored),source).await.unwrap();
        }
        writer.close().await.unwrap();
        bytes
    });
    fs::create_dir(&inbox).unwrap();
    fs::write(inbox.join("Segmented.zip"),&zip).unwrap();
    let mut stage=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":segmented.revision,
        "expectedSourceSha256s":view.source,"archive":{"fileName":"Segmented.zip","expectedSha256":pin(&zip)},
        "head":{"entryName":names[0],"expectedSha256":pin(&head)},
        "body":{"entryName":names[1],"expectedSha256":pin(&second)}});
    let unchanged=hashes(&scope.root);
    call(&scope,"guided_mesh_zip_stage",stage.clone(),Some("active production"));
    stage["expectedStage"]=json!("receive-segments");
    stage["idempotencyKey"]=json!("segmented-character-zip");
    let mut bad=stage.clone();bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_zip_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),unchanged);
    let receipt=call(&scope,"guided_mesh_zip_stage",stage.clone(),None);
    assert_eq!(receipt["stage"],"receive-segments");
    assert_eq!(receipt["models"][0]["slot"],"segmented-head");
    assert_eq!(receipt["models"][1]["slot"],"segmented-body");
    assert_eq!(receipt["reviewApproved"],false);
    let checked=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(checked.revision,segmented.revision+1);
    assert_eq!(checked.completed,6);
    for part in [Part::Head,Part::Body] {
        assert_eq!(checked.get(Slot::Mesh(part,false)),route.get(Slot::Mesh(part,false)));
        assert!(checked.get(Slot::Mesh(part,true)).is_some());
    }
    fs::remove_dir_all(&inbox).unwrap();
    let replayed=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_mesh_zip_stage",stage,None),receipt);
    assert_eq!(hashes(&scope.root),replayed);
    let out=tmp.path().join("segmented-archive-backup");
    fs::create_dir(&out).unwrap();
    let backup=projects::Project::open(&scope.root).unwrap().backup(&out).unwrap();
    let recovered=projects::Library::at(tmp.path().join("segmented-archive-restore")).restore(&backup).unwrap();
    assert!(!recovered.root.join("production-model-inbox").exists());
    for raw in [&head,&second] {
        let member=folder.join("production-files").join(format!("{}.fbx",pin(raw)));
        assert_eq!(&fs::read(recovered.root.join(member)).unwrap(),raw);
    }

}

#[test]
fn view_batch_exact_replay_survives_inbox_removal_over_stdio() {
    use crate::production::{empty_view_replay_fixture, Face, Part, Route, Slot, DepthPairState};
    let (_tmp, view, initial, color, depth) = empty_view_replay_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let c=Slot::View(Part::Head,Face::Front,false);
    let d=Slot::View(Part::Head,Face::Front,true);
    let inbox=scope.root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    fs::copy(&color,inbox.join("Color.png")).unwrap();
    fs::copy(&depth,inbox.join("Depth.png")).unwrap();
    let sha=|p:&Path|format!("{:x}",Sha256::digest(fs::read(p).unwrap()));
    let exact=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":initial.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"paired-views-once","views":[
        {"slot":c.key(),"fileName":"Color.png","expectedSha256":sha(&color)},
        {"slot":d.key(),"fileName":"Depth.png","expectedSha256":sha(&depth)}]});
    let saved=call(&scope,"guided_view_batch_stage",exact.clone(),None);
    assert_eq!(saved["revision"],initial.revision+1);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.depth_pair_state(d,None),DepthPairState::Matched);
    fs::remove_dir_all(&inbox).unwrap();
    let before=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_view_batch_stage",exact.clone(),None),saved);
    let mut wrong=exact.clone();
    wrong["views"][0]["fileName"]=json!("Other.png");
    call(&scope,"guided_view_batch_stage",wrong,Some("saved request"));
    assert_eq!(hashes(&scope.root),before);
    let folder=scope.root.join("characters").join(&view.card);
    let saved_color=route.get(c).unwrap().path(&folder);
    fs::write(saved_color,b"damaged").unwrap();
    let damaged=hashes(&scope.root);
    call(&scope,"guided_view_batch_stage",exact,Some("saved"));
    assert_eq!(hashes(&scope.root),damaged);
}

#[test]
fn guided_single_loose_gltf_preserves_exact_bin_and_texture_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp, view, before) = character_mesh_inbox_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    crate::production::minimal_gltf_bundle(&inbox);
    let digest=|bytes:&[u8]|format!("{:x}",Sha256::digest(bytes));
    let paths=["Sample one.gltf","positions.bin","sparse.bin","Local maps/red.png"];
    let originals=paths.map(|name|fs::read(inbox.join(name)).unwrap());
    let pins=paths.into_iter().zip(&originals).map(|(name,bytes)|(name.to_owned(),digest(bytes)))
        .collect::<std::collections::BTreeMap<_,_>>();
    let exact=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":before.revision,
        "expectedSourceSha256s":view.source,"slot":"mesh-head","relativePath":"production-model-inbox/Sample one.gltf",
        "expectedSha256":pins["Sample one.gltf"],"gltfManifest":pins});
    let state=hashes(&scope.root);
    let mut wrong=exact.clone();
    wrong["gltfManifest"]["positions.bin"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_slot_stage",wrong,Some("SHA-256"));
    let mut extra=exact.clone();
    extra["gltfManifest"]["unreferenced.bin"]=json!("1".repeat(64));
    call(&scope,"guided_mesh_slot_stage",extra,Some("not used"));
    assert_eq!(hashes(&scope.root),state);
    let result=call(&scope,"guided_mesh_slot_stage",exact,None);
    assert_eq!(result["sourceFormat"],"gltf");
    assert_eq!(result["sourceMemberCount"],4);
    assert_eq!(result["revision"],before.revision+1);
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let saved=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert!(saved.get(Slot::Mesh(Part::Body,false)).is_none());
    let folder=Path::new("characters").join(&view.card);
    let model=saved.get(Slot::Mesh(Part::Head,false)).unwrap().path(&folder);
    let glb=fs::read(scope.root.join(&model)).unwrap();
    let data=gltf::Gltf::from_slice(&glb).unwrap();
    assert_eq!(data.images().count(),1);
    assert!(matches!(data.images().next().unwrap().source(),gltf::image::Source::View{..}));
    fs::remove_dir_all(&inbox).unwrap();
    let out=tmp.path().join("gltf-native-backup");
    fs::create_dir(&out).unwrap();
    let backup=projects::Project::open(&scope.root).unwrap().backup(&out).unwrap();
    let restored=projects::Library::at(tmp.path().join("gltf-restored")).restore(&backup).unwrap();
    for (name,bytes) in paths.into_iter().zip(&originals) {
        let ext=Path::new(name).extension().unwrap().to_str().unwrap();
        let retained=folder.join("production-files").join(format!("{}.{ext}",digest(bytes)));
        assert_eq!(&fs::read(restored.root.join(retained)).unwrap(),bytes);
    }
    assert_eq!(fs::read(restored.root.join(model)).unwrap(),glb);
}

#[test]
fn guided_gltf_pair_keeps_both_sources_and_replays_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,before)=character_mesh_inbox_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    crate::production::minimal_gltf_bundle(&inbox);
    let base=fs::read(inbox.join("Sample one.gltf")).unwrap();
    let mut other: J=serde_json::from_slice(&base).unwrap();
    other["asset"]["generator"]=json!("distinct fixture");
    let other=serde_json::to_vec(&other).unwrap();
    fs::write(inbox.join("Body.gltf"),&other).unwrap();
    let sha=|b:&[u8]|format!("{:x}",Sha256::digest(b));
    let make=|name:&str,bytes:&[u8]|{
        let mut pins=std::collections::BTreeMap::new();
        for sidecar in ["positions.bin","sparse.bin","Local maps/red.png"] {
            pins.insert(sidecar,sha(&fs::read(inbox.join(sidecar)).unwrap()));
        }
        pins.insert(name,sha(bytes));
        json!({"fileName":name,"expectedSha256":sha(bytes),"gltfManifest":pins})
    };
    let exact=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":before.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"gltf-pair","head":make("Sample one.gltf",&base),"body":make("Body.gltf",&other)});
    let pristine=hashes(&scope.root);
    let mut wrong=exact.clone();wrong["body"]["gltfManifest"]["sparse.bin"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",wrong,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),pristine);
    let result=call(&scope,"guided_mesh_pair_stage",exact.clone(),None);
    assert_eq!(result["revision"],before.revision+1);
    assert_eq!(result["models"][0]["sourceFormat"],"gltf");
    assert_eq!(result["models"][1]["originalSha256"],sha(&other));
    assert_eq!(result["stageAdvanced"],false);
    fs::remove_dir_all(&inbox).unwrap();
    let frozen=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_mesh_pair_stage",exact,None),result);
    assert_eq!(hashes(&scope.root),frozen);
    let out=tmp.path().join("gltf-pair-backup");
    fs::create_dir(&out).unwrap();
    let backup=projects::Project::open(&scope.root).unwrap().backup(&out).unwrap();
    let restored=projects::Library::at(tmp.path().join("gltf-pair-restored")).restore(&backup).unwrap();
    let dir=Path::new("characters").join(&view.card);
    for original in [&base,&other]{
        assert_eq!(&fs::read(restored.root.join(&dir).join("production-files").join(format!("{}.gltf",sha(original)))).unwrap(),original);
    }
    let route=Route::read_owned_review_route(&restored.root,&view.card).unwrap();
    for part in [Part::Head,Part::Body] {assert!(route.get(Slot::Mesh(part,false)).is_some());}
    let (_tmp, mixed, fresh)=character_mesh_inbox_fixture();
    let mixed_scope=Scope{root:mixed.root.clone(),id:mixed.project.clone()};
    let inbox=mixed_scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    crate::production::minimal_gltf_bundle(&inbox);
    let loose=fs::read(inbox.join("Sample one.gltf")).unwrap();
    let mut pins=std::collections::BTreeMap::new();
    for path in ["Sample one.gltf","positions.bin","sparse.bin","Local maps/red.png"] {
        pins.insert(path,sha(&fs::read(inbox.join(path)).unwrap()));
    }
    let glb=crate::glb::test_triangle(2);
    fs::write(inbox.join("Body.glb"),&glb).unwrap();
    let mixed_req=json!({"projectId":mixed_scope.id,"characterId":mixed.card,"expectedRevision":fresh.revision,
        "expectedSourceSha256s":mixed.source,"idempotencyKey":"gltf-and-glb",
        "head":{"fileName":"Sample one.gltf","expectedSha256":sha(&loose),"gltfManifest":pins},
        "body":{"fileName":"Body.glb","expectedSha256":sha(&glb)}});
    let mixed_result=call(&mixed_scope,"guided_mesh_pair_stage",mixed_req.clone(),None);
    assert_eq!(mixed_result["models"][1]["sourceFormat"],"glb");
    assert_eq!(mixed_result["models"][1]["artifact"]["sha256"],sha(&glb));
    fs::remove_dir_all(&inbox).unwrap();
    let frozen=hashes(&mixed_scope.root);
    assert_eq!(call(&mixed_scope,"guided_mesh_pair_stage",mixed_req,None),mixed_result);
    assert_eq!(hashes(&mixed_scope.root),frozen);
}

#[test]
#[ignore = "uses real Blender to verify intact textured glTF and FBX pair staging"]
fn guided_character_gltf_fbx_pair_preserves_all_originals_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,baseline)=character_mesh_inbox_fixture();
    let scope=Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    crate::production::minimal_gltf_bundle(&inbox);
    let names=["Sample one.gltf","positions.bin","sparse.bin","Local maps/red.png"];
    let original=names.map(|name|fs::read(inbox.join(name)).unwrap());
    let pins=original.each_ref().map(|bytes|format!("{:x}",Sha256::digest(bytes)));
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let done=Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","2","--python-expr",
        "import bpy,sys; bpy.ops.object.select_all(action='DESELECT'); bpy.data.objects['Cube'].select_set(True); bpy.ops.export_scene.fbx(filepath=sys.argv[-1],use_selection=True,object_types={'MESH'},bake_anim=False)",
        "--"]).arg(inbox.join("Body.fbx")).output().unwrap();
    assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
    let body=fs::read(inbox.join("Body.fbx")).unwrap();
    let body_pin=format!("{:x}",Sha256::digest(&body));
    let manifest=names.into_iter().zip(pins.iter().cloned()).collect::<std::collections::BTreeMap<_,_>>();
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"gltf-fbx-retry-1",
        "head":{"fileName":names[0],"expectedSha256":pins[0],"gltfManifest":manifest},
        "body":{"fileName":"Body.fbx","expectedSha256":body_pin}});
    let before=hashes(&scope.root);
    let mut bad=request.clone();bad["head"]["gltfManifest"][names[3]]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    let mut bad=request.clone();bad["body"]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_mesh_pair_stage",request.clone(),None);
    assert_eq!(result["models"][0]["sourceFormat"],"gltf");
    assert_eq!(result["models"][1]["sourceFormat"],"fbx");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,baseline.revision+1);
    assert_eq!(route.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let output=route.get(Slot::Mesh(Part::Head,false)).unwrap().path(&prefix);
    let body_path=route.get(Slot::Mesh(Part::Body,false)).unwrap().path(&prefix);
    let glb=fs::read(scope.root.join(&output)).unwrap();
    let derived_body=fs::read(scope.root.join(&body_path)).unwrap();
    let original_fbx=prefix.join("production-files").join(format!("{body_pin}.fbx"));
    let stored=["gltf","bin","bin","png"].into_iter().zip(pins.iter())
        .map(|(ext,pin)|prefix.join("production-files").join(format!("{pin}.{ext}"))).collect::<Vec<_>>();
    fs::remove_dir_all(&inbox).unwrap();
    let saved=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_mesh_pair_stage",request.clone(),None),result);
    let mut different=request.clone();different["body"]["expectedSha256"]=json!("e".repeat(64));
    call(&scope,"guided_mesh_pair_stage",different,Some("does not match"));
    assert_eq!(hashes(&scope.root),saved);
    let damaged=scope.root.join(&stored[2]);
    fs::write(&damaged, vec![0u8; original[2].len()]).unwrap();
    call(&scope,"guided_mesh_pair_stage",request,Some("checksum mismatch"));
    fs::write(&damaged,&original[2]).unwrap();
    let backup_dir=tmp.path().join("pair-gltf-backup");
    fs::create_dir(&backup_dir).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let archive=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("pair-gltf-restore")).restore(&archive).unwrap();
    for (path,bytes) in stored.iter().zip(&original) {
        assert_eq!(&fs::read(restored.root.join(path)).unwrap(),bytes);
    }
    assert_eq!(fs::read(restored.root.join(output)).unwrap(),glb);
    assert_eq!(fs::read(restored.root.join(body_path)).unwrap(),derived_body);
    assert_eq!(fs::read(restored.root.join(original_fbx)).unwrap(),body);
}

#[test]
#[ignore = "requires real Blender 5.3 for OBJ conversion and textured mixed-pair restore"]
fn guided_character_gltf_obj_pair_preserves_all_originals_over_stdio() {
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture};
    let (tmp,view,baseline)=character_mesh_inbox_fixture();
    let scope=Scope {root:view.root.clone(),id:view.project.clone()};
    let inbox=scope.root.join("production-model-inbox");
    fs::create_dir(&inbox).unwrap();
    crate::production::minimal_gltf_bundle(&inbox);
    let names=["Sample one.gltf","positions.bin","sparse.bin","Local maps/red.png"];
    let original=names.map(|name|fs::read(inbox.join(name)).unwrap());
    let pins=original.each_ref().map(|bytes|format!("{:x}",Sha256::digest(bytes)));
    let obj_names=["Body.obj","Body.mtl","body-map.png"];
    fs::write(inbox.join(obj_names[0]), b"mtllib Body.mtl\no Body\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Cloth\nf 1/1/1 2/2/1 3/3/1\n").unwrap();
    fs::write(inbox.join(obj_names[1]),b"newmtl Cloth\nKd 1 1 1\nmap_Kd body-map.png\n").unwrap();
    image::save_buffer(inbox.join(obj_names[2]),&[49,111,255],1,1,image::ColorType::Rgb8).unwrap();
    let obj_originals=obj_names.map(|name|fs::read(inbox.join(name)).unwrap());
    let obj_pins=obj_originals.each_ref().map(|bytes|format!("{:x}",Sha256::digest(bytes)));
    let obj_manifest=obj_names.into_iter().zip(obj_pins.iter().cloned()).collect::<std::collections::BTreeMap<_,_>>();
    let manifest=names.into_iter().zip(pins.iter().cloned()).collect::<std::collections::BTreeMap<_,_>>();
    let request=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":baseline.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"gltf-obj-retry-1",
        "head":{"fileName":names[0],"expectedSha256":pins[0],"gltfManifest":manifest},
        "body":{"fileName":"Body.obj","expectedSha256":obj_pins[0],"objManifest":obj_manifest}});
    let before=hashes(&scope.root);
    let mut bad=request.clone();bad["head"]["gltfManifest"][names[3]]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    let mut bad=request.clone();bad["body"]["objManifest"]["body-map.png"]=json!("0".repeat(64));
    call(&scope,"guided_mesh_pair_stage",bad,Some("SHA-256"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_mesh_pair_stage",request.clone(),None);
    assert_eq!(result["models"][0]["sourceFormat"],"gltf");
    assert_eq!(result["models"][1]["sourceFormat"],"obj");
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.revision,baseline.revision+1);
    assert_eq!(route.completed,baseline.completed);
    let prefix=Path::new("characters").join(&view.card);
    let output=route.get(Slot::Mesh(Part::Head,false)).unwrap().path(&prefix);
    let body_path=route.get(Slot::Mesh(Part::Body,false)).unwrap().path(&prefix);
    let glb=fs::read(scope.root.join(&output)).unwrap();
    let derived_body=fs::read(scope.root.join(&body_path)).unwrap();

    let stored=["gltf","bin","bin","png"].into_iter().zip(pins.iter())
        .map(|(ext,pin)|prefix.join("production-files").join(format!("{pin}.{ext}"))).collect::<Vec<_>>();
    fs::remove_dir_all(&inbox).unwrap();
    let saved=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_mesh_pair_stage",request.clone(),None),result);
    let mut different=request.clone();different["body"]["expectedSha256"]=json!("e".repeat(64));
    call(&scope,"guided_mesh_pair_stage",different,Some("does not match"));
    assert_eq!(hashes(&scope.root),saved);
    let damaged=scope.root.join(&stored[2]);
    fs::write(&damaged, vec![0u8; original[2].len()]).unwrap();
    call(&scope,"guided_mesh_pair_stage",request,Some("checksum mismatch"));
    fs::write(&damaged,&original[2]).unwrap();
    let backup_dir=tmp.path().join("pair-gltf-backup");
    fs::create_dir(&backup_dir).unwrap();
    let project=projects::Project::open(&scope.root).unwrap();
    let archive=project.backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("pair-gltf-restore")).restore(&archive).unwrap();
    for (path,bytes) in stored.iter().zip(&original) {
        assert_eq!(&fs::read(restored.root.join(path)).unwrap(),bytes);
    }
    assert_eq!(fs::read(restored.root.join(output)).unwrap(),glb);
    assert_eq!(fs::read(restored.root.join(body_path)).unwrap(),derived_body);
    for ((pin,ext),bytes) in obj_pins.iter().zip(["obj","mtl","png"]).zip(&obj_originals){
        let path=prefix.join("production-files").join(format!("{pin}.{ext}"));
        assert_eq!(&fs::read(restored.root.join(path)).unwrap(),bytes);
    }
}

#[test]
fn manual_character_zip_import_uses_exact_nested_member_without_touching_other_slot() {
    use async_zip::{Compression, ZipEntryBuilder, base::write::ZipFileWriter};
    use crate::production::{Part, Route, Slot, character_mesh_inbox_fixture, open_user_mesh_zip};
    let (tmp,view,before)=character_mesh_inbox_fixture();
    let character_dir=Path::new("characters").join(&view.card);
    let head=Slot::Mesh(Part::Head,false);
    let body=Slot::Mesh(Part::Body,false);
    let downloads=tmp.path().join("Downloads");
    fs::create_dir(&downloads).unwrap();
    assert!(!downloads.starts_with(&view.root));
    crate::production::minimal_gltf_bundle(&downloads);
    let native_dir=view.root.join(&character_dir);
    let sibling=crate::glb::test_triangle(1);
    fs::write(downloads.join("Existing.glb"),&sibling).unwrap();
    let current=before.ingest(&native_dir,body,&downloads.join("Existing.glb")).unwrap();
    let old_body=current.get(body).unwrap().clone();
    let (_other_tmp,other,other_route)=character_mesh_inbox_fixture();
    let other_dir=other.root.join("characters").join(&other.card);
    let textured=other_route.ingest_mesh_gltf(&other_dir,head,&downloads.join("Sample one.gltf")).unwrap();
    let selected=fs::read(textured.get(head).unwrap().path(&other_dir)).unwrap();
    let original_scene=crate::glb::parse_staged_bytes("Model.glb".into(),selected.clone()).unwrap();
    assert_eq!(original_scene.images.len(),1);
    let decoy=crate::glb::test_triangle(2);
    let archive=futures_lite::future::block_on(async {
        let mut zip=Vec::new();
        let mut writer=ZipFileWriter::new(&mut zip);
        for (name,bytes) in [("decoy/Model.glb",decoy.as_slice()),("studio/export/Model.glb",selected.as_slice())] {
            writer.write_entry_whole(ZipEntryBuilder::new(name.into(),Compression::Deflate),bytes).await.unwrap();
        }
        writer.close().await.unwrap();
        zip
    });
    let file=downloads.join("Studio export.zip");
    fs::write(&file,archive).unwrap();
    let chooser=open_user_mesh_zip(&current,head,&file).unwrap();
    assert_eq!(chooser.names,vec!["decoy/Model.glb","studio/export/Model.glb"]);
    let untouched=hashes(&view.root);
    assert!(chooser.import(&view.root,&view.project,&view.card,&view.source,"Model.glb").is_err());
    assert_eq!(hashes(&view.root),untouched);
    let updated=chooser.import(&view.root,&view.project,&view.card,&view.source,"studio/export/Model.glb").unwrap();
    assert_eq!(updated.revision,current.revision+1);
    assert_eq!(updated.completed,current.completed);
    assert_eq!(updated.get(body),Some(&old_body));
    let model=updated.get(head).unwrap().clone();
    assert_eq!(model.sha256,format!("{:x}",Sha256::digest(&selected)));
    fs::remove_file(file).unwrap();
    let loaded=Route::read_owned_review_route(&view.root,&view.card).unwrap();
    assert_eq!(loaded.get(head),Some(&model));
    assert_eq!(loaded.get(body),Some(&old_body));
    let reopened=fs::read(model.path(&native_dir)).unwrap();
    let decoded=crate::glb::parse_staged_bytes("Model.glb".into(),reopened).unwrap();
    assert_eq!(decoded.images.len(),1);
    assert_eq!(decoded.images[0].as_raw(),original_scene.images[0].as_raw());
    let backup_dir=tmp.path().join("manual-zip-backup");
    fs::create_dir(&backup_dir).unwrap();
    let backup=projects::Project::open(&view.root).unwrap().backup(&backup_dir).unwrap();
    let restored=projects::Library::at(tmp.path().join("manual-zip-restore")).restore(&backup).unwrap();
    assert_eq!(fs::read(model.path(&restored.root.join(&character_dir))).unwrap(),selected);
    assert_eq!(fs::read(old_body.path(&restored.root.join(&character_dir))).unwrap(),sibling);
}

#[test]
fn guided_color_reconstruction_notes_are_exact_pending_version_data() {
    use crate::production::{empty_view_replay_fixture, Face, Part, Route, Slot};
    let (_tmp, view, initial, color, depth) = empty_view_replay_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let c=Slot::View(Part::Head,Face::Front,false);
    let d=Slot::View(Part::Head,Face::Front,true);
    let body=Slot::View(Part::Body,Face::Front,false);
    let inbox=scope.root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    fs::copy(&color,inbox.join("Color.png")).unwrap();
    fs::copy(&depth,inbox.join("Depth.png")).unwrap();
    let sha=|p:&Path|format!("{:x}",Sha256::digest(fs::read(p).unwrap()));
    let common=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":initial.revision,
        "expectedSourceSha256s":view.source});
    let mut request=common.clone();
    request["views"]=json!([
        {"slot":d.key(),"fileName":"Depth.png","expectedSha256":sha(&depth)},
        {"slot":c.key(),"fileName":"Color.png","expectedSha256":sha(&color),
         "reconstructionNote":"  Контур воротника восстановлен по силуэту.  "}
    ]);
    request["idempotencyKey"]=json!("color-reconstruction-unique");
    let before=hashes(&scope.root);
    let mut bad=request.clone();bad["views"][0]["reconstructionNote"]=json!("Not a Color view.");
    call(&scope,"guided_view_batch_stage",bad,Some("reconstruction note requires Color"));
    assert_eq!(hashes(&scope.root),before);
    let mut bad=request.clone();bad["views"][1]["reconstructionNote"]=json!("а".repeat(401));
    call(&scope,"guided_view_batch_stage",bad,Some("400"));
    assert_eq!(hashes(&scope.root),before);
    let batch=call(&scope,"guided_view_batch_stage",request.clone(),None);
    assert_eq!(batch["revision"],initial.revision+1);
    let loaded=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(loaded.completed,initial.completed);
    assert_eq!(loaded.color_reconstruction_note(c,0),Some("Контур воротника восстановлен по силуэту."));
    assert_eq!(loaded.color_reconstruction_note(d,0),None);
    fs::remove_file(inbox.join("Color.png")).unwrap();
    fs::remove_file(inbox.join("Depth.png")).unwrap();
    let frozen=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_view_batch_stage",request.clone(),None),batch);
    let mut changed=request;changed["views"][1]["reconstructionNote"]=json!("Changed assumption.");
    call(&scope,"guided_view_batch_stage",changed,Some("does not match the saved request"));
    assert_eq!(hashes(&scope.root),frozen);
    let mut listing=common.clone();listing["expectedRevision"]=batch["revision"].clone();listing["slot"]=json!(c.key());
    let prior=call(&scope,"guided_view_history_list",listing.clone(),None);
    assert_eq!(prior["currentColorRevision"]["imageSha256"],sha(&color));
    assert_eq!(prior["currentColorRevision"]["reconstructionNote"],"Контур воротника восстановлен по силуэту.");
    assert_eq!(prior["versions"].as_array().unwrap().len(),0);
    let replaced=inbox.join("Second.png");
    image::RgbaImage::from_pixel(32,32,image::Rgba([113,91,35,255])).save(&replaced).unwrap();
    let mut single=common;single["expectedRevision"]=batch["revision"].clone();single["slot"]=json!(body.key());
    single["fileName"]=json!("Second.png");single["expectedSha256"]=json!(sha(&replaced));
    single["reconstructionNote"]=json!("Trim inferred from the opposite side.");
    let result=call(&scope,"guided_color_view_stage",single,None);
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let next=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(next.color_reconstruction_note(body,0),Some("Trim inferred from the opposite side."));
    let folder=scope.root.join("characters").join(&view.card);
    let altered=next.ingest(&folder,c,&replaced).unwrap();
    listing["expectedRevision"]=json!(altered.revision);
    let history=call(&scope,"guided_view_history_list",listing.clone(),None);
    assert!(history.get("currentColorRevision").is_none());
    assert_eq!(history["versions"][0]["version"],0);
    assert_eq!(history["versions"][0]["reconstructionNote"],"Контур воротника восстановлен по силуэту.");
    listing["version"]=json!(0);
    listing["expectedSha256"]=json!(sha(&color));
    let restore_before=hashes(&scope.root);
    let mut wrong=listing.clone();wrong["expectedSha256"]=json!("0".repeat(64));
    call(&scope,"guided_view_history_restore",wrong,Some("active history"));
    assert_eq!(hashes(&scope.root),restore_before);
    let restored=call(&scope,"guided_view_history_restore",listing.clone(),None);
    assert_eq!(restored["version"],2);
    assert_eq!(restored["reviewApproved"],false);
    assert_eq!(restored["stageAdvanced"],false);
    listing["expectedRevision"]=restored["revision"].clone();
    listing.as_object_mut().unwrap().remove("version");
    listing.as_object_mut().unwrap().remove("expectedSha256");
    let history=call(&scope,"guided_view_history_list",listing,None);
    assert_eq!(history["currentColorRevision"]["version"],2);
    assert_eq!(history["currentColorRevision"]["imageSha256"],sha(&color));
    assert_eq!(history["currentColorRevision"]["reconstructionNote"],"Контур воротника восстановлен по силуэту.");
    let reread=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(reread.color_reconstruction_note(c,0),reread.color_reconstruction_note(c,2));
    assert_eq!(reread.color_reconstruction_note(c,1),None);

    // A new pending revision may declare its own inferred detail.
    fs::copy(&color,inbox.join("Body-revision.png")).unwrap();
    let mut revise=json!({"projectId":scope.id,"characterId":view.card,
        "expectedRevision":reread.revision,"expectedSourceSha256s":view.source,"slot":body.key(),
        "expectedCurrentVersion":0,"expectedCurrentSha256":sha(&replaced),
        "fileName":"Body-revision.png","expectedSha256":sha(&color),
        "reconstructionNote":" "});
    let frozen=hashes(&scope.root);
    call(&scope,"guided_color_view_revise",revise.clone(),Some("400"));
    assert_eq!(hashes(&scope.root),frozen);
    revise["reconstructionNote"]=json!("  Исправлена реконструкция манжеты.  ");
    let replacement=call(&scope,"guided_color_view_revise",revise,None);
    assert_eq!(replacement["version"],1);
    assert_eq!(replacement["reviewApproved"],false);
    assert_eq!(replacement["stageAdvanced"],false);
    let updated=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(updated.color_reconstruction_note(body,0),Some("Trim inferred from the opposite side."));
    assert_eq!(updated.color_reconstruction_note(body,1),Some("Исправлена реконструкция манжеты."));
    assert_eq!(updated.color_reconstruction_note(c,2),reread.color_reconstruction_note(c,2));

    let new_color=inbox.join("Body-final.png");
    image::RgbaImage::from_pixel(32,32,image::Rgba([200,57,129,255])).save(&new_color).unwrap();
    fs::copy(&depth,inbox.join("Body-first-depth.png")).unwrap();
    let bd=Slot::View(Part::Body,Face::Front,true);
    let batch=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":updated.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"replace-color-with-first-depth","views":[
            {"slot":bd.key(),"fileName":"Body-first-depth.png","expectedSha256":sha(&depth)},
            {"slot":body.key(),"fileName":"Body-final.png","expectedSha256":sha(&new_color),
                "expectedCurrentVersion":1,"expectedCurrentSha256":sha(&color),"reconstructionNote":"Final cuff."}
        ]});
    let before=hashes(&scope.root);
    let mut wrong=batch.clone();wrong["views"][1]["expectedCurrentVersion"]=json!(0);
    call(&scope,"guided_view_batch_stage",wrong,Some("Color version"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_view_batch_stage",batch.clone(),None);
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let saved=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(saved.color_reconstruction_note(body,1),Some("Исправлена реконструкция манжеты."));
    assert_eq!(saved.color_reconstruction_note(body,2),Some("Final cuff."));
    assert_eq!(saved.depth_pair_state(bd,None),crate::production::DepthPairState::Matched);
    assert_eq!(saved.get(d),updated.get(d));
    fs::remove_dir_all(&inbox).unwrap();
    let after=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_view_batch_stage",batch,None),result);
    assert_eq!(hashes(&scope.root),after);
}

#[test]
fn guided_view_batch_revises_pinned_depth_without_changing_its_color() {
    use crate::production::{empty_view_replay_fixture, Face, Part, Route, Slot, DepthPairState};
    let (_tmp,view,route,color,depth)=empty_view_replay_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let c=Slot::View(Part::Head,Face::Front,false);
    let d=Slot::View(Part::Head,Face::Front,true);
    let body=Slot::View(Part::Body,Face::Front,false);
    let inbox=scope.root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    fs::copy(&color,inbox.join("Color.png")).unwrap();
    fs::copy(&depth,inbox.join("Depth.png")).unwrap();
    let sha=|p:&Path|format!("{:x}",Sha256::digest(fs::read(p).unwrap()));
    let base=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":route.revision,
        "expectedSourceSha256s":view.source,"views":[
            {"slot":c.key(),"fileName":"Color.png","expectedSha256":sha(&color)},
            {"slot":d.key(),"fileName":"Depth.png","expectedSha256":sha(&depth)}]});
    let first=call(&scope,"guided_view_batch_stage",base,None);
    let prior=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    let new_depth=inbox.join("Refined.png");
    image::RgbaImage::from_fn(32,32,|x,y|{let v=(38+3*x+2*y) as u8;image::Rgba([v,v,v,255])}).save(&new_depth).unwrap();
    let req=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":first["revision"],
        "expectedSourceSha256s":view.source,"idempotencyKey":"paired-depth-batch-revision","views":[
            {"slot":body.key(),"fileName":"Color.png","expectedSha256":sha(&color)},
            {"slot":d.key(),"expectedCurrentVersion":0,"expectedCurrentSha256":sha(&depth),
              "expectedColorVersion":0,"expectedColorSha256":sha(&color),"fileName":"Refined.png",
              "expectedSha256":sha(&new_depth),"correctionNote":"  Уточнить линию плеч.  "}
        ]});
    let before=hashes(&scope.root);
    let mut wrong=req.clone();wrong["views"][1]["expectedColorVersion"]=json!(1);
    call(&scope,"guided_view_batch_stage",wrong,Some("paired Color"));
    assert_eq!(hashes(&scope.root),before);
    let mut wrong=req.clone();wrong["views"][0]["correctionNote"]=json!("Not a Depth revision");
    call(&scope,"guided_view_batch_stage",wrong,Some("pending Depth revision"));
    assert_eq!(hashes(&scope.root),before);
    let mut wrong=req.clone();wrong["views"][1]["correctionNote"]=json!(" ");
    call(&scope,"guided_view_batch_stage",wrong,Some("2000"));
    assert_eq!(hashes(&scope.root),before);
    let result=call(&scope,"guided_view_batch_stage",req.clone(),None);
    assert_eq!(result["reviewApproved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let next=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(next.depth_pair_state(d,None),DepthPairState::Matched);
    assert_eq!(next.depth_revision_note(d,0),None);
    assert_eq!(next.depth_revision_note(d,1),Some("Уточнить линию плеч."));
    let history=call(&scope,"guided_view_history_list",json!({"projectId":scope.id,"characterId":view.card,
        "expectedRevision":result["revision"],"expectedSourceSha256s":view.source,"slot":d.key()}),None);
    assert_eq!(history["currentDepthRevision"]["correctionNote"],"Уточнить линию плеч.");
    assert_eq!(next.get(c),prior.get(c));
    assert_eq!(next.view_history(d).next().unwrap().1,prior.get(d).unwrap());
    fs::remove_dir_all(&inbox).unwrap();
    let after=hashes(&scope.root);
    assert_eq!(call(&scope,"guided_view_batch_stage",req.clone(),None),result);
    let mut different=req;different["views"][1]["correctionNote"]=json!("Other note.");
    call(&scope,"guided_view_batch_stage",different,Some("saved request"));
    assert_eq!(hashes(&scope.root),after);
}

#[test]
fn guided_pending_depth_revision_pins_original_and_color_over_stdio() {
    use crate::production::{empty_view_replay_fixture, Face, Part, Route, Slot, DepthPairState};
    let (_tmp, view, initial, color, depth) = empty_view_replay_fixture();
    let scope=Scope{root:view.root.clone(),id:view.project.clone()};
    let c=Slot::View(Part::Head,Face::Front,false);
    let d=Slot::View(Part::Head,Face::Front,true);
    let inbox=scope.root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    fs::copy(&color,inbox.join("Color.png")).unwrap();
    fs::copy(&depth,inbox.join("Depth.png")).unwrap();
    let sha=|p:&Path|format!("{:x}",Sha256::digest(fs::read(p).unwrap()));
    let exact=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":initial.revision,
        "expectedSourceSha256s":view.source,"idempotencyKey":"paired-views-once","views":[
        {"slot":c.key(),"fileName":"Color.png","expectedSha256":sha(&color)},
        {"slot":d.key(),"fileName":"Depth.png","expectedSha256":sha(&depth)}]});
    let saved=call(&scope,"guided_view_batch_stage",exact.clone(),None);
    assert_eq!(saved["revision"],initial.revision+1);
    let route=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(route.depth_pair_state(d,None),DepthPairState::Matched);

    let fresh=inbox.join("New-depth.png");
    image::RgbaImage::from_fn(32,32,|x,y|{let v=(34+4*x+y) as u8; image::Rgba([v,v,v,255])}).save(&fresh).unwrap();
    let pins=json!({"projectId":scope.id,"characterId":view.card,"expectedRevision":route.revision,
        "expectedSourceSha256s":view.source,"slot":d.key(),"expectedCurrentVersion":0,
        "expectedCurrentSha256":sha(&depth),"expectedColorVersion":0,"expectedColorSha256":sha(&color),
        "fileName":"New-depth.png","expectedSha256":sha(&fresh),"note":"  Исправить границу волос.  "});
    let before=hashes(&scope.root);
    let mut invalid=pins.clone();invalid["note"]=json!("\u{0001}");
    call(&scope,"guided_depth_view_revise",invalid,Some("printable"));
    assert_eq!(hashes(&scope.root),before);
    let mut wrong=pins.clone();wrong["expectedColorVersion"]=json!(1);
    call(&scope,"guided_depth_view_revise",wrong,Some("Color version"));
    assert_eq!(hashes(&scope.root),before);
    let mut wrong=pins.clone();wrong["expectedCurrentSha256"]=json!("0".repeat(64));
    call(&scope,"guided_depth_view_revise",wrong,Some("Depth version"));
    assert_eq!(hashes(&scope.root),before);
    let out=call(&scope,"guided_depth_view_revise",pins.clone(),None);
    assert_eq!(out["version"],1);
    assert_eq!(out["noteRetained"],true);
    assert_eq!(out["stageAdvanced"],false);
    let next=Route::read_owned_review_route(&scope.root,&view.card).unwrap();
    assert_eq!(next.completed,route.completed);
    assert_eq!(next.depth_revision_note(d,0),None);
    assert_eq!(next.depth_revision_note(d,1),Some("Исправить границу волос."));
    let history=call(&scope,"guided_view_history_list",json!({"projectId":scope.id,"characterId":view.card,
        "expectedRevision":next.revision,"expectedSourceSha256s":view.source,"slot":d.key()}),None);
    let current=&history["currentDepthRevision"];
    assert_eq!(current["version"],1);
    assert_eq!(current["imageSha256"],sha(&fresh));
    assert_eq!(current["correctionNote"],"Исправить границу волос.");
    let rows=history["versions"].as_array().unwrap();
    assert_eq!(rows.len(),1,"{history}");
    assert_eq!(rows[0]["version"],0);
    assert!(rows[0]["correctionNote"].is_null());
    assert_eq!(next.get(c),route.get(c));
    assert_eq!(next.depth_pair_state(d,None),DepthPairState::Matched);
    assert_eq!(next.get(d).unwrap().sha256,sha(&fresh));
    let folder=scope.root.join("characters").join(&view.card);
    assert_eq!(fs::read(route.get(d).unwrap().path(&folder)).unwrap(),fs::read(depth).unwrap());
    let frozen=hashes(&scope.root);
    call(&scope,"guided_depth_view_revise",pins.clone(),Some("revision"));
    assert_eq!(hashes(&scope.root),frozen);

    // A second correction preserves the first note as history. Restoring
    // those bytes creates a separate pending version, not a duplicate note.
    let second = inbox.join("Second-depth.png");
    image::RgbaImage::from_fn(32,32,|x,y|{let v=(43+x+4*y) as u8; image::Rgba([v,v,v,255])})
        .save(&second).unwrap();
    let mut second_pins=pins.clone();
    second_pins["expectedRevision"]=json!(next.revision);
    second_pins["expectedCurrentVersion"]=json!(1);
    second_pins["expectedCurrentSha256"]=json!(sha(&fresh));
    second_pins["fileName"]=json!("Second-depth.png");
    second_pins["expectedSha256"]=json!(sha(&second));
    second_pins["note"]=json!("Уточнить силуэт.");
    let second_out=call(&scope,"guided_depth_view_revise",second_pins,None);
    assert_eq!(second_out["version"],2);
    let list=|revision|call(&scope,"guided_view_history_list",json!({"projectId":scope.id,
        "characterId":view.card,"expectedRevision":revision,"expectedSourceSha256s":view.source,
        "slot":d.key()}),None);
    let old_and_new=list(second_out["revision"].as_u64().unwrap());
    assert_eq!(old_and_new["currentDepthRevision"]["imageSha256"],sha(&second));
    assert_eq!(old_and_new["currentDepthRevision"]["correctionNote"],"Уточнить силуэт.");
    assert_eq!(old_and_new["versions"][0]["version"],1);
    assert_eq!(old_and_new["versions"][0]["correctionNote"],"Исправить границу волос.");
    assert_eq!(old_and_new["versions"][0]["restorable"],true);
    let restored=call(&scope,"guided_view_history_restore",json!({"projectId":scope.id,
        "characterId":view.card,"expectedRevision":second_out["revision"],
        "expectedSourceSha256s":view.source,"slot":d.key(),"version":1,
        "expectedSha256":sha(&fresh),"expectedColorVersion":0,"expectedColorSha256":sha(&color)}),None);
    assert_eq!(restored["version"],3);
    assert_eq!(restored["imageSha256"],sha(&fresh));
    assert_eq!(restored["reviewApproved"],false);
    assert_eq!(restored["stageAdvanced"],false);
    let after_restore=list(restored["revision"].as_u64().unwrap());
    assert!(after_restore.get("currentDepthRevision").is_none());
    assert_eq!(after_restore["versions"][0]["correctionNote"],"Уточнить силуэт.");
    assert_eq!(after_restore["versions"][1]["correctionNote"],"Исправить границу волос.");
    assert_eq!(after_restore["currentPairedColor"],history["currentPairedColor"]);
    let next=Route::read_owned_review_route(&scope.root,&view.card).unwrap();

    // A native Color replacement leaves this Depth's original lineage stale.
    // Updated request pins cannot retroactively reassign it to a different Color.
    let replaced_color=inbox.join("Color-new.png");
    image::RgbaImage::from_pixel(32,32,image::Rgba([173,91,35,255])).save(&replaced_color).unwrap();
    let changed=next.ingest(&folder,c,&replaced_color).unwrap();
    assert_ne!(changed.depth_pair_state(d,None),DepthPairState::Matched);
    let mut stale=pins;
    stale["expectedRevision"]=json!(changed.revision);
    stale["expectedCurrentVersion"]=json!(3);
    stale["expectedCurrentSha256"]=json!(sha(&fresh));
    stale["expectedColorVersion"]=json!(1);
    stale["expectedColorSha256"]=json!(sha(&replaced_color));
    let snapshot=hashes(&scope.root);
    call(&scope,"guided_depth_view_revise",stale,Some("not paired"));
    assert_eq!(hashes(&scope.root),snapshot);
}
