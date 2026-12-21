use super::*;
use crate::production::{self as p, Face, Route, Slot as OutputSlot};

const STAGE_RETURN: &str = "guided_texture_return_stage";

fn stage_ready() -> (tempfile::TempDir, Scope, String, Route) {
    let (temp, mut view, route) = p::texture_handoff_fixture();
    let scope = Scope {
        root: view.root.clone(),
        id: view.project.clone(),
    };
    let card = view.card.clone();
    let context = call(&scope, "guided_workflow_get", json!({"id":card}), None);
    assert!(context.get("textureReturnStaging").is_none());
    let early = args(&scope, &card, &route, "head", "absent.glb", b"no input");
    call(
        &scope,
        STAGE_RETURN,
        early,
        Some("active Assembly and head fit"),
    );

    let route = approve_texture_packages(&mut view, route);
    (temp, scope, card, route)
}

fn approve_texture_packages(view: &mut p::ViewPromptScope, mut route: Route) -> Route {
    view.revision = route.revision;
    let partition = route.group_run().unwrap().manifest.sha256.clone();
    let groups: Vec<_> = route
        .group_run()
        .unwrap()
        .groups
        .iter()
        .map(|g| g.id.clone())
        .collect();
    for (i, group) in groups.into_iter().enumerate() {
        view.texture_group = Some(group);
        for face in [Face::Front, Face::Back] {
            let slot = OutputSlot::Texture(i as u8, face);
            if let Some((version, image)) = route.pending_texture(slot) {
                route = view
                    .accept_texture_version(slot, version, &image.sha256, &partition)
                    .unwrap();
                view.revision = route.revision;
            }
        }
        drop(
            view.prepare_texture_group_package(i as u8, &partition, None)
                .unwrap(),
        );
    }
    let route = view.continue_after_texture_packages().unwrap();
    assert_eq!(route.completed, 9);
    route
}

fn args(scope: &Scope, card: &str, route: &Route, group: &str, name: &str, bytes: &[u8]) -> J {
    json!({
        "projectId":scope.id,"characterId":card,"expectedRevision":route.revision,
        "expectedPartitionSha256":route.group_run().unwrap().manifest.sha256,
        "group":group,"relativePath":format!("production-model-inbox/{name}"),
        "expectedSha256":format!("{:x}",Sha256::digest(bytes)),
    })
}

fn inbox(scope: &Scope, name: &str, bytes: &[u8]) {
    let folder = scope.root.join("production-model-inbox");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(name), bytes).unwrap();
}

fn staging(scope: &Scope, card: &str) -> J {
    call(scope, "guided_workflow_get", json!({"id":card}), None)["textureReturnStaging"].clone()
}

fn states(value: &J) -> J {
    value["groups"].clone()
}

fn edit_glb(bytes: &[u8], edit: impl FnOnce(&mut J)) -> Vec<u8> {
    let mut glb = gltf::binary::Glb::from_slice(bytes).unwrap();
    let mut description: J = serde_json::from_slice(&glb.json).unwrap();
    edit(&mut description);
    glb.json = serde_json::to_vec(&description).unwrap().into();
    glb.to_vec().unwrap()
}

