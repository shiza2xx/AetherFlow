use super::{
    texture_handoff_tests::{live, produce, select},
    *,
};
use crate::asset_studio_jobs::Stage;

const REGISTER: &str = "asset_job_model_import";
const SUBMIT: &str = "asset_job_return_submit";
const MAP: &str = "asset_job_return_map";

fn map(scope: &Scope, job: &str, art: &J, item: &J) -> J {
    let mut args = sheet_args(scope, job);
    args["stage"] = json!("material");
    args["itemId"] = item.clone();
    args["artifactIds"] = json!([art]);
    args
}

pub(super) fn register(scope: &Scope, job: &str, item: &J, name: &str, bytes: &[u8]) -> J {
    let mut args = sheet_args(scope, job);
    let path = format!("production-model-inbox/{name}");
    fs::write(scope.root.join(&path), bytes).unwrap();
    args["stage"] = json!("material");
    args["paths"] = json!([path]);
    args["itemId"] = item.clone();
    args["expectedSha256"] = json!(format!("{:x}", Sha256::digest(bytes)));
    args
}

pub(super) fn submit(scope: &Scope, job: &str, art: &J, item: &J) -> J {
    let mut args = sheet_args(scope, job);
    args["stage"] = json!("material");
    args["assignments"] = json!([{"artifactId":art,"itemId":item}]);
    args
}

fn fail(scope: &Scope, tool: &str, args: J, error: &str) {
    let state = hashes(&scope.root);
    call(scope, tool, args, Some(error));
    assert_eq!(hashes(&scope.root), state);
}

#[test]
fn scoped_material_return_contract_refuses_mixed_and_unaccepted_scope_without_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let (scope, _, draft, sheet, _) = shared_model_fixture(tmp.path());
    let item = &sheet["members"][0]["itemId"];
    let req = register(
        &scope,
        &draft.id,
        item,
        "return.glb",
        &readiness::textured_fixture(false),
    );
    fail(
        &scope,
        REGISTER,
        req.clone(),
        "current human-accepted separated model",
    );
    let mut mixed = req.clone();
    mixed["operationId"] = json!(uuid::Uuid::new_v4());
    fail(&scope, REGISTER, mixed.clone(), "without operationId");
    mixed.as_object_mut().unwrap().remove("operationId");
    mixed.as_object_mut().unwrap().remove("stage");
    fail(&scope, REGISTER, mixed, "Missing argument: operationId");
    let mut outside = req.clone();
    outside["paths"] = json!(["/unrelated/private-fixture.glb"]);
    fail(&scope, REGISTER, outside, "production-model-inbox");
    let mut stale = req.clone();
    stale["expectedRevision"] = json!(req["expectedRevision"].as_u64().unwrap() ^ 1);
    fail(&scope, REGISTER, stale, "workflow changed");
    let mut foreign = req;
    foreign["projectId"] = json!("outside-project");
    fail(&scope, REGISTER, foreign, "does not match this session");
    let s = submit(&scope, &draft.id, &json!(uuid::Uuid::new_v4()), item);
    fail(
        &scope,
        SUBMIT,
        s.clone(),
        "Register a material GLB for this exact job and shared prop first.",
    );
    let mut mixed = s.clone();
    mixed["operationId"] = json!(uuid::Uuid::new_v4());
    fail(
        &scope,
        SUBMIT,
        mixed,
        "geometry stage uses the photo operationId",
    );
    let mut overflow = s;
    overflow["assignments"] = json!((0..5).map(|_|json!({
        "artifactId":uuid::Uuid::new_v4(),"itemId":uuid::Uuid::new_v4()
    })).collect::<Vec<_>>());
    fail(&scope, SUBMIT, overflow, "one to four");
    let tools = rpc(&scope, "tools/list", json!({}));
    let absent = map(&scope, &draft.id, &json!(uuid::Uuid::new_v4()), item);
    fail(&scope, MAP, absent.clone(), "Register a material GLB for this exact job");
    let mut mixed = absent.clone();
    mixed["operationId"] = json!(uuid::Uuid::new_v4());
    fail(&scope, MAP, mixed, "photo operationId");
    let mut plural = absent;
    plural["artifactIds"] = json!([uuid::Uuid::new_v4(),uuid::Uuid::new_v4()]);
    fail(&scope, MAP, plural, "one registered artifact");
    for tool in [REGISTER, SUBMIT, MAP] {
        let metadata = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == tool)
            .unwrap();
        assert_eq!(metadata["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            metadata["inputSchema"]["oneOf"].as_array().unwrap().len(),
            if tool == MAP { 3 } else { 2 }
        );
    }
    assert!(
        !scope
            .root
            .join(shared_sheet::MATERIAL_SOURCES_STORE)
            .exists()
    );
    assert!(
        !scope
            .root
            .join(shared_sheet::MATERIAL_RETURNS_STORE)
            .exists()
    );
}

