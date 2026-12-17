use super::*;
use crate::asset_studio_jobs::{
    archive, assembly as scenes,
    catalog::image_roles::{candidate, module_return, photo_export, readiness, request},
};

struct Fixture {
    project: projects::Project,
    draft: Draft,
    original: Uuid,
    decoy: Uuid,
}

fn live(root: &Path, project: &str, id: &str) -> Draft {
    open_drafts(root, project)
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap()
}

fn color(root: &Path, pid: &str, draft: &Draft, item_id: Uuid, role: &str, file: &Path) -> Draft {
    let (shown, _) = candidate::open(
        root,
        pid,
        draft,
        request::Target {
            item_id,
            role: role.into(),
        },
    )
    .unwrap();
    let pending = candidate::import(root, pid, draft, &shown, file).unwrap();
    let key = pending.card.latest.unwrap().key;
    candidate::review_pending(root, pid, &pending.draft, &shown, &key, Decision::Accept)
        .unwrap()
        .0
}

fn fixture(base: &Path, rich: Option<&Path>) -> Fixture {
    let project = projects::Library::at(base.join("application"))
        .create("Native exact Module copy")
        .unwrap();
    let (root, pid) = (&project.root, project.info.id.as_str());
    let images = |name: &str, rgba| {
        let file = base.join(name);
        image::RgbaImage::from_pixel(34, 20, image::Rgba(rgba))
            .save(&file)
            .unwrap();
        file
    };
    let concept = images("concept.png", [35, 115, 110, 255]);
    let front = images("front.png", [180, 50, 75, 255]);
    let side = images("side.png", [65, 100, 190, 255]);
    let created = create_with_local_source(
        root,
        pid,
        "Warehouse cornices".into(),
        "Exact placement of repeated trim".into(),
        Mode::Composite,
        ImageMode::Manual,
        &concept,
    )
    .unwrap();
    let compose = set_stage(root, pid, &created, Stage::Composition).unwrap();
    let original = Uuid::new_v4();
    let decoy = Uuid::new_v4();
    let instance = |master, i, position| {
        json!({
            "id":Uuid::new_v4(),"masterItemId":master,
            "transform":{"position":position, "rotation":[0.23,0.49,-0.36], "scale":[0.71,1.4,2.3]},
            "placementConfidence":"inferred","placementEvidence":format!("Exact fixture offset {i} · é"),
        })
    };
    submit(root, pid, serde_json::from_value(json!({
        "projectId":pid,"id":compose.id,"expectedRevision":revision(&compose,pid,b"workflow"),
        "items":[
            {"id":original,"name":"Cornice 雪","route":"module","views":["front","side"],"depthEnabled":false},
            {"id":decoy,"name":"Cornice 雪","route":"module","views":["front"],"depthEnabled":false}
        ],
        "instances":[instance(original,1,[-2.5,0.,-0.15]),instance(original,2,[4.1,-2.,0.]),instance(original,3,[0.01,4.3,1.37]),
            instance(decoy,4,[0.5,7.0,-3.7])],
        "assumptions":["Preserve the authored trim and original photo roles."]
    })).unwrap()).unwrap();
    let accepted = review(root, pid, &live(root, pid, &compose.id), Decision::Accept).unwrap();
    let mut images_stage = set_stage(root, pid, &accepted, Stage::Images).unwrap();
    for (item, role, source) in [
        (original, "image:front", &front),
        (original, "image:side", &side),
        (decoy, "image:front", &front),
    ] {
        images_stage = color(root, pid, &images_stage, item, role, source);
    }
    let mut geometry = set_stage(root, pid, &images_stage, Stage::Geometry).unwrap();
    let own = base.join("model.glb");
    if let Some(rich) = rich {
        fs::copy(rich, &own).unwrap();
    } else {
        fs::write(&own, readiness::textured_fixture(false)).unwrap();
    }
    for item in [original, decoy] {
        photo_export::export(root, pid, &geometry).unwrap();
        // Accepted catalog and module rows share stable roster order, not name.
        let order = retained_items(&geometry)
            .iter()
            .position(|row| row.id == Some(item))
            .unwrap();
        let binding = module_return::rows(root, pid, &geometry)
            .unwrap()
            .remove(order)
            .binding
            .unwrap();
        let (pending, added) = module_return::import(root, pid, &geometry, &binding, &own).unwrap();
        assert!(added);
        let shown = module_return::rows(root, pid, &pending)
            .unwrap()
            .remove(order)
            .review
            .unwrap();
        assert!(module_return::preview(root, pid, &pending, &shown).is_ok());
        geometry =
            module_return::review_pending(root, pid, &pending, &shown, Decision::Accept).unwrap();
    }
    let draft = set_stage(root, pid, &geometry, Stage::Assembly).unwrap();
    assert!(scenes::validate_shown(root, pid, &draft).unwrap().ready);
    Fixture {
        project,
        draft,
        original,
        decoy,
    }
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Option<String>> {
    fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<String>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if path.is_dir() {
                out.insert(rel, None);
                visit(root, &path, out);
            } else {
                out.insert(
                    rel,
                    Some(format!("{:x}", Sha256::digest(fs::read(&path).unwrap()))),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, root, &mut result);
    result
}

fn source_json(root: &Path, id: &str) -> Value {
    let book: Value = serde_json::from_slice(&fs::read(root.join(INDEX)).unwrap()).unwrap();
    book["drafts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"].as_str() == Some(id))
        .unwrap()
        .clone()
}

#[test]
fn module_unique_one_exact_owner_and_distinct_inherited_approval_are_portable() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture(tmp.path(), None);
    let (root, pid) = (&f.project.root, f.project.info.id.as_str());
    let old = tree(root);
    assert_eq!(choices(&f.draft).len(), 3);
    let pick = choices(&f.draft).remove(1);
    assert_eq!(pick.source_item_id, f.original);
    let view = prepare(root, pid, &f.draft, &pick).unwrap();
    assert_eq!(tree(root), old);
    let mut wrong = pick.clone();
    wrong.source_item_id = f.decoy;
    assert!(prepare(root, pid, &f.draft, &wrong).is_err());
    assert!(prepare(root, "other-project", &f.draft, &pick).is_err());
    let old_plan = accepted(&f.draft).unwrap().clone();
    let old_json = source_json(root, &f.draft.id);
    let saved = confirm(&view, || Ok(())).unwrap();
    let latest = &saved.draft;
    assert_eq!(latest.stage, Stage::Assembly);
    assert!(scenes::validate_shown(root, pid, latest).unwrap().ready);
    assert!(
        confirm(&view, || panic!(
            "stale confirmation cannot reach admission"
        ))
        .is_err()
    );
    let current = accepted(latest).unwrap();
    assert_eq!(current.assumptions, old_plan.assumptions);
    assert_eq!(&current.items[..2], &old_plan.items[..]);
    assert_eq!(current.items[2].id, Some(saved.item_id));
    let mut expected = old_plan.instances;
    expected
        .iter_mut()
        .find(|row| row.id == Some(pick.instance_id))
        .unwrap()
        .master_item_id = saved.item_id;
    assert_eq!(current.instances, expected);
    assert_ne!(saved.item_id, f.original);
    assert_ne!(saved.item_id, f.decoy);
    assert_eq!(
        tree(root)
            .iter()
            .filter(|(k, v)| v.is_some() && !old.contains_key(*k))
            .count(),
        3
    );
    for (path, digest) in &old {
        if path != Path::new(INDEX) {
            assert_eq!(tree(root).get(path), Some(digest));
        }
    }
    let record = &latest.unique_module_copies.0[0];
    assert_eq!(record.original_id(), Some(f.original));
    assert_eq!(record.original_instance.id, Some(pick.instance_id));
    assert_eq!(record.remaining_original_placements, 2);
    assert_eq!(record.created_item_id, saved.item_id);
    let updated = source_json(root, &f.draft.id);
    for (filed, count) in [("colorCandidates", 2), ("moduleReturns", 1)] {
        let previous = old_json[filed].as_array().unwrap();
        let rows = updated[filed].as_array().unwrap();
        assert_eq!(&rows[..previous.len()], &previous[..]);
        assert_eq!(rows.len(), previous.len() + count);
        for copied in &rows[previous.len()..] {
            let inherit = &copied["inheritedFrom"];
            assert_eq!(inherit["operationId"], json!(record.operation_id));
            assert!(
                previous
                    .iter()
                    .any(|row| row["id"] == inherit["sourceCandidateId"]
                        && row["sha256"] == copied["sha256"]
                        && row["review"]["reviewedBy"] == "human")
            );
            assert!(copied.get("review").is_none());
            assert_eq!(copied["status"], "accepted");
        }
    }
    assert!(
        updated.get("manualColorPrompts").is_none() && updated.get("manualDepthPrompts").is_none()
    );
    assert_eq!(latest.scenes, f.draft.scenes);
    let receipt_pin = record.seal_sha256.clone();
    let index = root.join(INDEX);
    let exact = fs::read(&index).unwrap();
    let mut forged: Value = serde_json::from_slice(&exact).unwrap();
    forged["drafts"][0]["moduleReturns"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["inheritedFrom"]["sourceCandidateId"] = json!(Uuid::new_v4());
    fs::write(&index, serde_json::to_vec(&forged).unwrap()).unwrap();
    assert!(open_drafts(root, pid).is_err());
    fs::write(&index, exact).unwrap();
    let archives = tmp.path().join("backups");
    fs::create_dir(&archives).unwrap();
    let portable = projects::Library::at(tmp.path().join("restored"))
        .restore(&f.project.backup(&archives).unwrap())
        .unwrap();
    let restored = live(&portable.root, &portable.info.id, &latest.id);
    assert_ne!(&portable.info.id, pid);
    assert_eq!(restored.unique_module_copies.0[0].seal_sha256, receipt_pin);
    assert_eq!(restored, *latest);
    let geometry = set_stage(
        &portable.root,
        &portable.info.id,
        &restored,
        Stage::Geometry,
    )
    .unwrap();
    let rows = module_return::rows(&portable.root, &portable.info.id, &geometry).unwrap();
    assert!(
        !rows[0].accepted_inherited && !rows[1].accepted_inherited && rows[2].accepted_inherited
    );
    assert_eq!(rows[2].workbench.as_ref().unwrap().item_id(), saved.item_id);
    assert!(!portable.root.join("asset-studio-photo-exports").exists());
}

#[test]
fn module_unique_rollback_refuses_late_source_bytes_cancel_tampered_copy_and_old_epoch() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture(tmp.path(), None);
    let (root, pid) = (&f.project.root, f.project.info.id.as_str());
    let pick = choices(&f.draft).remove(0);
    let view = prepare(root, pid, &f.draft, &pick).unwrap();
    let originals = tree(root);
    let source_dir = Path::new(module_return::STORE)
        .join(&f.draft.id)
        .join(f.original.to_string());
    let source = root
        .join(source_dir)
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let raw = fs::read(&source).unwrap();
    let mut flip = raw.clone();
    flip[30] ^= 1;
    let mut reached_staging = false;
    let result = confirm_with_hook(
        &view,
        || {
            reached_staging = true;
            fs::write(&source, &flip).unwrap();
            Ok(())
        },
        || panic!("source drift cannot reach admission"),
    );
    assert!(reached_staging);
    assert_eq!(result.err().as_deref(), Some(CHANGED));
    fs::write(&source, &raw).unwrap();
    assert_eq!(tree(root), originals);
    assert_eq!(
        confirm(&view, || Err("late cancelled".into()))
            .err()
            .as_deref(),
        Some("late cancelled")
    );
    assert_eq!(tree(root), originals);
    let mut hit = false;
    assert!(
        confirm(&view, || {
            let namespace = root.join(module_return::STORE).join(&f.draft.id);
            let published = fs::read_dir(namespace)
                .unwrap()
                .map(|r| r.unwrap().path())
                .find(|r| r.is_dir() && !originals.contains_key(r.strip_prefix(root).unwrap()))
                .unwrap();
            let edited = published
                .read_dir()
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            fs::write(edited, &flip).unwrap();
            hit = true;
            Ok(())
        })
        .is_err()
    );
    assert!(hit);
    assert_eq!(tree(root), originals);
    let paused = archive::prepare(root, pid, &f.draft).unwrap();
    archive::confirm(&paused, || Ok(())).unwrap();
    let archived = archive::list(root, pid).unwrap();
    archive::restore(&archived, &f.draft.id, || Ok(())).unwrap();
    let post_epoch = tree(root);
    assert!(confirm(&view, || panic!("old generation cannot reach admission")).is_err());
    assert_eq!(tree(root), post_epoch);
    let current = live(root, pid, &f.draft.id);
    assert!(prepare(root, pid, &current, &pick).is_ok());
}

