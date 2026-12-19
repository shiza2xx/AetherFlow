use super::{
    material_return_tests::{pkg, register, submit},
    texture_handoff_tests::{live, produce, select},
    *,
};
use crate::asset_studio_jobs::Stage;
use shared_sheet::{
    MaterialReviewKey, ReturnStatus, material_review_rows, preview_prop_material,
    review_prop_material,
};

fn first_key(scope: &Scope, job: &str, item: &J, pending: bool) -> MaterialReviewKey {
    let rows = material_review_rows(&scope.root, &scope.id, &live(scope, job)).unwrap();
    let row = rows
        .into_iter()
        .find(|r| json!(r.item_id) == *item)
        .unwrap();
    if pending {
        row.pending.unwrap()
    } else {
        row.accepted.unwrap()
    }
}

fn record(scope: &Scope, job: &str, candidate: &J) -> J {
    job_get(scope, job)["workflow"]["sharedMaterialReturns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == *candidate)
        .unwrap()
        .clone()
}

fn replay_without_blender(scope: &Scope, args: J) -> J {
    if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_some() {
        let raw = rpc_with_worker(
            scope,
            "tools/call",
            json!({"name":"asset_job_return_submit","arguments":args}),
            Some(&scope.root.join("blender-must-not-launch")),
        );
        let payload: J = serde_json::from_str(raw["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(raw["isError"], false, "{payload}");
        payload["data"].clone()
    } else {
        call(scope, "asset_job_return_submit", args, None)
    }
}

#[test]
#[ignore = "requires genuine Blender 5.3 for exact Pending fixture stage, not for human decisions"]
fn exact_material_review_revalidates_assets_then_preserves_human_history_and_backup() {
    use image::{Rgba, RgbaImage};
    let tmp = tempfile::tempdir().unwrap();
    let (project, d, _, color, _) = readiness::three_prop_texture_fixture(tmp.path());
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let d = readiness::finish_shared_geometry(&scope.root, &scope.id, d, &color);
    let job = &d.id;
    let item = |label| {
        job_get(&scope, job)["workflow"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == label)
            .unwrap()["id"]
            .clone()
    };
    let (zinc, ash) = (item("Zinc Lantern"), item("Ash Barrel"));
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let partition = produce(&scope, job, &zinc, &ash, 2.);
    for prop in [&zinc, &ash] {
        select(&scope, job, prop, &partition, Decision::Accept);
    }
    let part = |prop: &J, format| {
        partition["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["itemId"] == *prop && f["format"] == format)
            .unwrap()["path"]
            .as_str()
            .unwrap()
    };
    let glb = fs::read(scope.root.join(part(&zinc, "glb"))).unwrap();
    let ash_glb = fs::read(scope.root.join(part(&ash, "glb"))).unwrap();
    let stage = |prop: &J, bytes: &[u8]| {
        let r = call(
            &scope,
            "asset_job_model_import",
            register(&scope, job, prop, "same-filename.glb", bytes),
            None,
        );
        let artifact = r["source"]["id"].clone();
        let next = call(
            &scope,
            "asset_job_return_submit",
            submit(&scope, job, &artifact, prop),
            None,
        );
        (artifact, next["candidateIds"][0].clone())
    };
    let (src_a, m_a) = stage(&zinc, &glb);
    let (_, m_other) = stage(&ash, &ash_glb);
    let before = job_get(&scope, job);
    let unchanged_other = record(&scope, job, &m_other);
    let key = first_key(&scope, job, &zinc, true);
    let draft = live(&scope, job);
    let expected_path = pkg(
        &scope,
        shared_sheet::MATERIAL_RETURNS_STORE,
        job,
        &zinc,
        &m_a,
    );
    let source_path = pkg(
        &scope,
        shared_sheet::MATERIAL_SOURCES_STORE,
        job,
        &zinc,
        &src_a,
    )
    .join("source.glb");
    let preview_path = expected_path.join("preview.glb");
    let assets = hashes(&scope.root);
    let preview = preview_prop_material(&scope.root, &scope.id, &draft, &key).unwrap();
    assert_eq!(preview.name, "Zinc Lantern");
    assert_eq!(
        preview.scene.bytes.as_slice(),
        fs::read(&preview_path).unwrap()
    );
    assert_eq!(
        preview.front_sha256,
        format!("{:x}", Sha256::digest(fs::read(&color).unwrap()))
    );
    assert!(!preview.front_id.is_nil());
    assert_eq!(hashes(&scope.root), assets);
    let mut wrong = key.clone();
    wrong.id = first_key(&scope, job, &ash, true).id;
    assert!(preview_prop_material(&scope.root, &scope.id, &draft, &wrong).is_err());
    assert!(
        review_prop_material(&scope.root, &scope.id, &draft, &wrong, Decision::Accept).is_err()
    );
    assert!(preview_prop_material(&scope.root, "other-project", &draft, &key).is_err());
    assert_eq!(hashes(&scope.root), assets);

    for path in [
        source_path,
        preview_path.clone(),
        expected_path.join("receipt.json"),
        scope.root.join(part(&zinc, "fbx")),
    ] {
        let original = fs::read(&path).unwrap();
        let mut tampered = original.clone();
        tampered[0] ^= 1;
        fs::write(&path, &tampered).unwrap();
        let snapshot = hashes(&scope.root);
        assert!(
            preview_prop_material(&scope.root, &scope.id, &draft, &key).is_err(),
            "{path:?}"
        );
        for decision in [Decision::Accept, Decision::Reject] {
            assert!(
                review_prop_material(&scope.root, &scope.id, &draft, &key, decision).is_err(),
                "{path:?}"
            );
        }
        assert_eq!(hashes(&scope.root), snapshot);
        fs::write(path, original).unwrap();
    }
    let accepted =
        review_prop_material(&scope.root, &scope.id, &draft, &key, Decision::Accept).unwrap();
    assert_eq!(accepted.stage, Stage::Geometry);
    let now = job_get(&scope, job);
    for keep in [
        "sharedSources",
        "sharedGeometryReturns",
        "items",
        "instances",
        "acceptedCatalogCurrent",
    ] {
        assert_eq!(now["workflow"][keep], before["workflow"][keep]);
    }
    let decision_a = record(&scope, job, &m_a);
    assert_eq!(decision_a["status"], "accepted");
    assert_eq!(decision_a["active"], true);
    assert_eq!(decision_a["review"]["reviewedBy"], "human");
    let retry="model_workbench_asset_preview_retry";
    let status="model_workbench_asset_preview_status";
    let retry_args=json!({"source":{"projectId":scope.id,"assetJobId":job,"assetItemId":zinc,
        "expectedRevision":now["workflow"]["revision"],"artifactId":src_a,
        "expectedCandidateId":m_a,"expectedSourceHash":decision_a["sourceSha256"]},
        "expectedPreviewSha256":decision_a["preview"]["sha256"]});
    let expected_preview=fs::read(&preview_path).unwrap();
    let exact_tree=hashes(&scope.root);
    let preview = call(&scope,status,retry_args.clone(),None);
    assert_eq!(preview["status"],"verifiedSavedPreview");
    assert_eq!(preview["blenderRan"],false);
    assert_eq!(hashes(&scope.root),exact_tree);
    let ready=call(&scope,retry,retry_args.clone(),None);
    assert_eq!(ready["restored"],false);
    assert_eq!(ready["blenderRan"],false);
    let mut damaged=expected_preview.clone();
    damaged[20]^=1;
    fs::write(&preview_path,&damaged).unwrap();
    let err=|args|{
        let raw=rpc(&scope,"tools/call",json!({"name":retry,"arguments":args}));
        assert_eq!(raw["isError"],true,"{raw}");
    };
    err(retry_args.clone());
    let invalid=rpc(&scope,"tools/call",json!({"name":status,"arguments":retry_args.clone()}));
    assert_eq!(invalid["isError"],true,"{invalid}");
    assert_eq!(fs::read(&preview_path).unwrap(),damaged);
    fs::remove_file(&preview_path).unwrap();
    let missing_tree=hashes(&scope.root);
    let preview=call(&scope,status,retry_args.clone(),None);
    assert_eq!(preview["status"],"missingSavedPreview");
    assert_eq!(preview["restored"],false);
    assert_eq!(preview["blenderRan"],false);
    assert_eq!(hashes(&scope.root),missing_tree);
    let mut wrong=retry_args.clone();
    wrong["source"]["expectedCandidateId"]=m_other.clone();err(wrong);
    let mut wrong=retry_args.clone();
    wrong["source"]["expectedRevision"]=json!(0);err(wrong);
    let mut wrong=retry_args.clone();
    wrong["expectedPreviewSha256"]=json!("b".repeat(64));err(wrong);
    assert_eq!(hashes(&scope.root),missing_tree);
    let exact_original=pkg(&scope,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,&src_a).join("source.glb");
    let hidden_source=tmp.path().join("unavailable-original.glb");
    fs::rename(&exact_original,&hidden_source).unwrap();
    let no_source=hashes(&scope.root);
    err(retry_args.clone());
    assert_eq!(hashes(&scope.root),no_source);
    fs::rename(&hidden_source,exact_original).unwrap();
    let receipt=expected_path.join("receipt.json");
    let receipt_bytes=fs::read(&receipt).unwrap();
    let mut corrupt_receipt=receipt_bytes.clone();
    corrupt_receipt[0]^=1;
    fs::write(&receipt,&corrupt_receipt).unwrap();
    let bad_receipt=hashes(&scope.root);
    err(retry_args.clone());
    assert_eq!(hashes(&scope.root),bad_receipt);
    fs::write(&receipt,receipt_bytes).unwrap();
    let restored=call(&scope,retry,retry_args.clone(),None);
    assert_eq!(restored["restored"],true);
    assert_eq!(restored["blenderRan"],true);
    assert_eq!(restored["approvalChanged"],false);
    assert_eq!(restored["candidateCreated"],false);
    assert_eq!(fs::read(&preview_path).unwrap(),expected_preview);
    assert_eq!(hashes(&scope.root),exact_tree);
    assert_eq!(call(&scope,retry,retry_args,None)["blenderRan"],false);
    let edit_tool = "model_workbench_asset_material_context";
    let args = json!({
        "projectId":scope.id,"assetJobId":job,"assetItemId":zinc,
        "expectedRevision":now["workflow"]["revision"],"artifactId":src_a,
        "expectedCandidateId":m_a,"expectedSourceHash":decision_a["sourceSha256"],
    });
    let clone_before = hashes(&scope.root);
    let observed = call(&scope, edit_tool, args.clone(), None);
    assert_eq!(observed["status"],"verified-active-material");
    assert_eq!(observed["source"]["kind"],"original-glb");
    assert_eq!(observed["source"]["sha256"],decision_a["sourceSha256"]);
    assert_eq!(observed["source"]["acceptedCandidateId"],m_a);
    assert_eq!(observed["geometryBaseline"]["sha256"],decision_a["baselineSha256"]);
    assert_eq!(observed["startsBlender"],false);
    assert_eq!(observed["mutatesProject"],false);
    assert!(!observed.to_string().contains(scope.root.to_str().unwrap()));
    for (field, wrong) in [
        ("expectedCandidateId",m_other.clone()),
        ("expectedSourceHash",json!("0".repeat(64))),
        ("expectedRevision",json!(0)),
        ("assetItemId",ash.clone()),
    ] {
        let mut bad = args.clone(); bad[field] = wrong;
        let reply = rpc(&scope, "tools/call",json!({"name":edit_tool,"arguments":bad}));
        assert_eq!(reply["isError"],true,"{field}: {reply}");
    }
    assert_eq!(hashes(&scope.root),clone_before);
    let begin_tool = observed["managedBegin"]["tool"].as_str().unwrap();
    assert_eq!(begin_tool,"model_workbench_asset_material_begin");
    let mut begin = observed["managedBegin"]["arguments"].clone();
    begin["target"] = observed["editTargets"][0].clone();
    begin["note"] = json!("Check one packed shared-prop texture, not geometry");
    let mut wrong = begin.clone();
    wrong["target"]["index"] = json!(99);
    call(&scope, begin_tool, wrong, Some("exact current material"));
    assert!(!scope.root.join("asset-material-workbench").exists());
    let begun = call(&scope,begin_tool,begin,None);
    assert_eq!(begun["status"],"editing");
    assert_eq!(begun["candidateStaged"],false);
    assert_eq!(begun["openedEditor"],false);
    assert_eq!(begun["binding"]["materialCandidateId"],m_a);
    assert_eq!(begun["binding"]["sourceSha256"],decision_a["sourceSha256"]);
    let managed = scope.root.join(begun["packageDirectory"].as_str().unwrap());
    assert_eq!(fs::read(managed.join("source.glb")).unwrap(),glb);
    let baseline = fs::read(managed.join("baseline.blend")).unwrap();
    assert_eq!(baseline,fs::read(managed.join("working.blend")).unwrap());
    assert_eq!(format!("{:x}",Sha256::digest(&baseline)),begun["workingSha256"]);
    assert_eq!(format!("{:x}",Sha256::digest(fs::read(managed.join("manifest.json")).unwrap())),begun["manifestSha256"]);
    let reopen: J = serde_json::from_slice(&fs::read(managed.join("verification.json")).unwrap()).unwrap();
    assert_eq!(reopen["blenderReopened"],true);
    assert_eq!(job_get(&scope,job),now);


    assert_eq!(record(&scope, job, &m_other), unchanged_other);
    let audit_tool = begun["audit"]["tool"].as_str().unwrap();
    let mut audit = begun["audit"]["arguments"].clone();
    audit["channel"] = json!("base-color");
    audit["workingSha256"] = begun["workingSha256"].clone();
    call(&scope,audit_tool,audit.clone(),Some("unchanged"));
    let info = crate::workbench::managed_maps_for_glb(&glb,decision_a["sourceSha256"].as_str().unwrap())
        .unwrap().into_iter().find(|m|m.request.channel==crate::workbench::MapRole::BaseColor
            && m.request.material==observed["editTargets"][0]["name"]).unwrap();
    let raw = gltf::binary::Glb::from_slice(&glb).unwrap();
    let doc = gltf::Gltf::from_slice(&raw.json).unwrap();
    let image = doc.images().nth(info.image_index).unwrap();
    let gltf::image::Source::View {view,..} = image.source() else {panic!("packed QA source")};
    let raw = raw.bin.as_deref().unwrap();
    let encoded = &raw[view.offset()..view.offset()+view.length()];
    let format=image::guess_format(encoded).unwrap();
    assert_eq!(format,image::ImageFormat::Png);
    let mut pixels=image::load_from_memory_with_format(encoded,format).unwrap().to_rgba8();
    pixels.get_pixel_mut(0,0).0[0]^=0x58;
    let mut rgba=std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(pixels).write_to(&mut rgba,format).unwrap();
    let png=tmp.path().join("one-pixel-material-edit.png");
    fs::write(&png,rgba.into_inner()).unwrap();
    let py=tmp.path().join("material-workbench-test-edit.py");
    fs::write(&py,r#"
import bpy, hashlib, pathlib, sys
before, after, name = sys.argv[sys.argv.index('--')+1:]
images = [i for i in bpy.data.images if i.packed_file and hashlib.sha256(i.packed_file.data).hexdigest() == before]
assert len(images) == 1
data = pathlib.Path(after).read_bytes()
images[0].pack(data=data, data_len=len(data))
bpy.context.preferences.filepaths.save_version = 1
bpy.ops.wm.save_as_mainfile(filepath=name)
"#).unwrap();
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let work=managed.join("working.blend");
    let run=std::process::Command::new(blender).args(["--background","--factory-startup","--disable-autoexec","--threads","1"])
        .arg(&work).args(["--python-exit-code","2","--python"]).arg(&py)
        .arg("--").arg(&info.request.payload_sha256).arg(&png).arg(&work).output().unwrap();
    assert!(run.status.success(),"{}",String::from_utf8_lossy(&run.stderr));
    let before_audit=hashes(&scope.root);
    call(&scope,audit_tool,audit.clone(),Some("working BLEND did not match"));
    let working=fs::read(&work).unwrap();
    audit["workingSha256"]=json!(format!("{:x}",Sha256::digest(&working)));
    let verified=call(&scope,audit_tool,audit,None);
    assert_eq!(verified["status"],"audited-not-submitted");
    assert_eq!(verified["changedDecodedRgbPixels"],1);
    assert_eq!(verified["protectedGeometryAndBindingsUnchanged"],true);
    assert_eq!(verified["protectedAlphaUnchanged"],true);
    assert_eq!(verified["candidateStaged"],false);
    assert_eq!(hashes(&scope.root),before_audit);
    assert_eq!(job_get(&scope,job),now);
    // Run the existing standalone Asset edit through the extracted kernel too.
    let journal = projects::Library::at(tmp.path().join("standalone")).create("Packed map kernel regression").unwrap();
    let (catalog, rv) = crate::assets_catalog::Catalog::default()
        .add(&journal.root,"Exact shared prop.glb",crate::assets_catalog::Kind::Prop,&glb).unwrap();
    let card = &catalog.entries[0];
    let rev = rv.current.as_ref().unwrap().id().to_owned();
    catalog.approve(&journal.root,&card.id,&rev).unwrap();
    let opened=crate::workbench_asset::Request {
        root:journal.root.clone(),asset:card.id.clone(),slot:crate::workspace::Slot::Current,digest:rev.clone(),
    }.open().unwrap().0;
    let outside=tmp.path().join("outside-asset-edit");fs::create_dir(&outside).unwrap();
    let old_copy=crate::production::export_asset_working_copy(&opened,&outside).unwrap();
    fs::copy(&work,old_copy.join("working.blend")).unwrap();
    let map=crate::workbench::managed_maps(&opened).unwrap().into_iter().find(|m|m==&info).unwrap();
    let old_audit=crate::production::audit_asset_copy_texture(&opened,&map,&old_copy).unwrap();
    let (rv,candidate)=crate::production::submit_texture_candidate(&opened,&map,&old_audit).unwrap();
    assert_eq!(rv.current.as_ref().unwrap().id(),rev);
    assert_eq!(format!("{:x}",Sha256::digest(candidate.bytes.as_ref())),verified["candidateGlbSha256"]);

    let read_only = first_key(&scope, job, &zinc, false);
    assert_eq!(read_only.status, ReturnStatus::Accepted);
    assert!(
        review_prop_material(
            &scope.root,
            &scope.id,
            &accepted,
            &read_only,
            Decision::Reject
        )
        .is_err()
    );
    let replay = replay_without_blender(&scope, submit(&scope, job, &src_a, &zinc));
    assert_eq!(replay["candidateIds"], json!([]));
    assert_eq!(replay["duplicates"][0]["candidateId"], m_a);
    let changed = hashes(&scope.root);
    assert_eq!(
        assets
            .iter()
            .filter(|(name, old)| changed.get(*name) != Some(*old))
            .count(),
        1
    );
    assert_ne!(
        changed.get(Path::new(jobs::INDEX)),
        assets.get(Path::new(jobs::INDEX))
    );

    // This exact still-current model cannot accidentally be accepted with the
    // old key when the authoritative view changes, even with the same raw GLB.
    let images = jobs::set_stage(&scope.root, &scope.id, &accepted, Stage::Images).unwrap();
    let side = tmp.path().join("new-material-side.png");
    RgbaImage::from_pixel(32, 32, Rgba([98, 210, 180, 255]))
        .save(&side)
        .unwrap();
    let images = readiness::import_fixture_color(
        &scope.root,
        &scope.id,
        &images,
        "Zinc Lantern",
        "image:side",
        &side,
        true,
    );
    jobs::set_stage(&scope.root, &scope.id, &images, Stage::Geometry).unwrap();
    let (src_b, m_b) = stage(&zinc, &glb);
    assert_ne!(src_a, src_b);
    assert_ne!(m_a, m_b);
    let b = first_key(&scope, job, &zinc, true);
    let fresh = live(&scope, job);
    review_prop_material(&scope.root, &scope.id, &fresh, &b, Decision::Reject).unwrap();
    assert_eq!(record(&scope, job, &m_a), decision_a);
    let rejected = record(&scope, job, &m_b);
    assert_eq!(rejected["status"], "rejected");
    assert!(rejected.get("active").is_none());
    assert_eq!(record(&scope, job, &m_other), unchanged_other);
    let current = live(&scope, job);
    let rows = material_review_rows(&scope.root, &scope.id, &current).unwrap();
    let replacement = rows.iter().find(|r| json!(r.item_id) == zinc).unwrap();
    assert!(replacement.accepted.is_none() && replacement.pending.is_none());
    assert_eq!((replacement.earlier, replacement.rejected), (1, 1));
    assert!(preview_prop_material(&scope.root, &scope.id, &current, &read_only).is_err());
    assert!(review_prop_material(&scope.root, &scope.id, &current, &b, Decision::Accept).is_err());

    let resubmit = call(
        &scope,
        "asset_job_return_submit",
        submit(&scope, job, &src_b, &zinc),
        None,
    );
    assert_eq!(resubmit["duplicates"], json!([]));
    let c = &resubmit["candidateIds"][0];
    assert_ne!(*c, m_b);
    let shown = first_key(&scope, job, &zinc, true);
    assert_eq!(json!(shown.id), *c);
    review_prop_material(
        &scope.root,
        &scope.id,
        &live(&scope, job),
        &shown,
        Decision::Accept,
    )
    .unwrap();
    assert_eq!(record(&scope, job, c)["active"], true);
    let mut archived_a = decision_a;
    archived_a.as_object_mut().unwrap().remove("active");
    assert_eq!(record(&scope, job, &m_a), archived_a);
    assert_eq!(record(&scope, job, &m_b), rejected);
    assert_eq!(record(&scope, job, &m_other), unchanged_other);
    let backup = tmp.path().join("backup");
    fs::create_dir(&backup).unwrap();
    let saved = project.backup(&backup).unwrap();
    let copy = projects::Library::at(tmp.path().join("restore"))
        .restore(&saved)
        .unwrap();
    let restored = Scope {
        root: copy.root,
        id: copy.info.id,
    };
    let restored_key = first_key(&restored, job, &zinc, false);
    let view = preview_prop_material(
        &restored.root,
        &restored.id,
        &live(&restored, job),
        &restored_key,
    )
    .unwrap();
    let c_folder = pkg(&scope, shared_sheet::MATERIAL_RETURNS_STORE, job, &zinc, c);
    assert_eq!(
        view.scene.bytes.as_slice(),
        fs::read(c_folder.join("preview.glb")).unwrap()
    );
    for id in [&m_a, &m_b, c, &m_other] {
        assert_eq!(record(&restored, job, id), record(&scope, job, id));
    }
    assert!(
        !restored
            .root
            .join(shared_sheet::TEXTURE_HANDOFF_STORE)
            .exists()
    );
    let current=job_get(&scope,job);
    let parent=record(&scope,job,c);
    let material=call(&scope,edit_tool,json!({
        "projectId":scope.id,"assetJobId":job,"assetItemId":zinc,"expectedRevision":current["workflow"]["revision"],
        "artifactId":src_b,"expectedCandidateId":c,"expectedSourceHash":parent["sourceSha256"],
    }),None);
    let mut next_begin=material["managedBegin"]["arguments"].clone();
    next_begin["target"]=material["editTargets"][0].clone();
    next_begin["note"]=json!("Return the verified one-pixel edit for human review.");
    let next_op=call(&scope,begin_tool,next_begin,None);
    let next_path=scope.root.join(next_op["workingRelativePath"].as_str().unwrap());
    fs::copy(&work,&next_path).unwrap();
    let mut send=next_op["submit"]["arguments"].clone();
    send["workingSha256"]=json!(format!("{:x}",Sha256::digest(fs::read(&next_path).unwrap())));
    send["channel"]=json!("base-color");
    let submit_edit="model_workbench_asset_material_submit";
    let staged=call(&scope,submit_edit,send.clone(),None);
    assert_eq!(staged["status"],"pending-review");
    assert_eq!(staged["approved"],false);
    assert_eq!(staged["candidateStaged"],true);
    assert_eq!(staged["stageAdvanced"],false);
    assert_eq!(staged["parentCandidateId"],*c);
    assert_eq!(staged["sourceSha256"],verified["candidateGlbSha256"]);
    assert_eq!(record(&scope,job,c),parent);
    let new_id=&staged["candidateId"];
    let waiting=record(&scope,job,new_id);
    assert_eq!(waiting["status"],"pending");
    assert_eq!(waiting["correction"]["parentCandidateId"],*c);
    assert_eq!(waiting["correction"]["changedDecodedRgbPixels"],1);
    let new_source=pkg(&scope,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,&staged["artifactId"]).join("source.glb");
    assert_eq!(format!("{:x}",Sha256::digest(fs::read(&new_source).unwrap())),staged["sourceSha256"]);
    let hashes_before=hashes(&scope.root);
    let retry=rpc(&scope,"tools/call",json!({"name":submit_edit,"arguments":send}));
    assert_eq!(retry["isError"],true);
    assert_eq!(hashes(&scope.root),hashes_before);
    let next_key=first_key(&scope,job,&zinc,true);
    assert_eq!(json!(next_key.id),*new_id);
    preview_prop_material(&scope.root,&scope.id,&live(&scope,job),&next_key).unwrap();
    review_prop_material(&scope.root,&scope.id,&live(&scope,job),&next_key,Decision::Accept).unwrap();
    assert_eq!(record(&scope,job,new_id)["active"],true);
    assert_eq!(record(&scope,job,c)["status"],"accepted");
    assert!(record(&scope,job,c).get("active").is_none());
    assert_eq!(record(&scope,job,&m_other),unchanged_other);
    assert_eq!(live(&scope,job).stage,Stage::Geometry);
    let save_edit=tmp.path().join("backup-after-material-correction");
    fs::create_dir(&save_edit).unwrap();
    let saved=project.backup(&save_edit).unwrap();
    let restored=projects::Library::at(tmp.path().join("restore-corrected-material")).restore(&saved).unwrap();
    let restored_scope=Scope{root:restored.root,id:restored.info.id};
    assert_eq!(record(&restored_scope,job,new_id),record(&scope,job,new_id));
    let old_root_rel=new_source.strip_prefix(&scope.root).unwrap();
    assert_eq!(fs::read(restored_scope.root.join(old_root_rel)).unwrap(),fs::read(new_source).unwrap());

}