pub(super) fn pkg(scope: &Scope, store: &str, job: &str, item: &J, id: &J) -> PathBuf {
    scope
        .root
        .join(store)
        .join(job)
        .join(item.as_str().unwrap())
        .join(id.as_str().unwrap())
}

fn raw_without_material(raw: &[u8]) -> Vec<u8> {
    let mut glb = gltf::binary::Glb::from_slice(raw).unwrap();
    let mut doc: J = serde_json::from_slice(&glb.json).unwrap();
    for mesh in doc["meshes"].as_array_mut().unwrap() {
        for prim in mesh["primitives"].as_array_mut().unwrap() {
            for name in ["material"] {
                prim.as_object_mut().unwrap().remove(name);
            }
            prim["attributes"]
                .as_object_mut()
                .unwrap()
                .retain(|name, _| !name.starts_with("TEXCOORD_"));
        }
    }
    for key in ["materials", "textures", "images", "samplers"] {
        doc.as_object_mut().unwrap().remove(key);
    }
    glb.json = serde_json::to_vec(&doc).unwrap().into();
    glb.to_vec().unwrap()
}

#[test]
#[ignore = "requires genuine Blender 5.3 for legacy partition and verify-preview"]
fn scoped_material_return_real_blender_custody_warnings_replay_and_backup() {
    use image::{Rgba, RgbaImage};
    let tmp = tempfile::tempdir().unwrap();
    let (project, d, _, color, _) = readiness::three_prop_texture_fixture(tmp.path());
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let geometry = readiness::finish_shared_geometry(&scope.root, &scope.id, d, &color);
    let job = &geometry.id;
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
    for i in [&zinc, &ash] {
        select(&scope, job, i, &partition, Decision::Accept);
    }
    let file = |prop: &J, format: &str| {
        partition["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["itemId"] == *prop && f["format"] == format)
            .unwrap()
            .clone()
    };
    let original =
        |prop| fs::read(scope.root.join(file(prop, "glb")["path"].as_str().unwrap())).unwrap();
    let baseline = job_get(&scope, job);
    let checked_sheet = check_sheet(&scope, &sheet_args(&scope, job), None);
    let fbx=fs::read(scope.root.join(file(&zinc,"fbx")["path"].as_str().unwrap())).unwrap();
    let fbx_args=register(&scope,job,&zinc,"textured-original.fbx",&fbx);
    let mut bad=fbx_args.clone();bad["expectedSha256"]=json!("0".repeat(64));
    fail(&scope,REGISTER,bad,"SHA-256");
    let fbx_reply=call(&scope,REGISTER,fbx_args.clone(),None);
    assert_eq!(fbx_reply["source"]["originalSha256"],fbx_args["expectedSha256"]);
    assert_eq!(fbx_reply["pending"],false);
    let fbx_folder=pkg(&scope,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,&fbx_reply["source"]["id"]);
    assert_eq!(fs::read(fbx_folder.join("original.fbx")).unwrap(),fbx);
    let fbx_glb=fs::read(fbx_folder.join("source.glb")).unwrap();
    assert_eq!(format!("{:x}",Sha256::digest(&fbx_glb)),fbx_reply["source"]["sha256"]);
    assert_eq!(job_get(&scope,job),baseline);
    let before_fbx=hashes(&scope.root);
    assert_eq!(call(&scope,REGISTER,fbx_args,None)["created"],false);
    assert_eq!(hashes(&scope.root),before_fbx);

    let valid = original(&zinc);
    let args = register(&scope, job, &zinc, "manually-textured.glb", &valid);
    let reg = call(&scope, REGISTER, args.clone(), None);
    let source = &reg["source"]["id"];
    assert_eq!(reg["created"], true);
    assert_eq!(reg["pending"], false);
    assert_eq!(
        reg["source"]["baselineCandidateId"],
        file(&zinc, "fbx")["candidateId"]
    );
    assert_eq!(
        reg["source"]["baselineSha256"],
        file(&zinc, "fbx")["sha256"]
    );
    assert_eq!(job_get(&scope, job), baseline);
    let frozen = hashes(&scope.root);
    let same = call(&scope, REGISTER, args, None);
    assert_eq!(same["created"], false);
    assert_eq!(same["source"], reg["source"]);
    assert_eq!(hashes(&scope.root), frozen);
    assert_eq!(
        fs::read(
            pkg(
                &scope,
                shared_sheet::MATERIAL_SOURCES_STORE,
                job,
                &zinc,
                source
            )
            .join("source.glb")
        )
        .unwrap(),
        valid
    );
    fs::remove_file(
        scope
            .root
            .join("production-model-inbox/manually-textured.glb"),
    )
    .unwrap();
    let assert_absent =
        |root: &Path| assert!(!root.join(shared_sheet::TEXTURE_HANDOFF_STORE).exists());
    assert_absent(&scope.root);
    fail(
        &scope,
        SUBMIT,
        submit(&scope, job, source, &ash),
        "exact job and shared prop",
    );
    let map_req = map(&scope, job, source, &zinc);
    let state = hashes(&scope.root);
    let mapped = call(&scope, MAP, map_req.clone(), None);
    assert_eq!(mapped["requiresMapping"], false);
    assert_eq!(mapped["rows"][0]["itemId"], zinc);
    assert_eq!(mapped["rows"][0]["artifactId"], *source);
    assert_eq!(mapped["rows"][0]["blocked"], false);
    assert_eq!(mapped["rows"][0]["duplicateCandidateId"], J::Null);
    assert_eq!(hashes(&scope.root), state);
    fail(&scope, MAP, map(&scope, job, source, &ash), "exact job and shared prop");
    let mut foreign = map_req.clone();
    foreign["projectId"] = json!("outside-project");
    fail(&scope, MAP, foreign, "does not match this session");
    let stored_source = pkg(&scope, shared_sheet::MATERIAL_SOURCES_STORE, job, &zinc, source)
        .join("source.glb");
    fs::write(&stored_source, b"corrupted GLB").unwrap();
    fail(&scope, MAP, map_req.clone(), "byte check");
    fs::write(&stored_source, &valid).unwrap();
    let req = submit(&scope, job, source, &zinc);
    let saved = call(&scope, SUBMIT, req.clone(), None);
    let candidate = &saved["candidateIds"][0];
    assert_eq!(saved["candidateIds"].as_array().unwrap().len(), 1);
    let after = job_get(&scope, job);
    assert_eq!(after["job"]["stage"], "geometry");
    assert_eq!(
        after["workflow"]["sharedGeometryReturns"],
        baseline["workflow"]["sharedGeometryReturns"]
    );
    assert_eq!(
        check_sheet(&scope, &sheet_args(&scope, job), None),
        checked_sheet
    );
    let row = &after["workflow"]["sharedMaterialReturns"][0];
    assert_eq!(row["id"], *candidate);
    assert_eq!(row["status"], "pending");
    assert_eq!(row["role"], "material");
    assert_eq!(row["sourceId"], *source);
    let folder = pkg(
        &scope,
        shared_sheet::MATERIAL_RETURNS_STORE,
        job,
        &zinc,
        candidate,
    );
    let receipt = fs::read(folder.join("receipt.json")).unwrap();
    assert_eq!(
        row["receipt"]["sha256"],
        format!("{:x}", Sha256::digest(&receipt))
    );
    assert!(!String::from_utf8_lossy(&receipt).contains(scope.root.to_str().unwrap()));
    let proof: J = serde_json::from_slice(&receipt).unwrap();
    let preview = fs::read(folder.join("preview.glb")).unwrap();
    assert_eq!(
        proof["proof"]["baselineSha256"],
        file(&zinc, "fbx")["sha256"]
    );
    assert_eq!(proof["proof"]["sourceSha256"], reg["source"]["sha256"]);
    assert_eq!(
        proof["proof"]["bindingProof"]["proxyOutputHash"],
        format!("{:x}", Sha256::digest(&preview))
    );
    assert_ne!(
        pkg(
            &scope,
            shared_sheet::MATERIAL_SOURCES_STORE,
            job,
            &zinc,
            source
        ),
        folder
    );
    assert!(
        proof["proof"]["bindingProof"]["assetProxyMaterials"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["maps"]["baseColor"]["decoded"] == true)
    );

    fail(&scope, SUBMIT, req, "workflow changed");
    fail(&scope, MAP, map_req, "workflow changed");
    let map_replay = map(&scope, job, source, &zinc);
    let state = hashes(&scope.root);
    let mapped = call(&scope, MAP, map_replay.clone(), None);
    assert_eq!(mapped["rows"][0]["duplicateCandidateId"], *candidate);
    assert_eq!(mapped["rows"][0]["blocked"], false);
    assert_eq!(hashes(&scope.root), state);
    let duplicate = submit(&scope, job, source, &zinc);
    let state = hashes(&scope.root);
    let response = if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_some() {
        let raw = rpc_with_worker(
            &scope,
            "tools/call",
            json!({"name":SUBMIT,"arguments":duplicate.clone()}),
            Some(&scope.root.join("blender-must-not-launch")),
        );
        let payload: J = serde_json::from_str(raw["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(raw["isError"], false, "{payload}");
        payload["data"].clone()
    } else {
        call(&scope, SUBMIT, duplicate.clone(), None)
    };
    assert_eq!(response["candidateIds"], json!([]));
    assert_eq!(response["duplicates"][0]["candidateId"], *candidate);
    assert_eq!(hashes(&scope.root), state);
    fs::write(folder.join("preview.glb"), b"damaged preview").unwrap();
    fail(&scope, SUBMIT, duplicate, "failed its byte check");
    fail(&scope, MAP, map_replay, "failed its byte check");
    fs::write(folder.join("preview.glb"), &preview).unwrap();

    let conflict = register(&scope, job, &zinc, "different-zinc.glb", &raw_without_material(&valid));
    let conflict = call(&scope, REGISTER, conflict, None);
    let state = hashes(&scope.root);
    let occupied = call(&scope, MAP, map(&scope, job, &conflict["source"]["id"], &zinc), None);
    assert_eq!(occupied["rows"][0]["blocked"], true);
    assert_eq!(occupied["rows"][0]["blocker"], "pending");
    assert_eq!(occupied["rows"][0]["candidates"], json!([]));
    assert_eq!(hashes(&scope.root), state);

    let no_material = raw_without_material(&original(&ash));
    let args = register(&scope, job, &ash, "manually-textured.glb", &no_material);
    let other = call(&scope, REGISTER, args, None);
    let stocked = call(
        &scope,
        SUBMIT,
        submit(&scope, job, &other["source"]["id"], &ash),
        None,
    );
    let detail = job_get(&scope, job);
    let m = detail["workflow"]["sharedMaterialReturns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == stocked["candidateIds"][0])
        .unwrap();
    let warnings = m["summary"]["warnings"].as_array().unwrap();
    assert!(warnings.contains(&json!("missing-uv-layers")));
    assert!(warnings.contains(&json!("missing-materials")));
    assert_eq!(m["status"], "pending");
    assert_absent(&scope.root);

    // A changed originally accepted Side stales only this exact binding.
    let d = live(&scope, job);
    let images = jobs::set_stage(&scope.root, &scope.id, &d, Stage::Images).unwrap();
    let changed = tmp.path().join("new-side.png");
    RgbaImage::from_pixel(32, 32, Rgba([2, 80, 210, 255]))
        .save(&changed)
        .unwrap();
    let images = readiness::import_fixture_color(
        &scope.root,
        &scope.id,
        &images,
        "Zinc Lantern",
        "image:side",
        &changed,
        true,
    );
    jobs::set_stage(&scope.root, &scope.id, &images, Stage::Geometry).unwrap();
    fail(
        &scope,
        SUBMIT,
        submit(&scope, job, source, &zinc),
        "material inputs changed",
    );
    assert_eq!(fs::read(folder.join("receipt.json")).unwrap(), receipt);
    let dir = tmp.path().join("backup");
    fs::create_dir(&dir).unwrap();
    let backup = project.backup(&dir).unwrap();
    let clone = projects::Library::at(tmp.path().join("clone"))
        .restore(&backup)
        .unwrap();
    let copy = Scope {
        root: clone.root.clone(),
        id: clone.info.id.clone(),
    };
    assert_ne!(scope.id, copy.id);
    let fbx_copy=copy.root.join(fbx_folder.strip_prefix(&scope.root).unwrap());
    assert_eq!(fs::read(fbx_copy.join("original.fbx")).unwrap(),fbx);
    assert_eq!(fs::read(fbx_copy.join("source.glb")).unwrap(),fbx_glb);
    assert_eq!(
        job_get(&copy, job)["workflow"]["sharedMaterialReturns"],
        detail["workflow"]["sharedMaterialReturns"]
    );
    assert_eq!(
        fs::read(
            copy.root
                .join(folder.strip_prefix(&scope.root).unwrap())
                .join("preview.glb")
        )
        .unwrap(),
        preview
    );
    assert_eq!(
        fs::read(
            copy.root
                .join(folder.strip_prefix(&scope.root).unwrap())
                .join("receipt.json")
        )
        .unwrap(),
        receipt
    );
    assert_absent(&copy.root);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a packed FBX material round trip"]
fn scoped_shared_prop_packed_fbx_maps_exact_source_and_keeps_base_color() {
    packed_fbx_material_round_trip(false, false, false);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a packed FBX material round trip"]
fn scoped_shared_prop_packed_fbx_local_chooser_keeps_base_color() {
    packed_fbx_material_round_trip(true, false, false);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a textured OBJ material round trip"]
fn scoped_shared_prop_local_obj_keeps_sidecars_and_base_color() {
    packed_fbx_material_round_trip(true, true, false);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a textured ZIP material round trip"]
fn scoped_shared_prop_local_zip_keeps_archive_and_base_color() {
    packed_fbx_material_round_trip(true, true, true);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a textured ZIP material round trip"]
fn scoped_shared_prop_inbox_zip_maps_exact_archive_and_keeps_base_color() {
    packed_fbx_material_round_trip(false, true, true);
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a textured OBJ material round trip"]
fn scoped_shared_prop_inbox_obj_maps_exact_bundle_and_keeps_base_color() {
    packed_fbx_material_round_trip(false, true, false);
}

fn packed_fbx_material_round_trip(local: bool, obj: bool, zip: bool) {
    let tmp=tempfile::tempdir().unwrap();
    let (project,d,_,color,_)=readiness::three_prop_texture_fixture(tmp.path());
    let scope=Scope{root:project.root.clone(),id:project.info.id.clone()};
    let geom=readiness::finish_shared_geometry(&scope.root,&scope.id,d,&color);
    let job=&geom.id;
    let item=|label|job_get(&scope,job)["workflow"]["items"].as_array().unwrap().iter()
        .find(|r|r["name"]==label).unwrap()["id"].clone();
    let (zinc,ash)=(item("Zinc Lantern"),item("Ash Barrel"));
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let partition=produce(&scope,job,&zinc,&ash,2.);
    for i in [&zinc,&ash] {select(&scope,job,i,&partition,Decision::Accept);}
    let row=partition["outputs"].as_array().unwrap().iter()
        .find(|r|r["itemId"]==zinc && r["format"]=="glb").unwrap();
    let glb=scope.root.join(row["path"].as_str().unwrap());
    let rgb=[29u8,131,217];
    let png=tmp.path().join("unique-base-color.png");
    image::RgbaImage::from_pixel(4,4,image::Rgba([rgb[0],rgb[1],rgb[2],255])).save(&png).unwrap();
    let fbx=tmp.path().join(if obj {"packed.obj"} else {"packed.fbx"});
    let script=tmp.path().join("make_packed.py");
    fs::write(&script,r#"
import sys
import bpy
src, png_path, out = sys.argv[sys.argv.index("--") + 1:]
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.gltf(filepath=src)
material = bpy.data.materials.new("AetherFlow Distinct Base Color")
material.use_nodes = True
nodes = material.node_tree.nodes
shader = next(node for node in nodes if node.type == 'BSDF_PRINCIPLED')
tex = nodes.new("ShaderNodeTexImage")
tex.image = bpy.data.images.load(png_path, check_existing=False)
tex.image.pack()
material.node_tree.links.new(tex.outputs["Color"],shader.inputs["Base Color"])
meshes=[obj for obj in bpy.context.scene.objects if obj.type == "MESH"]
assert meshes and all(obj.data.uv_layers for obj in meshes)
for obj in meshes:
    obj.data.materials.clear()
    obj.data.materials.append(material)
    for poly in obj.data.polygons:
        poly.material_index = 0
if out.endswith(".obj"):
    bpy.ops.wm.obj_export(filepath=out, export_materials=True, export_triangulated_mesh=True, forward_axis="NEGATIVE_Z", up_axis="Y")
else:
    bpy.ops.export_scene.fbx(filepath=out, path_mode="COPY", embed_textures=True)
"#).unwrap();
    let blender=std::env::var_os("AETHERFLOW_BLENDER").unwrap();
    let output=std::process::Command::new(blender).args(["--background","--factory-startup","--disable-autoexec",
        "--python-exit-code","9","--python"]).arg(script).arg("--").arg(glb).arg(&png).arg(&fbx).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
    let bytes=fs::read(&fbx).unwrap();
    let mtl=tmp.path().join("packed.mtl");
    let texture_dir=tmp.path().join("maps");
    let texture=texture_dir.join("albedo.png");
    if obj {
        let text=std::str::from_utf8(&bytes).unwrap();
        assert!(text.lines().any(|line|line=="mtllib packed.mtl"));
        let used=text.lines().find_map(|line|line.strip_prefix("usemtl ")).unwrap();
        fs::write(&mtl,format!("newmtl {used}\nKd 1 1 1\nmap_Kd maps/albedo.png\n")).unwrap();
        fs::create_dir(&texture_dir).unwrap();
        fs::rename(&png,&texture).unwrap();
    } else {
        fs::remove_file(&png).unwrap(); // Only embedded material bytes can survive intake.
    }
    let archive=tmp.path().join("material.zip");
    let incomplete=tmp.path().join("incomplete.zip");
    if zip {
        let script=tmp.path().join("archive.py");
        fs::write(&script,r#"
import sys, zipfile
obj, mtl, png, out, incomplete = sys.argv[sys.argv.index("--") + 1:]
for archive in (out, incomplete):
    with zipfile.ZipFile(archive,"w",zipfile.ZIP_DEFLATED) as z:
        z.write(obj,"nested/packed.obj")
        z.write(mtl,"nested/packed.mtl")
        if archive == out:
            z.write(png,"nested/maps/albedo.png")
"#).unwrap();
        let output=std::process::Command::new(std::env::var_os("AETHERFLOW_BLENDER").unwrap())
            .args(["--background","--factory-startup","--disable-autoexec","--python-exit-code","9","--python"])
            .arg(script).arg("--").arg(&fbx).arg(&mtl).arg(&texture).arg(&archive).arg(&incomplete).output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
        fs::remove_file(&fbx).unwrap();
        fs::remove_file(&mtl).unwrap();
        fs::remove_file(&texture).unwrap();
    }
    let picked=if zip {&archive} else {&fbx};
    let before=job_get(&scope,job);
    let (id,cid) = if local {
        let draft = live(&scope,job);
        let key = shared_sheet::material_review_rows(&scope.root,&scope.id,&draft).unwrap()
            .into_iter().filter_map(|row| row.intake)
            .find(|key| json!(key.item) == zinc).unwrap();
        let off=std::sync::atomic::AtomicBool::new(false);
        let unchanged=hashes(&scope.root);
        assert!(shared_sheet::intake_local_material(&scope.root,&scope.id,&draft,&key,picked,&off).is_err());
        assert_eq!(hashes(&scope.root),unchanged);
        let on=std::sync::atomic::AtomicBool::new(true);
        if zip {
            assert!(shared_sheet::intake_local_material(&scope.root,&scope.id,&draft,&key,&incomplete,&on).is_err());
            assert_eq!(hashes(&scope.root),unchanged);
        } else if obj {
            let held=texture.with_extension("tmp");
            fs::rename(&texture,&held).unwrap();
            assert!(shared_sheet::intake_local_material(&scope.root,&scope.id,&draft,&key,&fbx,&on).is_err());
            assert_eq!(hashes(&scope.root),unchanged);
            fs::rename(held,&texture).unwrap();
        }
        let result=shared_sheet::intake_local_material(&scope.root,&scope.id,&draft,&key,picked,&on).unwrap();
        let shared_sheet::LocalMaterialResult::Pending{candidate,..}=result else{panic!("local FBX did not queue a pending material");};
        assert_eq!(fs::read_dir(scope.root.join("production-model-inbox")).unwrap().count(),0);
        let current=job_get(&scope,job);
        let id=current["workflow"]["sharedMaterialReturns"][0]["sourceId"].clone();
        let original=pkg(&scope,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,&id);
        if zip {
            assert_eq!(fs::read(original.join("original.zip")).unwrap(),fs::read(&archive).unwrap());
        } else if obj {
            assert_eq!(fs::read(original.join("original-obj-00.bin")).unwrap(),fs::read(&texture).unwrap());
            assert_eq!(fs::read(original.join("original-obj-01.bin")).unwrap(),fs::read(&mtl).unwrap());
            assert_eq!(fs::read(original.join("original-obj-02.bin")).unwrap(),bytes);
        } else {
            assert_eq!(fs::read(original.join("original.fbx")).unwrap(),bytes);
        }
        (id,json!(candidate))
    } else {
    let archive_bytes=if zip { fs::read(&archive).unwrap() } else { bytes.clone() };
    let name=if zip { "packed-material.zip" } else if obj { "packed.obj" } else { "packed-material.fbx" };
    let mut args=register(&scope,job,&zinc,name,&archive_bytes);
    if obj && !zip {
        let inbox=scope.root.join("production-model-inbox");
        fs::create_dir(inbox.join("maps")).unwrap();
        let mut manifest=vec![];
        for (local, name) in [(&mtl, "packed.mtl"), (&texture, "maps/albedo.png")] {
            let bytes=fs::read(local).unwrap();
            fs::write(inbox.join(name), &bytes).unwrap();
            manifest.push(json!({"relativePath":name,"expectedSha256":format!("{:x}", Sha256::digest(&bytes))}));
        }
        let old=hashes(&scope.root);
        fail(&scope,REGISTER,args.clone(),"expectedSidecars");
        assert_eq!(hashes(&scope.root),old);
        let mut incomplete=args.clone();
        incomplete["expectedSidecars"]=json!([manifest[0].clone()]);
        fail(&scope,REGISTER,incomplete,"");
        assert_eq!(hashes(&scope.root),old);
        args["expectedSidecars"]=json!(manifest);
    }
    if zip {
        let mut wrong=args.clone();
        wrong["expectedSha256"]=json!("0".repeat(64));
        let old=hashes(&scope.root);
        fail(&scope,REGISTER,wrong,"");
        assert_eq!(hashes(&scope.root),old);
    }
    let source=call(&scope,REGISTER,args.clone(),None);
    let id=&source["source"]["id"];
    assert_eq!(source["pending"],false);
    if zip {
        assert_eq!(source["source"]["sourceFormat"],"zip");
        assert_eq!(source["source"]["archiveEntry"],"nested/packed.obj");
        let duplicate=call(&scope,REGISTER,args.clone(),None);
        assert_eq!(duplicate["source"],source["source"]);
        assert_eq!(duplicate["created"],false);
        let path=pkg(&scope,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,id);
        assert_eq!(fs::read(path.join("original.zip")).unwrap(),archive_bytes);
    }
    if obj && !zip {
        assert_eq!(source["source"]["sourceFormat"],"obj");
        assert_eq!(source["source"]["originalFiles"],3);
        let duplicate=call(&scope,REGISTER,args.clone(),None);
        assert_eq!(duplicate["source"],source["source"]);
        assert_eq!(duplicate["created"],false);
    }
    let request=map(&scope,job,id,&zinc);
    let unchanged=hashes(&scope.root);
    let mapped=call(&scope,MAP,request,None);
    assert_eq!(mapped["rows"][0]["artifactId"],*id);
    assert_eq!(mapped["rows"][0]["itemId"],zinc);
    assert_eq!(hashes(&scope.root),unchanged);
    fail(&scope,MAP,map(&scope,job,id,&ash),"exact job and shared prop");
    let staged=call(&scope,SUBMIT,submit(&scope,job,id,&zinc),None);
    (id.clone(),staged["candidateIds"][0].clone())
    };
    let after=job_get(&scope,job);
    let rows=after["workflow"]["sharedMaterialReturns"].as_array().unwrap();
    assert_eq!(rows.len(),1);
    assert_eq!(rows[0]["id"],cid);
    assert_eq!(rows[0]["sourceId"],id);
    assert_eq!(rows[0]["status"],"pending");
    assert_eq!(after["job"]["stage"],"geometry");
    assert_eq!(after["workflow"]["sharedGeometryReturns"],before["workflow"]["sharedGeometryReturns"]);
    let data=fs::read(pkg(&scope,shared_sheet::MATERIAL_RETURNS_STORE,job,&zinc,&cid).join("preview.glb")).unwrap();
    let proxy=gltf::binary::Glb::from_slice(&data).unwrap();
    let doc: J=serde_json::from_slice(&proxy.json).unwrap();
    let bin=proxy.bin.as_ref().unwrap();
    let mut matched=false;
    for mat in doc["materials"].as_array().unwrap() {
        let Some(i)=mat["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64() else{continue;};
        let image_index=doc["textures"][i as usize]["source"].as_u64().unwrap() as usize;
        let Some(view)=doc["images"][image_index]["bufferView"].as_u64() else{continue;};
        let view=&doc["bufferViews"][view as usize];
        let offset=view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let len=view["byteLength"].as_u64().unwrap() as usize;
        let image=image::load_from_memory(&bin[offset..offset+len]).unwrap().to_rgb8();
        if image.dimensions()==(4,4) && image.pixels().all(|p|
            p.0.iter().zip(rgb).all(|(actual,expected)|actual.abs_diff(expected)<=2)) {
            matched=true;
        }
    }
    assert!(matched,"the exact source Base Color pixels did not reach the candidate preview");
    if obj {
        let backup_dir=tmp.path().join("obj-backups");
        fs::create_dir(&backup_dir).unwrap();
        let backup=project.backup(&backup_dir).unwrap();
        let clone=projects::Library::at(tmp.path().join("obj-clone")).restore(&backup).unwrap();
        let copy=Scope{root:clone.root.clone(),id:clone.info.id.clone()};
        let selected=pkg(&scope,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,&id);
        let archived=pkg(&copy,shared_sheet::MATERIAL_SOURCES_STORE,job,&zinc,&id);
        let members: &[&str] = if zip { &["original.zip","source.glb"] } else { &["original-obj-00.bin","original-obj-01.bin","original-obj-02.bin","source.glb"] };
        for member in members {
            assert_eq!(fs::read(archived.join(member)).unwrap(),fs::read(selected.join(member)).unwrap());
        }
        assert_eq!(job_get(&copy,job)["workflow"]["sharedMaterialReturns"],after["workflow"]["sharedMaterialReturns"]);
        let damaged=selected.join(if zip {"original.zip"} else {"original-obj-00.bin"});
        let mut corrupted=fs::read(&damaged).unwrap();
        corrupted[0] ^= 1;
        fs::write(damaged,corrupted).unwrap();
        assert!(project.backup(&backup_dir).is_err());
    }
}

#[test]
#[ignore = "requires genuine Blender 5.3 for a material batch round trip"]
fn scoped_shared_prop_material_batch_checks_all_mappings_before_one_pending_commit() {
    let tmp=tempfile::tempdir().unwrap();
    let (project,d,_,color,_)=readiness::three_prop_texture_fixture(tmp.path());
    let scope=Scope{root:project.root.clone(),id:project.info.id.clone()};
    let draft=readiness::finish_shared_geometry(&scope.root,&scope.id,d,&color);
    let job=&draft.id;
    let item=|label|job_get(&scope,job)["workflow"]["items"].as_array().unwrap()
        .iter().find(|r|r["name"]==label).unwrap()["id"].clone();
    let (zinc,ash)=(item("Zinc Lantern"),item("Ash Barrel"));
    fs::create_dir(scope.root.join("production-model-inbox")).unwrap();
    let partition=produce(&scope,job,&zinc,&ash,2.);
    for i in [&zinc,&ash] { select(&scope,job,i,&partition,Decision::Accept); }
    let import=|p:&J,name:&str| {
        let row=partition["outputs"].as_array().unwrap().iter()
            .find(|r|r["itemId"]==*p && r["format"]=="glb").unwrap();
        let bytes=fs::read(scope.root.join(row["path"].as_str().unwrap())).unwrap();
        call(&scope,REGISTER,register(&scope,job,p,name,&bytes),None)["source"]["id"].clone()
    };
    let z=import(&zinc,"zinc.glb");
    let a=import(&ash,"ash.glb");
    let mut bad=submit(&scope,job,&z,&zinc);
    bad["assignments"]=json!([{"artifactId":z,"itemId":zinc},{"artifactId":a,"itemId":zinc}]);
    fail(&scope,SUBMIT,bad,"assigned only once");
    let mut wrong=submit(&scope,job,&z,&zinc);
    wrong["assignments"]=json!([{"artifactId":z,"itemId":zinc},{"artifactId":uuid::Uuid::new_v4(),"itemId":ash}]);
    let before=job_get(&scope,job);
    let returns=scope.root.join(shared_sheet::MATERIAL_RETURNS_STORE);
    assert!(!returns.exists());
    fail(&scope,SUBMIT,wrong,"Register a material GLB for this exact job and shared prop first.");
    assert_eq!(job_get(&scope,job),before);
    assert!(!returns.exists());
    let mut request=submit(&scope,job,&z,&zinc);
    request["assignments"]=json!([{"artifactId":z,"itemId":zinc},{"artifactId":a,"itemId":ash}]);
    let preflight_state=hashes(&scope.root);
    let preview=call(&scope,MAP,request.clone(),None);
    assert_eq!(preview["workflowRevision"],request["expectedRevision"]);
    let rows=preview["rows"].as_array().unwrap();
    assert_eq!(rows.len(),2);
    for (row,(item,artifact)) in rows.iter().zip([(&zinc,&z),(&ash,&a)]) {
        assert_eq!(&row["itemId"],item);
        assert_eq!(&row["artifactId"],artifact);
        assert_eq!(row["blocked"],false);
    }
    assert_eq!(hashes(&scope.root),preflight_state);
    let mut wrong_map=request.clone();
    wrong_map["assignments"][1]["artifactId"]=json!(uuid::Uuid::new_v4());
    fail(&scope,MAP,wrong_map,"Register a material GLB for this exact job");
    let mut duplicate_map=request.clone();
    duplicate_map["assignments"][1]["itemId"]=zinc.clone();
    fail(&scope,MAP,duplicate_map,"assigned only once");
    let mut mixed_map=request.clone();
    mixed_map["itemId"]=zinc.clone();
    mixed_map["artifactIds"]=json!([z]);
    fail(&scope,MAP,mixed_map,"without single-row fields");
    let first=returns.join(job).join(zinc.as_str().unwrap());
    let second=returns.join(job).join(ash.as_str().unwrap());
    let state=hashes(&scope.root);
    let observed=std::cell::Cell::new(false);
    let error=shared_sheet::test_material_batch_with_publication_guard(
        &scope.root,&scope.id,request.clone(),|| {
            let first_published=fs::read_dir(&first).ok().into_iter().flatten().filter_map(Result::ok)
                .any(|node|uuid::Uuid::parse_str(&node.file_name().to_string_lossy()).is_ok()
                    && node.path().join("receipt.json").is_file() && node.path().join("preview.glb").is_file());
            if first_published {
                assert!(!fs::read_dir(&second).ok().into_iter().flatten().filter_map(Result::ok)
                    .any(|node|uuid::Uuid::parse_str(&node.file_name().to_string_lossy()).is_ok()));
                observed.set(true);
                return Err("controlled failure after first candidate publication".into());
            }
            Ok(())
        }).unwrap_err();
    assert!(observed.get(),"{error}");
    assert_eq!(error,"controlled failure after first candidate publication");
    assert_eq!(hashes(&scope.root),state);
    assert_eq!(job_get(&scope,job),before);
    assert!(!returns.exists());
    let result=call(&scope,SUBMIT,request.clone(),None);
    let ids=result["candidateIds"].as_array().unwrap();
    assert_eq!(ids.len(),2);
    let saved=job_get(&scope,job);
    let rows=saved["workflow"]["sharedMaterialReturns"].as_array().unwrap();
    assert_eq!(rows.len(),2);
    for (i,(item,source)) in [(zinc,z),(ash,a)].into_iter().enumerate() {
        assert_eq!(rows[i]["id"], ids[i]);
        assert_eq!(rows[i]["itemId"],item);
        assert_eq!(rows[i]["sourceId"],source);
        assert_eq!(rows[i]["status"],"pending");
    }
    assert_eq!(saved["job"]["stage"],"geometry");
    request["expectedRevision"]=result["workflowRevision"].clone();
    let before=hashes(&scope.root);
    let mapped=call(&scope,MAP,request.clone(),None);
    assert_eq!(&mapped["rows"][0]["duplicateCandidateId"], &ids[0]);
    assert_eq!(&mapped["rows"][1]["duplicateCandidateId"], &ids[1]);
    let replay=call(&scope,SUBMIT,request,None);
    assert_eq!(replay["candidateIds"],json!([]));
    assert_eq!(replay["duplicates"].as_array().unwrap().len(),2);
    assert_eq!(hashes(&scope.root),before);
}
