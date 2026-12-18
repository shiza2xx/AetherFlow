use super::*;
use crate::asset_studio_jobs::{archive, catalog::image_roles::readiness};
use std::borrow::Cow;

fn named_triangle(path: &Path) {
    let raw = readiness::textured_fixture(false);
    let mut glb = gltf::binary::Glb::from_slice(&raw).unwrap();
    let mut doc: Value = serde_json::from_slice(&glb.json).unwrap();
    doc["nodes"][0]["name"] = json!("Mesh · один");
    glb.json = Cow::Owned(serde_json::to_vec(&doc).unwrap());
    fs::write(path, glb.to_vec().unwrap()).unwrap();
}

fn accept_source(project: &projects::Project, draft: &Draft, glb: &Path) -> Draft {
    let (root, pid) = (&project.root, project.info.id.as_str());
    photo_export::export(root, pid, draft).unwrap();
    let shown = rows(root, pid, draft).unwrap().remove(0).binding.unwrap();
    let (pending, added) = import(root, pid, draft, &shown, glb).unwrap();
    assert!(added);
    let row = rows(root, pid, &pending).unwrap().remove(0);
    assert!(row.workbench.is_none());
    assert!(!row.review.as_ref().unwrap().is_correction());
    review_pending(root, pid, &pending, &row.review.unwrap(), Decision::Accept).unwrap()
}

fn key(root: &Path, pid: &str, draft: &Draft) -> Key {
    rows(root, pid, draft).unwrap().remove(0).workbench.unwrap()
}

#[test]
fn module_workbench_exact_current_approved_model_and_epoch_only() {
    let temp = tempfile::tempdir().unwrap();
    let (project, geometry, glb) = readiness::module_fixture(temp.path());
    named_triangle(&glb);
    let (root, pid) = (&project.root, project.info.id.as_str());
    assert!(
        rows(root, pid, &geometry)
            .unwrap()
            .remove(0)
            .workbench
            .is_none()
    );
    let approved = accept_source(&project, &geometry, &glb);
    let selected = key(root, pid, &approved);
    let before = fs::read(root.join(INDEX)).unwrap();
    let view = inspect(root, pid, &approved, &selected).unwrap();
    assert_eq!(
        view.targets,
        [ModuleWorkTarget {
            node: 0,
            name: "Mesh · один".into()
        }]
    );
    assert_eq!(view.module_name, "North wall");
    assert!(inspect(root, pid, &geometry, &selected).is_err());
    assert!(inspect(root, "other-project", &approved, &selected).is_err());
    let mut wrong = selected.clone();
    wrong.item = Uuid::new_v4();
    assert!(inspect(root, pid, &approved, &wrong).is_err());
    assert!(view.select(root).is_err());
    assert!(
        view.create(
            &ModuleWorkTarget {
                node: 1,
                name: "Mesh · один".into()
            },
            "exact",
            ModuleWorkDestination::choose(root, temp.path()).unwrap(),
            || panic!("wrong mesh cannot reach admission")
        )
        .is_err()
    );
    assert_eq!(before, fs::read(root.join(INDEX)).unwrap());

    let admitted = archive::prepare(root, pid, &approved).unwrap();
    archive::confirm(&admitted, || Ok(())).unwrap();
    assert!(inspect(root, pid, &approved, &selected).is_err());
    let archived = archive::list(root, pid).unwrap();
    let restored = archive::restore(&archived, &approved.id, || Ok(()))
        .unwrap()
        .active
        .remove(0);
    assert_ne!(approved, restored);
    assert!(view.reads().is_err());
    let fresh = inspect(root, pid, &restored, &selected).unwrap();
    assert_eq!(fresh.targets, view.targets);
    assert_ne!(fresh.binding.generation, view.binding.generation);
    assert_ne!(fresh.binding.revision, view.binding.revision);
    let parent = selected.parent(&restored).unwrap();
    assert_eq!(
        fs::read(root.join(parent.path(&restored.id))).unwrap(),
        fs::read(glb).unwrap()
    );
}