#[test]
fn scoped_texture_return_checks_current_receipts_and_closed_input_over_stdio() {
    let (_temp, scope, card, route) = stage_ready();
    let dir = scope.root.join("characters").join(&card);
    let glb = p::textured_triangle([80, 22, 61]);
    let request = args(&scope, &card, &route, "head", "not-in-response.glb", &glb);
    inbox(&scope, "not-in-response.glb", &glb);
    let naked = crate::assets_catalog::tests::triangle(1.0);
    inbox(&scope, "naked.glb", &naked);
    let unused = edit_glb(&glb, |doc| {
        doc["meshes"][0]["primitives"][0]
            .as_object_mut()
            .unwrap()
            .remove("material");
    });
    inbox(&scope, "unused.glb", &unused);
    let external = edit_glb(&glb, |doc| {
        doc["images"][0] = json!({"uri":"https://example.invalid/external.png"});
    });
    inbox(&scope, "external.glb", &external);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        scope.root.join(request["relativePath"].as_str().unwrap()),
        scope.root.join("production-model-inbox/link.glb"),
    )
    .unwrap();

    let stable = hashes(&scope.root);
    let discovery = staging(&scope, &card);
    assert_eq!(
        discovery,
        json!({
            "tool":STAGE_RETURN,"batchTool":"guided_texture_return_batch_stage","revision":route.revision,
            "partitionSha256":request["expectedPartitionSha256"],"byteVerification":"notChecked",
            "groups":[{"group":"head","status":"empty"},{"group":"upper_body","status":"empty"},
                      {"group":"lower_body","status":"empty"}]
        })
    );
    let tools = rpc(&scope, "tools/list", json!({}));
    let tool = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == STAGE_RETURN)
        .unwrap();
    assert_eq!(
        tool["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false})
    );
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["required"].as_array().unwrap().len(), 7);

    for (key, value, message) in [
        (
            "projectId",
            json!("project-Other"),
            "does not match this session",
        ),
        (
            "characterId",
            json!("character-ZZZ999"),
            "Character not found",
        ),
        (
            "expectedRevision",
            json!(route.revision - 1),
            "production revision changed",
        ),
        (
            "expectedPartitionSha256",
            json!("5".repeat(64)),
            "texture partition changed",
        ),
        (
            "group",
            json!("missing"),
            "exact group in the active texture partition",
        ),
        ("group", json!("1"), "exact group key"),
        (
            "expectedSha256",
            json!("0".repeat(64)),
            "SHA-256 or size does not match",
        ),
        (
            "relativePath",
            json!("production-model-inbox/missing.glb"),
            "missing or is not a regular",
        ),
        (
            "relativePath",
            json!("/never/expose/model.glb"),
            "Use a relative path",
        ),
        (
            "relativePath",
            json!("production-model-inbox/../other.glb"),
            "Use a relative path",
        ),
        (
            "relativePath",
            json!("production-model-inbox/file.fbx"),
            "self-contained GLB",
        ),
        ("slotIndex", json!(0), "Unknown argument: slotIndex"),
    ] {
        let mut wrong = request.clone();
        wrong[key] = value;
        call(&scope, STAGE_RETURN, wrong, Some(message));
    }
    #[cfg(unix)]
    call(
        &scope,
        STAGE_RETURN,
        args(&scope, &card, &route, "head", "link.glb", &glb),
        Some("missing or is not a regular"),
    );
    for (name, bytes, message) in [
        ("naked.glb", &naked, "embedded Base Color"),
        ("unused.glb", &unused, "embedded Base Color"),
        ("external.glb", &external, "readable self-contained GLB"),
    ] {
        call(
            &scope,
            STAGE_RETURN,
            args(&scope, &card, &route, "head", name, bytes),
            Some(message),
        );
    }
    assert_eq!(hashes(&scope.root), stable);
    assert_eq!(Route::open(&dir).unwrap(), route);

    let run = route.group_run().unwrap();
    for (artifact, label) in [
        (&run.manifest, "component partition"),
        (&run.groups[0].model, "group FBX"),
    ] {
        let path = artifact.path(&dir);
        let bytes = fs::read(&path).unwrap();
        let mut changed = bytes.clone();
        changed[0] ^= 1;
        fs::write(&path, changed).unwrap();
        let changed = hashes(&scope.root);
        call(
            &scope,
            STAGE_RETURN,
            request.clone(),
            Some(&format!("{label} failed its SHA-256 check")),
        );
        assert_eq!(hashes(&scope.root), changed);
        fs::write(&path, bytes).unwrap();
    }
    assert_eq!(hashes(&scope.root), stable);
    // A digest-verified but internally inconsistent manifest is also refused.
    let mut bad: J = serde_json::from_slice(&fs::read(run.manifest.path(&dir)).unwrap()).unwrap();
    bad["groups"][0]["modelHash"] = json!(run.groups[1].model.sha256);
    let bytes = serde_json::to_vec(&bad).unwrap();
    let sha = format!("{:x}", Sha256::digest(&bytes));
    let production = dir.join(p::INDEX);
    let original = fs::read(&production).unwrap();
    let mut edited: J = serde_json::from_slice(&original).unwrap();
    let receipt = &mut edited["groups"]["runs"][0]["manifest"];
    receipt["sha256"] = json!(sha);
    receipt["bytes"] = json!(bytes.len());
    for approval in edited["texture_approvals"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        approval["partition"] = json!(sha);
    }
    let stored = dir.join(p::FILES).join(format!("{sha}.json"));
    fs::write(&stored, bytes).unwrap();
    fs::write(&production, serde_json::to_vec(&edited).unwrap()).unwrap();
    let forged = hashes(&scope.root);
    let mut wrong = request;
    wrong["expectedPartitionSha256"] = json!(sha);
    call(
        &scope,
        STAGE_RETURN,
        wrong,
        Some("Saved component group does not match its partition"),
    );
    assert_eq!(hashes(&scope.root), forged);
    fs::write(&production, original).unwrap();
    fs::remove_file(stored).unwrap();
    assert_eq!(hashes(&scope.root), stable);
}

