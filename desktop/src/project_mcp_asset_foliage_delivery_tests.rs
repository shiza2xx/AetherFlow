use super::*;
use crate::{
    asset_studio_jobs::catalog::image_roles::foliage::{self, ReviewRole},
    production::asset_foliage::ATLAS,
};
use foliage_tests::{foliage_args, foliage_item, views_with_alpha};

fn json_glb(path: &Path) -> J {
    let bytes = fs::read(path).unwrap();
    let glb = gltf::binary::Glb::from_slice(&bytes).unwrap();
    serde_json::from_slice(&glb.json).unwrap()
}

fn opaque_collision_module() -> Vec<u8> {
    let original = readiness::textured_fixture(false);
    let mut glb = gltf::binary::Glb::from_slice(&original).unwrap();
    let mut document: J = serde_json::from_slice(&glb.json).unwrap();
    let material = &mut document["materials"][0];
    material["name"] = json!("Foliage Alpha Clip");
    material["alphaMode"] = json!("OPAQUE");
    material["doubleSided"] = json!(true);
    glb.json = serde_json::to_vec(&document).unwrap().into();
    glb.to_vec().unwrap()
}

fn decide_foliage(scope: &Scope, job: &str, role: ReviewRole) {
    let shown = live(scope, job);
    let key = foliage::views(&scope.root, &scope.id, &shown)
        .unwrap()
        .into_iter()
        .find_map(|row| row.current)
        .unwrap();
    foliage::review(&scope.root, &scope.id, &shown, &key, role, Decision::Accept).unwrap();
}

fn prove_material_owners(doc: &J, foliage_item: Uuid, module_item: &J) {
    let foliage_id = foliage_item.to_string();
    let mut foliage_indices = BTreeSet::new();
    let mut solid_indices = BTreeSet::new();
    let mut instance_count = 0;
    for node in doc["nodes"].as_array().unwrap() {
        let Some(mesh) = node["mesh"].as_u64() else { continue; };
        instance_count += 1;
        let item = &node["extras"]["asset_item_id"];
        assert!(node["extras"]["asset_instance_id"].is_string());
        let primitives = doc["meshes"][mesh as usize]["primitives"].as_array().unwrap();
        for primitive in primitives {
            let index = primitive["material"].as_u64().unwrap() as usize;
            let material = &doc["materials"][index];
            if item == &foliage_id {
                assert_eq!(material["alphaMode"], "MASK");
                assert_eq!(material["alphaCutoff"].as_f64(), Some(0.5));
                assert!(!material["doubleSided"].as_bool().unwrap_or(false));
                assert!(primitive["attributes"]["TEXCOORD_0"].is_u64());
                foliage_indices.insert(index);
            } else {
                assert_eq!(item, module_item);
                assert!(material["name"].as_str().unwrap().starts_with("Foliage Alpha Clip"));
                assert_eq!(material["alphaMode"].as_str().unwrap_or("OPAQUE"), "OPAQUE");
                assert!(material.get("alphaCutoff").is_none());
                assert_eq!(material["doubleSided"], true);
                solid_indices.insert(index);
            }
        }
    }
    assert_eq!(instance_count, 4);
    assert_eq!(foliage_indices.len(), 1);
    assert_eq!(solid_indices.len(), 1);
    assert!(foliage_indices.is_disjoint(&solid_indices));
}