#[test]
fn module_workbench_correction_receipt_is_sparse_and_fenced_to_exact_parent_and_child() {
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, glb) = readiness::module_fixture(temp.path());
    named_triangle(&glb);
    let (root, pid) = (&project.root, project.info.id.as_str());
    let draft = accept_source(&project, &draft, &glb);
    let key = key(root, pid, &draft);
    let base = key.parent(&draft).unwrap();
    assert!(
        serde_json::to_value(base)
            .unwrap()
            .get("correction")
            .is_none()
    );
    let mut staged = base.clone();
    staged.id = Uuid::new_v4();
    staged.sha256 = "9".repeat(64);
    staged.status = Status::Pending;
    staged.active = false;
    staged.review = None;
    // Schema/ownership test only. The ignored test below uses actual Blender
    // evidence; no synthesized evidence enters a live project in this test.
    let proof = ModulePositionProof {
        target: ModuleWorkTarget {
            node: 0,
            name: "Mesh · один".into(),
        },
        changed_vertices: 1,
        total_vertices: 3,
        working_sha256: "1".repeat(64),
        baseline_sha256: "2".repeat(64),
        position_patch_sha256: "3".repeat(64),
        positions_sha256: "4".repeat(64),
        source_scene_sha256: "5".repeat(64),
        audit_sha256: "6".repeat(64),
        reopen_sha256: "7".repeat(64),
    };
    staged.correction =
        Some(Receipt::new(&draft, &staged, &key, proof, "Move one position".into()).unwrap());
    let records = Records(vec![base.clone(), staged.clone()]);
    assert!(records.valid(&draft.id, &draft.workflow_id, 0));
    assert!(records.valid(&draft.id, &draft.workflow_id, 2));
    assert!(!records.valid("foreign-job", &draft.workflow_id, 2));
    assert!(!Records(vec![staged.clone(), base.clone()]).valid(&draft.id, &draft.workflow_id, 2));
    let mut changed = staged.clone();
    changed.correction.as_mut().unwrap().note = "Different edit".into();
    assert!(!Records(vec![base.clone(), changed]).valid(&draft.id, &draft.workflow_id, 2));
    let mut future = staged.clone();
    let mut receipt = future.correction.take().unwrap();
    receipt.origin_generation = 4;
    receipt.sha256 = receipt
        .seal(&draft.id, &draft.workflow_id, &future)
        .unwrap();
    future.correction = Some(receipt);
    assert!(!Records(vec![base.clone(), future]).valid(&draft.id, &draft.workflow_id, 2));
    let mut wrong_parent = base.clone();
    wrong_parent.id = Uuid::new_v4();
    assert!(!Records(vec![wrong_parent, staged]).valid(&draft.id, &draft.workflow_id, 2));
}