#[test]
fn scoped_texture_return_stages_pending_and_preserves_manual_review_through_backup() {
    let (_temp, scope, card, route) = stage_ready();
    let dir = scope.root.join("characters").join(&card);
    let head = p::textured_triangle([187, 19, 53]);
    let upper = p::textured_triangle([42, 93, 162]);
    let lower = p::textured_triangle([91, 208, 51]);
    for (name, glb) in [
        ("head.glb", &head),
        ("upper.glb", &upper),
        ("lower.glb", &lower),
    ] {
        inbox(&scope, name, glb);
    }
    let request = args(&scope, &card, &route, "head", "head.glb", &head);
    let result = call(&scope, STAGE_RETURN, request.clone(), None);
    assert_eq!(
        result,
        json!({
            "projectId":scope.id,"characterId":card,"revision":route.revision + 1,
            "currentStepKey":"receive-materials","group":"head","partitionSha256":request["expectedPartitionSha256"],
            "status":"pending","artifact":{"sha256":request["expectedSha256"],"bytes":head.len(),"format":"glb","triangles":1},
            "byteVerification":"sha256Matched","reviewApproved":false,"stageAdvanced":false,"geometryMatchVerified":false,
        })
    );
    assert_eq!(
        states(&staging(&scope, &card)),
        json!([
            {"group":"head","status":"pending"},{"group":"upper_body","status":"empty"},
            {"group":"lower_body","status":"empty"}
        ])
    );
    let pending = Route::open(&dir).unwrap();
    assert_eq!(pending.completed, 9);
    assert!(pending.assembly().is_none());
    assert!(pending.get(OutputSlot::Return(1)).is_none());
    assert!(pending.get(OutputSlot::Return(2)).is_none());
    assert!(!pending.return_accepted(OutputSlot::Return(0)));
    let model = pending.get(OutputSlot::Return(0)).unwrap();
    assert_eq!(fs::read(model.path(&dir)).unwrap(), head);
    let stable = hashes(&scope.root);
    call(
        &scope,
        STAGE_RETURN,
        request,
        Some("production revision changed"),
    );
    call(
        &scope,
        STAGE_RETURN,
        args(&scope, &card, &pending, "head", "head.glb", &head),
        Some("already has a current texture return"),
    );
    assert_eq!(hashes(&scope.root), stable);

    let refs = characters::Catalog::open(&scope.root)
        .unwrap()
        .get(&card)
        .unwrap()
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect::<Vec<_>>();
    let review = pending.return_review(OutputSlot::Return(0)).unwrap();
    let scene = p::preview_texture_return(&scope.root, &scope.id, &card, &refs, &review).unwrap();
    assert_eq!(scene.bytes.as_slice(), head.as_slice());
    let accepted = p::accept_texture_return(&scope.root, &scope.id, &card, &refs, &review).unwrap();
    assert!(accepted.return_accepted(OutputSlot::Return(0)));
    assert_eq!(accepted.completed, 9);
    let stable = hashes(&scope.root);
    call(
        &scope,
        STAGE_RETURN,
        args(&scope, &card, &accepted, "head", "upper.glb", &upper),
        Some("already has a current texture return"),
    );
    assert_eq!(hashes(&scope.root), stable);

    let upper_request = args(&scope, &card, &accepted, "upper_body", "upper.glb", &upper);
    call(&scope, STAGE_RETURN, upper_request, None);
    let pending = Route::open(&dir).unwrap();
    let review = pending.return_review(OutputSlot::Return(1)).unwrap();
    let rejected = p::reject_texture_return(&scope.root, &scope.id, &card, &refs, &review).unwrap();
    assert!(rejected.get(OutputSlot::Return(1)).is_none());
    assert!(rejected.rejected_return(OutputSlot::Return(1)).is_some());
    // The ordinary native file-picker route remains available without MCP.
    let before_backup = rejected
        .ingest(
            &dir,
            OutputSlot::Return(2),
            &scope.root.join("production-model-inbox/lower.glb"),
        )
        .unwrap();
    let lower_sha = before_backup
        .get(OutputSlot::Return(2))
        .unwrap()
        .sha256
        .clone();
    assert_eq!(
        states(&staging(&scope, &card)),
        json!([
            {"group":"head","status":"accepted"},{"group":"upper_body","status":"rejected"},
            {"group":"lower_body","status":"pending"}
        ])
    );
    assert!(dir.join("texture-handoffs").is_dir());

    let sibling = tempfile::tempdir().unwrap();
    let lib = projects::Library::at(sibling.path().join("restored app"));
    let project = projects::Project::open(&scope.root).unwrap();
    let snap = lib.backup(&project, None).unwrap();
    let restored = lib.restore(&snap).unwrap();
    let copy = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(scope.id, copy.id);
    let copy_dir = copy.root.join("characters").join(&card);
    assert!(!copy_dir.join("texture-handoffs").exists());
    assert!(!copy.root.join("production-model-inbox").exists());
    assert_eq!(Route::open(&copy_dir).unwrap(), before_backup);
    let original = hashes(&scope.root);
    let replacement = p::textured_triangle([15, 61, 199]);
    inbox(&copy, "new-upper.glb", &replacement);
    let old = args(
        &scope,
        &card,
        &before_backup,
        "upper_body",
        "new-upper.glb",
        &replacement,
    );
    call(
        &copy,
        STAGE_RETURN,
        old,
        Some("does not match this session"),
    );
    let new = args(
        &copy,
        &card,
        &before_backup,
        "upper_body",
        "new-upper.glb",
        &replacement,
    );
    let staged = call(&copy, STAGE_RETURN, new, None);
    assert_eq!(staged["revision"], before_backup.revision + 1);
    assert_eq!(staged["status"], "pending");
    assert_eq!(hashes(&scope.root), original);
    let after = Route::open(&copy_dir).unwrap();
    assert_eq!(after.completed, 9);
    assert!(after.return_accepted(OutputSlot::Return(0)));
    assert_eq!(after.get(OutputSlot::Return(2)).unwrap().sha256, lower_sha);
    assert!(!after.return_accepted(OutputSlot::Return(2)));
    assert!(!after.return_accepted(OutputSlot::Return(1)));
    assert_eq!(after.return_history(OutputSlot::Return(1)).count(), 1);
    assert_eq!(
        fs::read(after.get(OutputSlot::Return(1)).unwrap().path(&copy_dir)).unwrap(),
        replacement
    );
    assert!(after.assembly().is_none());
    assert!(!copy_dir.join("texture-handoffs").exists());
}