#[test]
#[ignore = "requires verified stock Blender 5.3.1 and an explicitly supplied synthetic rich Module GLB"]
fn module_unique_real_blender_scene_is_only_explicit_and_keeps_old_verified_bytes() {
    let rich = PathBuf::from(
        std::env::var_os("AETHERFLOW_QA_MODULE_GLB").expect("set the synthetic #43 fixture path"),
    );
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture(tmp.path(), Some(&rich));
    let (root, pid) = (&f.project.root, f.project.info.id.as_str());
    let original_scene = scenes::desktop_build(root, pid, &f.draft).unwrap();
    let old_pending = scenes::validate_shown(root, pid, &original_scene)
        .unwrap()
        .pending_scene
        .unwrap();
    let old_key = old_pending.key.unwrap();
    let accepted_scene =
        scenes::review_scene(root, pid, &original_scene, &old_key, Decision::Accept).unwrap();
    let previous_tree = tree(root);
    let selected = choices(&accepted_scene).remove(0);
    let shown = prepare(root, pid, &accepted_scene, &selected).unwrap();
    let copied = confirm(&shown, || Ok(())).unwrap();
    let now = scenes::validate_shown(root, pid, &copied.draft).unwrap();
    assert_eq!(now.accepted_scene.unwrap().status, "stale");
    assert!(now.pending_scene.is_none() && now.can_build_scene && !now.can_export);
    assert_eq!(copied.draft.scenes, accepted_scene.scenes);
    for (path, stamp) in &previous_tree {
        if path != Path::new(INDEX) {
            assert_eq!(tree(root).get(path), Some(stamp));
        }
    }
    let new = scenes::desktop_build(root, pid, &copied.draft).unwrap();
    let state = scenes::validate_shown(root, pid, &new).unwrap();
    let new_key = state.pending_scene.unwrap();
    assert_ne!(new_key.candidate_id, old_pending.candidate_id);
    let (_, model) = scenes::preview_scene(root, pid, &new, &new_key.key.unwrap()).unwrap();
    assert_eq!(model.triangles, 40);
    assert!(model.images.len() >= 4);
}