#[test]
#[ignore = "real Blender 5.3 makes card masters, a mixed linked scene and independent FBX/GLB delivery"]
fn native_foliage_assembly_delivery_keeps_owned_cutout_and_hashed_loose_atlas_in_both_modes() {
    for mode in [Mode::Composite, Mode::PropSet] {
        let t = tempfile::tempdir().unwrap();
        let (project, scope, draft, _) =
            job_with_placed_foliage(t.path(), mode, true, false, false, true);
        let job = &draft.id;
        let foliage_item = foliage_item(&scope, job, "foliage");
        let module_item = job_get(&scope, job)["workflow"]["items"]
            .as_array().unwrap().iter().find(|item| item["route"] == "module").unwrap()["id"].clone();
        views_with_alpha(t.path(), &scope, job, 128);
        let model = t.path().join("opaque-same-name.glb");
        fs::write(&model, opaque_collision_module()).unwrap();
        approve_module(&scope, job, "Placed Wall", &model);
        let pair = call(&scope, RUN, foliage_args(&scope, job, foliage_item), None);
        decide_foliage(&scope, job, ReviewRole::Atlas);
        let draft = jobs::set_stage(&scope.root, &scope.id, &live(&scope, job), Stage::Assembly).unwrap();
        assert_eq!(validate(&scope, job)["ready"], false);
        reject(&scope, request(&scope, job, None), "Accept both the current foliage atlas and its cards");
        assert!(!scope.root.join(STORE).exists());
        jobs::set_stage(&scope.root, &scope.id, &draft, Stage::Geometry).unwrap();
        decide_foliage(&scope, job, ReviewRole::Cards);
        jobs::set_stage(&scope.root, &scope.id, &live(&scope, job), Stage::Assembly).unwrap();
        let ready = validate(&scope, job);
        assert_eq!(ready["ready"], true);
        assert_eq!(ready["canBuildScene"], mode == Mode::Composite);
        if mode == Mode::Composite {
            assert_eq!(ready["canExport"], false);
            let pending = call(&scope, RUN, args(&scope, job), None);
            let scene_folder = file(&scope, &pending["outputs"][0]).parent().unwrap().to_path_buf();
            prove_material_owners(&json_glb(&scene_folder.join("scene.glb")), foliage_item, &module_item);
            let shown = live(&scope, job);
            let key = validate_shown(&scope.root, &scope.id, &shown).unwrap().pending_scene.unwrap().key.unwrap();
            review_scene(&scope.root, &scope.id, &shown, &key, Decision::Accept).unwrap();
        }
        assert_eq!(validate(&scope, job)["canExport"], true);
        let source_atlas = scope.root.join(pair["directory"].as_str().unwrap()).join(ATLAS);
        let source_bytes = fs::read(&source_atlas).unwrap();
        let source_sha = format!("{:x}", Sha256::digest(&source_bytes));
        let mut last = None;
        for glb in [false, true] {
            let result = call(&scope, EXPORT, request(&scope, job, glb.then_some(true)), None);
            let folder = export_folder(&scope, &result);
            let manifest = &result["manifest"];
            let entries = manifest["files"].as_array().unwrap();
            assert_eq!(entries.len(), match (mode,glb) {
                (Mode::Composite,false)=>5, (Mode::Composite,true)=>8,
                (Mode::PropSet,false)=>4, (Mode::PropSet,true)=>6,
            });
            let master = manifest["authority"]["masters"].as_array().unwrap().iter()
                .find(|master| master["source"]["itemId"] == foliage_item.to_string()).unwrap();
            let source = &master["source"];
            assert_eq!(source["artifactId"], pair["operationId"]);
            assert_eq!(source["candidateId"], pair["cardCandidateId"]);
            assert_eq!(source["foliage"]["atlasCandidateId"], pair["atlasCandidateId"]);
            assert_eq!(source["foliage"]["atlasSha256"], source_sha);
            assert_eq!(source["foliage"]["atlasBytes"], source_bytes.len());
            let atlas = entries.iter().find(|entry| entry["format"] == "png").unwrap();
            let note = entries.iter().find(|entry| entry["format"] == "txt").unwrap();
            assert_eq!(note["path"], "README-foliage-Unity.txt");
            assert!(note["itemId"].is_null());
            assert_eq!(note["sourceHash"], manifest["dependencyFingerprint"]);
            assert_eq!(atlas["sha256"], source_sha);
            assert_eq!(atlas["itemId"], foliage_item.to_string());
            let relative_atlas = Path::new(atlas["path"].as_str().unwrap());
            assert_eq!(fs::read(folder.join(relative_atlas)).unwrap(), source_bytes);
            assert!(fs::read_to_string(folder.join("README-foliage-Unity.txt")).unwrap().contains("Alpha Clipping"));
            assert_eq!(folder.join("scene.blend").is_file(), mode==Mode::Composite);
            assert_eq!(folder.join("scene.glb").is_file(), glb && mode==Mode::Composite);
            let op = Uuid::parse_str(result["operationId"].as_str().unwrap()).unwrap();
            let shown = live(&scope, job);
            let dispatch = desktop_open(&scope.root,&scope.id,&shown,op).unwrap();
            assert_eq!(dispatch.path_for_dispatch(&scope.root,&scope.id,&shown).unwrap(),folder);
            let mut changed = source_bytes.clone();
            changed[16] ^= 1;
            fs::write(folder.join(relative_atlas), changed).unwrap();
            let tampered = hashes(&scope.root);
            assert!(dispatch.path_for_dispatch(&scope.root,&scope.id,&shown).is_err());
            assert!(desktop_open(&scope.root,&scope.id,&shown,op).is_err());
            assert_eq!(hashes(&scope.root),tampered);
            fs::write(folder.join(relative_atlas), &source_bytes).unwrap();
            last = Some((op, folder.strip_prefix(&scope.root).unwrap().to_path_buf(), relative_atlas.to_path_buf()));
        }
        let (op, folder, atlas) = last.unwrap();
        let destination = t.path().join("foliage-delivery-archive");
        fs::create_dir(&destination).unwrap();
        let archive = project.backup(&destination).unwrap();
        let restored = projects::Library::at(t.path().join("restored-foliage-delivery")).restore(&archive).unwrap();
        let copied = Scope { root: restored.root.clone(), id: restored.info.id.clone() };
        assert_ne!(copied.id, scope.id);
        let shown = live(&copied, job);
        assert_eq!(desktop_open(&copied.root,&copied.id,&shown,op).unwrap().path_for_dispatch(&copied.root,&copied.id,&shown).unwrap(),copied.root.join(&folder));
        assert_eq!(fs::read(copied.root.join(&folder).join(atlas)).unwrap(),source_bytes);
        assert!(copied.root.join(folder).join("README-foliage-Unity.txt").is_file());
    }
}