#[test]
#[ignore = "requires stock Blender 5.3 and an explicit synthetic exact four-texture GLB fixture"]
fn module_workbench_stock_blender_position_edit_lifecycle_and_portable_review() {
    let origin =
        PathBuf::from(std::env::var_os("AETHERFLOW_QA_MODULE_GLB").expect("synthetic GLB fixture"));
    let blender =
        PathBuf::from(std::env::var_os("AETHERFLOW_BLENDER").expect("stock Blender binary"));
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, _) = readiness::module_fixture(temp.path());
    let (root, pid) = (&project.root, project.info.id.as_str());
    let approved = accept_source(&project, &draft, &origin);
    let selected = key(root, pid, &approved);
    let scope = inspect(root, pid, &approved, &selected).unwrap();
    let target = scope
        .targets
        .iter()
        .find(|row| row.name == "Карниз · запад")
        .unwrap();
    let original = fs::read(&origin).unwrap();
    let copy_home = temp.path().join("outside");
    fs::create_dir(&copy_home).unwrap();
    let before = fs::read(root.join(INDEX)).unwrap();
    let working = scope
        .create(
            target,
            "Move one vertex, not the other cornice",
            ModuleWorkDestination::choose(root, &copy_home).unwrap(),
            || Ok(()),
        )
        .unwrap();
    assert!(working.can_open());
    let request = scope
        .check_editor(&working)
        .unwrap()
        .test_handoff()
        .unwrap();
    assert_eq!(request.directory, working.directory);
    assert_eq!(
        request.args,
        [
            "--disable-autoexec".into(),
            "--threads".into(),
            "1".into(),
            working.directory.join("working.blend").into_os_string(),
        ]
    );
    assert_eq!(before, fs::read(root.join(INDEX)).unwrap());
    assert!(
        scope
            .submit(&working, || panic!("unchanged working copy"))
            .is_err()
    );
    assert!(!scope.select(&working.directory).unwrap().can_open());

    let script = temp.path().join("position-only.py");
    fs::write(
        &script,
        r#"
import bpy, sys
name, path = sys.argv[sys.argv.index('--') + 1:]
mesh = bpy.data.objects[name].data
mesh.vertices[0].co[0] += .125
mesh.update()
bpy.context.preferences.filepaths.save_version = 1
bpy.ops.wm.save_as_mainfile(filepath=path)
"#,
    )
    .unwrap();
    let path = working.directory.join("working.blend");
    let output = std::process::Command::new(blender)
        .args([
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--threads",
            "1",
        ])
        .arg(&path)
        .args(["--python-exit-code", "2", "--python"])
        .arg(script)
        .args(["--", &target.name])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(scope.check_editor(&working).is_err());
    assert!(
        scope
            .submit(&working, || Err("Synthetic late refusal".into()))
            .is_err()
    );
    assert_eq!(before, fs::read(root.join(INDEX)).unwrap());
    assert_eq!(
        approved
            .module_returns
            .backup_files(root, &approved.id)
            .unwrap()
            .len(),
        1
    );
    let copy = scope.select(&working.directory).unwrap();
    let pending = scope.submit(&copy, || Ok(())).unwrap();
    assert_eq!(pending.stage, Stage::Geometry);
    let parent = &pending.module_returns.0[0];
    let candidate = &pending.module_returns.0[1];
    let proof = candidate.correction.as_ref().unwrap();
    assert_eq!(proof.parent, parent.id);
    assert_eq!(proof.proof.target, *target);
    assert_eq!(proof.proof.changed_vertices, 1);
    assert!(parent.active && parent.status == Status::Accepted);
    assert!(!candidate.active && candidate.status == Status::Pending);
    let raw = fs::read(root.join(candidate.path(&pending.id))).unwrap();
    let a = gltf::binary::Glb::from_slice(&original).unwrap();
    let b = gltf::binary::Glb::from_slice(&raw).unwrap();
    assert!(b.bin.unwrap().starts_with(&a.bin.unwrap()));
    assert_eq!(
        fs::read(root.join(parent.path(&approved.id))).unwrap(),
        original
    );
    assert!(scope.select(&working.directory).is_err());
    let review = rows(root, pid, &pending).unwrap().remove(0).review.unwrap();
    assert!(review.is_correction());
    assert_eq!(
        preview(root, pid, &pending, &review)
            .unwrap()
            .model
            .bytes
            .as_slice(),
        raw.as_slice()
    );

    let prepared = archive::prepare(root, pid, &pending).unwrap();
    archive::confirm(&prepared, || Ok(())).unwrap();
    let archived = archive::list(root, pid).unwrap();
    let restored = archive::restore(&archived, &pending.id, || Ok(()))
        .unwrap()
        .active
        .remove(0);
    assert!(review_pending(root, pid, &pending, &review, Decision::Accept).is_err());
    let fresh = rows(root, pid, &restored)
        .unwrap()
        .remove(0)
        .review
        .unwrap();
    assert!(fresh.is_correction());
    assert!(preview(root, pid, &restored, &fresh).is_ok());

    let archives = temp.path().join("archives");
    fs::create_dir(&archives).unwrap();
    let backup = project.backup(&archives).unwrap();
    let portable = projects::Library::at(temp.path().join("restored"))
        .restore(&backup)
        .unwrap();
    let (other, opid) = (&portable.root, portable.info.id.as_str());
    let other_draft = open_drafts(other, opid).unwrap().remove(0);
    let exact = rows(other, opid, &other_draft)
        .unwrap()
        .remove(0)
        .review
        .unwrap();
    assert_eq!(exact, fresh);
    assert_eq!(
        preview(other, opid, &other_draft, &exact)
            .unwrap()
            .model
            .bytes
            .as_slice(),
        raw.as_slice()
    );
    let rejected = review_pending(other, opid, &other_draft, &exact, Decision::Reject).unwrap();
    assert!(rejected.module_returns.0[0].active);
    assert_eq!(rejected.module_returns.0[1].status, Status::Rejected);
    let accepted = review_pending(root, pid, &restored, &fresh, Decision::Accept).unwrap();
    assert!(!accepted.module_returns.0[0].active);
    assert!(accepted.module_returns.0[1].active);
    assert_eq!(accepted.module_returns.0[0].status, Status::Accepted);
    assert_eq!(
        fs::read(root.join(parent.path(&approved.id))).unwrap(),
        original
    );
    assert_eq!(accepted.stage, Stage::Geometry);
    assert!(scope.select(&working.directory).is_err());
}