#[test]
#[ignore = "requires the local Blender 5.3 CLI to generate native partition receipts"]
fn scoped_texture_return_uses_real_blender_partition_receipts_over_stdio() {
    let (_temp, mut view, route) = p::texture_handoff_fixture();
    let scope = Scope {
        root: view.root.clone(),
        id: view.project.clone(),
    };
    let card = view.card.clone();
    let dir = scope.root.join("characters").join(&card);
    let scratch = tempfile::tempdir().unwrap();
    let export_root = scratch.path().canonicalize().unwrap();

    // Use the fixture's small independent GLBs, but discard its synthetic
    // partition. The native Blender worker must emit both active receipts.
    let route = route
        .reopen(&dir, 6)
        .unwrap()
        .advance(&dir, &view.source)
        .unwrap()
        .compute_groups(&dir, None)
        .unwrap();
    let exported = route.export_inventory(&dir, &export_root).unwrap();
    let mut assignment: J =
        serde_json::from_slice(&fs::read(exported.join("assignments.json")).unwrap()).unwrap();
    let mut body = 0;
    for row in assignment["assignments"].as_array_mut().unwrap() {
        row["group"] = match row["source"].as_str().unwrap() {
            "head" => json!("head"),
            "body" => {
                body += 1;
                if body == 1 {
                    json!("upper_body")
                } else {
                    json!("lower_body")
                }
            }
            source => panic!("Unexpected native source: {source}"),
        };
    }
    assert!(body >= 2);
    let assignment_file = export_root.join("assignments.json");
    fs::write(&assignment_file, serde_json::to_vec(&assignment).unwrap()).unwrap();
    let mut route = route
        .compute_groups(&dir, Some(&assignment_file))
        .unwrap()
        .advance(&dir, &view.source)
        .unwrap();
    let paint = export_root.join("paint.png");
    image::RgbImage::from_pixel(32, 24, image::Rgb([55, 99, 172]))
        .save(&paint)
        .unwrap();
    for slot in route.stage_slots(8) {
        route = route.ingest(&dir, slot, &paint).unwrap();
    }
    let ready = approve_texture_packages(&mut view, route);
    let run = ready.group_run().unwrap();
    let report: J = serde_json::from_slice(&fs::read(run.manifest.path(&dir)).unwrap()).unwrap();
    assert!(report["sourceHashes"]["head"].is_string());
    assert!(report["sourceHashes"]["body"].is_string());
    let components = call(
        &scope,
        "guided_components_list",
        json!({"projectId":scope.id,"id":card,"expectedRevision":ready.revision}),
        None,
    );
    assert_eq!(components["total"], ready.component_count().unwrap());
    assert_eq!(components["partitionSha256"], run.manifest.sha256);
    let (index, _) = run
        .groups
        .iter()
        .enumerate()
        .find(|(_, g)| g.id == "head")
        .unwrap();
    let textured = p::textured_triangle([215, 41, 76]);
    inbox(&scope, "candidate.glb", &textured);
    let request = args(&scope, &card, &ready, "head", "candidate.glb", &textured);
    let reply = call(&scope, STAGE_RETURN, request.clone(), None);
    assert_eq!(reply["status"], "pending");
    assert_eq!(reply["artifact"]["sha256"], request["expectedSha256"]);
    let reopened = Route::open(&dir).unwrap();
    assert_eq!(reopened.completed, 9);
    assert!(!reopened.return_accepted(OutputSlot::Return(index as u8)));
    assert!(reopened.assembly().is_none());
}

