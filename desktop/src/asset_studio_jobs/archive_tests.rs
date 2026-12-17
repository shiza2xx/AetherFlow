use super::*;
use crate::asset_studio_jobs::{
    self as jobs, INDEX, ImageMode,
    catalog::Decision,
    catalog::image_roles::{module_return, photo_export, readiness, review_queue},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs};

fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for ent in fs::read_dir(dir).unwrap() {
            let ent = ent.unwrap();
            let path = ent.path();
            if ent.file_type().unwrap().is_dir() {
                walk(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(root, root, &mut result);
    result
}

fn without_index(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut snapshot = files(root);
    snapshot.remove(Path::new(INDEX));
    snapshot
}

fn active(root: &Path, id: &str) -> Draft {
    Book::load(root)
        .unwrap()
        .drafts
        .into_iter()
        .find(|r| r.id == id)
        .unwrap()
}

#[test]
fn metadata_only_archive_and_restore_fence_the_old_exact_image_decision_and_both_revision_tokens() {
    let t = tempfile::tempdir().unwrap();
    let (project, images, sibling, _, _) = readiness::mixed_sheet_fixture(t.path());
    let (root, pid) = (&project.root, project.info.id.as_str());
    let alternative = t.path().join("different.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([190, 44, 77, 255]))
        .save(&alternative)
        .unwrap();
    let before = readiness::import_fixture_color(
        root,
        pid,
        &images,
        "Zinc Lantern",
        "image:front",
        &alternative,
        false,
    );
    let queue = review_queue::list(root, pid, &before.id, review_queue::Lane::Color).unwrap();
    let key = queue.rows[0].pending.key.clone();
    let inspected =
        review_queue::inspect(root, pid, &before, review_queue::Lane::Color, &key).unwrap();
    let old = jobs::get(root, pid, &before.id).unwrap();
    assert!(old["workflow"]["acceptedCatalogCurrent"].as_bool().unwrap());
    let files_before = files(root);
    let shown = prepare(root, pid, &before).unwrap();
    assert_eq!(shown.job.id, before.id);
    assert_eq!(shown.job.stage, Stage::Images);
    assert_eq!(shown.job.retained_masters, 4);
    assert!(!shown.job.planner_linked);
    let _unused = list(root, pid).unwrap();
    assert_eq!(files(root), files_before);
    let archived = confirm(&shown, || Ok(())).unwrap();
    assert_eq!(archived.active, vec![sibling.clone()]);
    assert_eq!(archived.archived.rows.len(), 1);
    let mut old_nonindex = files_before.clone();
    old_nonindex.remove(Path::new(INDEX));
    assert_eq!(without_index(root), old_nonindex);
    let value: Value = projects::read_json(&root.join(INDEX)).unwrap();
    assert_eq!(value["archivedDrafts"][0]["draft"]["id"], before.id);
    assert_eq!(
        value["archivedDrafts"][0]["draft"]["lifecycleGeneration"],
        1
    );
    assert!(
        jobs::get(root, pid, &before.id)
            .unwrap_err()
            .contains("archived")
    );
    let projects = jobs::list(root, pid, Mode::PropSet, "", 0, 10).unwrap();
    assert_eq!(projects["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(projects["jobs"][0]["id"], sibling.id);
    assert!(review_queue::decide(root, pid, &inspected.ticket, Decision::Accept).is_err());
    assert!(jobs::set_stage(root, pid, &before, Stage::Composition).is_err());
    assert!(confirm(&shown, || panic!("old archive preview admitted")).is_err());
    let restored = restore(&archived.archived, &before.id, || Ok(())).unwrap();
    assert_eq!(without_index(root), old_nonindex);
    assert!(restored.archived.rows.is_empty());
    assert_eq!(active(root, &sibling.id), sibling);
    let reopened = active(root, &before.id);
    assert_eq!(reopened.lifecycle_generation, 2);
    let mut content = reopened.clone();
    content.lifecycle_generation = 0;
    assert_eq!(content, before);
    let details = jobs::get(root, pid, &before.id).unwrap();
    assert_ne!(details["job"]["revision"], old["job"]["revision"]);
    assert_ne!(details["workflow"]["revision"], old["workflow"]["revision"]);
    assert!(
        details["workflow"]["acceptedCatalogCurrent"]
            .as_bool()
            .unwrap()
    );
    let before_refusals = files(root);
    assert!(review_queue::decide(root, pid, &inspected.ticket, Decision::Accept).is_err());
    assert!(jobs::set_stage(root, pid, &before, Stage::Composition).is_err());
    assert!(
        restore(&archived.archived, &before.id, || panic!(
            "old restore admitted"
        ))
        .is_err()
    );
    assert!(confirm(&shown, || panic!("old archive admitted after restore")).is_err());
    assert_eq!(files(root), before_refusals);
    let fresh =
        review_queue::inspect(root, pid, &reopened, review_queue::Lane::Color, &key).unwrap();
    assert_eq!(fresh.image.id, inspected.image.id);
    assert_eq!(fresh.image.pixels, inspected.image.pixels);
    assert!(review_queue::decide(root, pid, &fresh.ticket, Decision::Reject).is_ok());
}

#[test]
fn busy_cancel_expired_and_damaged_current_bytes_do_not_purge_or_change_owner() {
    let t = tempfile::tempdir().unwrap();
    let (project, draft, _, _, _) = readiness::mixed_sheet_fixture(t.path());
    let (root, pid) = (&project.root, project.info.id.as_str());
    let before = files(root);
    let shown = prepare(root, pid, &draft).unwrap();
    let lease = projects::lease(root, LOCK).unwrap();
    assert!(
        confirm(&shown, || panic!("busy lease admitted"))
            .err()
            .unwrap()
            .contains("busy")
    );
    drop(lease);
    assert_eq!(
        confirm(&shown, || Err("view retired".into()))
            .err()
            .unwrap(),
        "view retired"
    );
    let mut expired = prepare(root, pid, &draft).unwrap();
    expired.observed -= PREVIEW_AGE;
    assert_eq!(
        confirm(&expired, || panic!("expired preview admitted"))
            .err()
            .unwrap(),
        EXPIRED
    );
    assert_eq!(files(root), before);
    let original = draft.source.as_ref().unwrap().members(&draft.id)[0]
        .0
        .clone();
    fs::write(root.join(&original), b"broken exact project image").unwrap();
    assert!(jobs::get(root, pid, &draft.id).is_err());
    let damaged = without_index(root);
    let archived = confirm(&shown, || Ok(())).unwrap();
    assert!(
        jobs::backup_files(root).is_err(),
        "archive must not bypass normal backup custody"
    );
    let mut expired = list(root, pid).unwrap();
    expired.observed -= PREVIEW_AGE;
    assert_eq!(
        restore(&expired, &draft.id, || panic!("expired restore admitted"))
            .err()
            .unwrap(),
        EXPIRED
    );
    assert_eq!(without_index(root), damaged);
    let valid_book = fs::read(root.join(INDEX)).unwrap();
    let mut duplicate: Value = serde_json::from_slice(&valid_book).unwrap();
    let duplicate_record = duplicate["archivedDrafts"][0].clone();
    duplicate["archivedDrafts"]
        .as_array_mut()
        .unwrap()
        .push(duplicate_record);
    fs::write(root.join(INDEX), serde_json::to_vec(&duplicate).unwrap()).unwrap();
    assert!(list(root, pid).is_err());
    assert!(
        restore(&archived.archived, &draft.id, || panic!(
            "duplicate admitted"
        ))
        .is_err()
    );
    fs::write(root.join(INDEX), valid_book).unwrap();
    restore(&archived.archived, &draft.id, || Ok(())).unwrap();
    assert_eq!(without_index(root), damaged);
    assert!(
        jobs::get(root, pid, &draft.id).is_err(),
        "metadata restore never repairs damaged files"
    );
    assert_eq!(active(root, &draft.id).stage, draft.stage);
}

fn register(
    root: &Path,
    pid: &str,
    draft: &Draft,
    item: &Value,
    operation: uuid::Uuid,
    name: &str,
    digest: &str,
) -> Value {
    let args = json!({"projectId":pid,"id":draft.id,"itemId":item,
        "operationId":operation,"expectedRevision":catalog::revision(draft,pid,b"workflow"),
        "paths":[format!("production-model-inbox/{name}")],"expectedSha256":digest});
    module_return::register(root, pid, serde_json::from_value(args).unwrap()).unwrap()
}

#[test]
fn archived_owned_sources_remain_portable_and_active_another_job_can_register_and_write() {
    let t = tempfile::tempdir().unwrap();
    let (project, a, model) = readiness::module_fixture(t.path());
    let (root, pid) = (&project.root, project.info.id.as_str());
    let dir = root.join("production-model-inbox");
    fs::create_dir(&dir).unwrap();
    let bytes = fs::read(model).unwrap();
    let digest = format!("{:x}", Sha256::digest(&bytes));
    fs::write(dir.join("Return.glb"), &bytes).unwrap();
    let a_photo = photo_export::export(root, pid, &a).unwrap();
    let a_operation = a_photo.id.unwrap();
    let a_item = jobs::get(root, pid, &a.id).unwrap()["workflow"]["items"][0]["id"].clone();
    let a_source = register(root, pid, &a, &a_item, a_operation, "Return.glb", &digest);
    assert!(!a_source["source"]["id"].is_null());
    let published_photo = a_photo.directory.unwrap();
    let cached = pin_active(root, pid, &a).unwrap();
    let a_rev = catalog::revision(&a, pid, b"workflow");
    let managed_a = jobs::backup_files(root)
        .unwrap()
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let original = without_index(root);
    let a_archived = confirm(&prepare(root, pid, &a).unwrap(), || Ok(())).unwrap();
    assert_eq!(without_index(root), original);
    assert!(cached.recheck(root).is_err());
    assert!(photo_export::read(root, pid, &a.id, a_rev, &a_operation.to_string()).is_err());
    assert!(a_archived.active.is_empty());
    let src = t.path().join("front.png");
    let b = jobs::create_with_local_source(
        root,
        pid,
        a.name.clone(),
        "Same name, other ID".into(),
        Mode::PropSet,
        ImageMode::Manual,
        &src,
    )
    .unwrap();
    let b = jobs::set_stage(root, pid, &b, Stage::Composition).unwrap();
    let propose = |items| {
        catalog::submit(root,pid,serde_json::from_value(json!({
        "projectId":pid,"id":b.id,"expectedRevision":catalog::revision(&b,pid,b"workflow"),"items":items
    })).unwrap())
    };
    assert!(
        propose(json!([{"id":a_item,"name":"Other wall","route":"module","viewType":"wall"}]))
            .unwrap_err()
            .contains("another job")
    );
    propose(json!([{"name":"Other wall","route":"module","viewType":"wall"}])).unwrap();
    let b = catalog::review(root, pid, &active(root, &b.id), Decision::Accept).unwrap();
    let b = jobs::set_stage(root, pid, &b, Stage::Images).unwrap();
    let b = readiness::import_fixture_color(root, pid, &b, "Other wall", "image:front", &src, true);
    let b = readiness::import_fixture_color(root, pid, &b, "Other wall", "image:side", &src, true);
    let b = jobs::set_stage(root, pid, &b, Stage::Geometry).unwrap();
    let b_photo = photo_export::export(root, pid, &b).unwrap();
    let b_item = jobs::get(root, pid, &b.id).unwrap()["workflow"]["items"][0]["id"].clone();
    let b_source = register(
        root,
        pid,
        &b,
        &b_item,
        b_photo.id.unwrap(),
        "Return.glb",
        &digest,
    );
    assert_ne!(a_source["source"]["id"], b_source["source"]["id"]);
    let both_managed = jobs::backup_files(root)
        .unwrap()
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    assert!(
        managed_a
            .iter()
            .all(|(p, h)| both_managed.get(p) == Some(h))
    );
    let backup_dir = t.path().join("backups");
    fs::create_dir(&backup_dir).unwrap();
    let backup = project.backup(&backup_dir).unwrap();
    let portable = projects::Library::at(t.path().join("next"))
        .restore(&backup)
        .unwrap();
    let (other_root, other_id) = (&portable.root, portable.info.id.as_str());
    assert_ne!(other_id, pid);
    assert!(jobs::get(other_root, other_id, &a.id).is_err());
    assert!(jobs::get(other_root, other_id, &b.id).is_ok());
    assert_eq!(
        jobs::backup_files(other_root)
            .unwrap()
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
        both_managed
    );
    for (path, digest) in both_managed {
        assert_eq!(
            format!(
                "{:x}",
                Sha256::digest(fs::read(other_root.join(path)).unwrap())
            ),
            digest
        );
    }
    assert!(published_photo.is_dir());
    assert!(
        !other_root
            .join(published_photo.strip_prefix(root).unwrap())
            .exists()
    );
    let portable_archived = list(other_root, other_id).unwrap();
    restore(&portable_archived, &a.id, || Ok(())).unwrap();
    assert_eq!(active(other_root, &a.id).stage, Stage::Geometry);
    assert_eq!(active(other_root, &a.id).lifecycle_generation, 2);
    // Same exact old photo bytes are current after the original is restored,
    // but no pre-archive revision or approved Open can carry across.
    let shown = list(root, pid).unwrap();
    restore(&shown, &a.id, || Ok(())).unwrap();
    assert!(cached.recheck(root).is_err());
    assert!(pin_active(root, pid, &a).is_err());
    assert!(photo_export::read(root, pid, &a.id, a_rev, &a_operation.to_string()).is_err());
    let newest = active(root, &a.id);
    let photo = photo_export::read(
        root,
        pid,
        &a.id,
        catalog::revision(&newest, pid, b"workflow"),
        &a_operation.to_string(),
    )
    .unwrap();
    assert_eq!(photo["current"], true);
    assert_eq!(active(root, &b.id), b);
}