#[test]
#[ignore = "requires stock Blender 5.3 to reopen the static Module baseline"]
fn managed_module_begin_verifies_exact_candidate_and_keeps_geometry_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let (project, draft, _) = readiness::module_fixture(temp.path());
    let input = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MODULE_GLB").expect("real Blender Module fixture"));
    let approved = accept_source(&project, &draft, &input);
    let root = &project.root;
    let pid = &project.info.id;
    let selected = key(root, pid, &approved);
    let scope = inspect(root, pid, &approved, &selected).unwrap();
    let target = scope.targets.first().unwrap();
    let before = fs::read(root.join(INDEX)).unwrap();
    let base = json!({
        "projectId":pid,"assetJobId":approved.id,"assetItemId":selected.item,
        "expectedRevision":scope.binding.revision,"artifactId":selected.sha256,
        "expectedCandidateId":selected.parent,"target":target,"note":"Adjust only the selected mesh positions"
    });
    let begin = |args| managed_tool(root,pid,"model_workbench_asset_begin",args);
    for (k,v) in [
        ("expectedCandidateId",json!(Uuid::new_v4())),
        ("expectedRevision",json!(0)),
        ("target",json!({"name":target.name,"node":target.node+1})),
        ("artifactId",json!("0".repeat(64))),
        ("destination",json!(temp.path().join("no-write")))
    ] {
        let mut wrong=base.clone();wrong[k]=v;
        assert!(begin(wrong).is_err(),"{k}");
        assert!(!root.join("asset-module-workbench").exists());
    }
    #[cfg(unix)] {
        let outside=temp.path().join("foreign");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside,root.join("asset-module-workbench")).unwrap();
        assert!(begin(base.clone()).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(),0);
        fs::remove_file(root.join("asset-module-workbench")).unwrap();
    }
    let result=begin(base).unwrap();
    assert_eq!(result["target"],json!(target));
    assert_eq!(result["status"],"editing");
    assert_eq!(result["openedEditor"],false);
    assert_eq!(result["candidateStaged"],false);
    assert_eq!(result["stageAdvanced"],false);
    let dir = root.join(result["packageDirectory"].as_str().unwrap());
    let expected_parent=root.join("asset-module-workbench").join(&approved.id).join(selected.item.to_string());
    assert_eq!(dir.parent(),Some(expected_parent.as_path()));
    assert_eq!(dir.file_name().unwrap().to_str().unwrap(),result["operationId"].as_str().unwrap());
    assert_eq!(fs::read_dir(&dir).unwrap().count(),5);
    let approved_bytes=fs::read(&input).unwrap();
    assert_eq!(fs::read(dir.join("source.glb")).unwrap(),approved_bytes);
    let working=fs::read(dir.join("working.blend")).unwrap();
    assert_eq!(working,fs::read(dir.join("baseline.blend")).unwrap());
    assert_eq!(format!("{:x}", Sha256::digest(&working)),result["workingSha256"]);
    let manifest=fs::read(dir.join("manifest.json")).unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(&manifest)),result["manifestSha256"]);
    let proof:Value=serde_json::from_slice(&fs::read(dir.join("verification.json")).unwrap()).unwrap();
    assert_eq!(proof["blenderReopened"],true);
    assert_eq!(proof["sourceHash"],selected.sha256);
    assert!(scope.select(&dir).is_err(),"outside picker cannot acquire a managed package");
    assert_eq!(fs::read(root.join(INDEX)).unwrap(),before);
    let again=inspect(root,pid,&approved,&selected).unwrap();
    assert_eq!(again.binding.parent,selected.parent);
}

fn managed_tool(root:&Path,pid:&str,tool:&str,args:Value)->R<Value>{
    if let Some(bin) = std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY") {
        use std::{process::{Command, Stdio},io::Write};
        let mut child = Command::new(bin).arg("--project-mcp").arg(root)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|e|e.to_string())?;
        let mut writer = child.stdin.take().unwrap();
        for frame in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":args}}),
        ] { writeln!(writer,"{frame}").map_err(|e|e.to_string())?; }
        drop(writer);
        let out=child.wait_with_output().map_err(|e|e.to_string())?;
        assert!(out.status.success());
        let line=out.stdout.split(|c|*c==b'\n').rfind(|v|!v.is_empty()).unwrap();
        let frame: Value=serde_json::from_slice(line).unwrap();
        let body: Value=serde_json::from_str(frame["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        if body["ok"] == true { Ok(body["data"].clone()) }
        else { Err(body["error"]["message"].as_str().unwrap().to_owned()) }
    } else {
        match tool {
            "model_workbench_asset_begin" => begin_managed_mcp(root, pid, serde_json::from_value(args).map_err(|e|e.to_string())?),
            "model_workbench_asset_submit" => submit_managed_mcp(root, pid, serde_json::from_value(args).map_err(|e|e.to_string())?),
            _ => panic!("unexpected managed Module tool")
        }
    }
}