#[test]
fn scoped_texture_return_batch_records_only_exact_pending_groups_together() {
    let (_temp,scope,card,route)=stage_ready();
    let folder=scope.root.join("characters").join(&card);
    let entries=["head","upper_body","lower_body"].iter().enumerate().map(|(i,key)|{
        let data=p::textured_triangle([10+i as u8,20,30]);
        let name=format!("{key}.glb");
        inbox(&scope,&name,&data);
        json!({"group":key,"relativePath":format!("production-model-inbox/{name}"),
            "expectedSha256":format!("{:x}",Sha256::digest(&data))})
    }).collect::<Vec<_>>();
    let tool="guided_texture_return_batch_stage";
    let input=json!({"projectId":scope.id,"characterId":card,"expectedRevision":route.revision,
        "expectedPartitionSha256":route.group_run().unwrap().manifest.sha256,
        "returns":entries,"idempotencyKey":"pending-texture-returns"});
    assert_eq!(staging(&scope,&card)["batchTool"],tool);
    let frozen=hashes(&scope.root);
    let mut bad=input.clone();bad["returns"][2]["expectedSha256"]=json!("0".repeat(64));
    call(&scope,tool,bad,Some("Group lower_body needs the exact"));
    let mut dup=input.clone();dup["returns"][2]["group"]=json!("head");
    call(&scope,tool,dup,Some("at most once"));
    assert_eq!(hashes(&scope.root),frozen);
    let returned=call(&scope,tool,input.clone(),None);
    assert_eq!(returned["status"],"pending");
    assert_eq!(returned["reviewApproved"],false);
    assert_eq!(returned["stageAdvanced"],false);
    let saved=Route::open(&folder).unwrap();
    assert_eq!(saved.completed,route.completed);
    assert_eq!(saved.revision,route.revision+1);
    for i in 0..3 {
        assert_eq!(saved.get(OutputSlot::Return(i)).unwrap().sha256,input["returns"][i as usize]["expectedSha256"].as_str().unwrap());
    }
    assert!(states(&staging(&scope,&card)).as_array().unwrap().iter().all(|g|g["status"]=="pending"));
    fs::remove_dir_all(scope.root.join("production-model-inbox")).unwrap();
    let snapshot=hashes(&scope.root);
    assert_eq!(call(&scope,tool,input.clone(),None),returned);
    let mut conflicting=input.clone();
    conflicting["returns"].as_array_mut().unwrap().reverse();
    call(&scope,tool,conflicting,Some("saved request"));
    let mut no_key=input.clone();
    no_key.as_object_mut().unwrap().remove("idempotencyKey");
    call(&scope,tool,no_key,Some("revision changed"));
    let mut current=input.clone();current["expectedRevision"]=json!(saved.revision);
    call(&scope,tool,current,Some("No replacement"));
    assert_eq!(hashes(&scope.root),snapshot);
    fs::write(saved.get(OutputSlot::Return(2)).unwrap().path(&folder),b"damaged").unwrap();
    let damaged=hashes(&scope.root);
    call(&scope,tool,input,Some("saved texture return"));
    assert_eq!(hashes(&scope.root),damaged);
}