#[test]
#[ignore = "requires stock Blender 5.3 for a real two-node baseline, bad sibling edit and accepted position correction"]
fn managed_module_submit_reacquires_edited_copy_only_as_pending() {
    let temp=tempfile::tempdir().unwrap();
    let input=PathBuf::from(std::env::var_os("AETHERFLOW_QA_MODULE_GLB").unwrap());
    let blender=PathBuf::from(std::env::var_os("AETHERFLOW_BLENDER").unwrap());
    let (project,draft,_)=readiness::module_fixture(temp.path());
    let root=&project.root;
    let pid=&project.info.id;
    let approved=accept_source(&project,&draft,&input);
    let selected=key(root,pid,&approved);
    let scope=inspect(root,pid,&approved,&selected).unwrap();
    assert_eq!(scope.targets.len(),2);
    let target=&scope.targets[0];
    let sibling=&scope.targets[1];
    let opened=managed_tool(root,pid,"model_workbench_asset_begin",json!({
        "projectId":pid,"assetJobId":approved.id,"assetItemId":selected.item,
        "expectedRevision":scope.binding.revision,"artifactId":selected.sha256,
        "expectedCandidateId":selected.parent,"target":target,"note":"Move one vertex on the selected Module console",
    })).unwrap();
    let folder=root.join(opened["packageDirectory"].as_str().unwrap());
    let work=folder.join("working.blend");
    let baseline=fs::read(folder.join("baseline.blend")).unwrap();
    let original=fs::read(&input).unwrap();
    let index=fs::read(root.join(INDEX)).unwrap();
    let submit=|args|managed_tool(root,pid,"model_workbench_asset_submit",args);
    let mut args=opened["submit"]["arguments"].clone();
    args["workingSha256"]=opened["workingSha256"].clone();
    assert!(submit(args.clone()).unwrap_err().contains("unchanged"));
    for (field, wrong) in [
        ("operationId",json!(Uuid::new_v4())),
        ("manifestSha256",json!("0".repeat(64))),
        ("expectedCandidateId",json!(Uuid::new_v4())),
        ("destination",json!("/never/write")),
    ] {
        let mut bad=args.clone();bad[field]=wrong;
        assert!(submit(bad).is_err(),"{field}");
    }
    assert_eq!(fs::read(root.join(INDEX)).unwrap(),index);
    let script=temp.path().join("move-exact-test-vertex.py");
    fs::write(&script,r#"
import bpy, sys
name, out = sys.argv[sys.argv.index('--') + 1:]
mesh = bpy.data.objects[name].data
mesh.vertices[0].co[0] += .125
mesh.update()
bpy.context.preferences.filepaths.save_version = 1
bpy.ops.wm.save_as_mainfile(filepath=out)
"#).unwrap();
    let edit=|name:&str| {
        let out=std::process::Command::new(&blender)
            .args(["--background","--factory-startup","--disable-autoexec","--threads","1"])
            .arg(folder.join("baseline.blend"))
            .args(["--python-exit-code","2","--python"]).arg(&script)
            .args(["--",name]).arg(&work).output().unwrap();
        assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
        format!("{:x}",Sha256::digest(fs::read(&work).unwrap()))
    };
    let wrong=edit(&sibling.name);
    assert!(submit(args.clone()).is_err(),"stale working hash");
    args["workingSha256"]=json!(wrong);
    assert!(submit(args.clone()).is_err(),"unselected object edit");
    assert_eq!(fs::read(root.join(INDEX)).unwrap(),index);
    let good=edit(&target.name);
    args["workingSha256"]=json!(good);
    let result=submit(args.clone()).unwrap();
    assert_eq!(result["status"],"pending-review");
    assert_eq!(result["approved"],false);
    assert_eq!(result["stageAdvanced"],false);
    let stored=open_drafts(root,pid).unwrap().into_iter().find(|d|d.id==approved.id).unwrap();
    assert_eq!(stored.stage,Stage::Geometry);
    let parent=&stored.module_returns.0[0];
    let pending=&stored.module_returns.0[1];
    assert_eq!(result["candidateId"],json!(pending.id));
    assert_eq!(result["parentCandidateId"],json!(parent.id));
    assert!(parent.active && parent.status==Status::Accepted);
    assert!(!pending.active && pending.status==Status::Pending);
    assert_eq!(pending.correction.as_ref().unwrap().proof.changed_vertices,1);
    assert_eq!(fs::read(root.join(parent.path(&approved.id))).unwrap(),original);
    assert_eq!(fs::read(folder.join("baseline.blend")).unwrap(),baseline);
    let index=fs::read(root.join(INDEX)).unwrap();
    assert!(submit(args).is_err(),"cannot file two candidates from a stale operation");
    assert_eq!(fs::read(root.join(INDEX)).unwrap(),index);
}
