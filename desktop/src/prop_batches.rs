//! Saved, local groups of independent manual Prop jobs.
use crate::{
    asset_jobs::{self, Job},
    asset_layout::publish_package,
    assets_catalog::{self, Asset, Catalog, Kind},
    characters::valid_digest,
    projects,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_BATCHES: usize = 64;
pub const MAX_MEMBERS: usize = 8;
const MAX_PACKAGE_SOURCE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub asset_id: String,
    pub job_id: String,
    pub source_sha256: String,
    pub baseline_sha256: String,
}

impl Member {
    pub fn from_job(asset: &Asset, job: &Job) -> Self {
        Self {
            asset_id: asset.id.clone(),
            job_id: job.id.clone(),
            source_sha256: job.reference.image.sha256.clone(),
            baseline_sha256: job.baseline_sha256.clone(),
        }
    }

    pub fn valid(&self) -> bool {
        assets_catalog::valid_id(&self.asset_id)
            && asset_jobs::valid_id(&self.job_id)
            && valid_digest(&self.source_sha256)
            && valid_digest(&self.baseline_sha256)
    }

    pub fn resolve<'a>(&self, catalog: &'a Catalog) -> Result<(&'a Asset, &'a Job), String> {
        let card = catalog
            .get(&self.asset_id)
            .filter(|a| a.kind == Kind::Prop)
            .ok_or("Target card is missing or is no longer a prop.")?;
        let job = card
            .prop_jobs
            .iter()
            .find(|j| {
                j.id == self.job_id
                    && j.reference.image.sha256 == self.source_sha256
                    && j.baseline_sha256 == self.baseline_sha256
            })
            .ok_or("The saved job or its pinned input changed.")?;
        Ok((card, job))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub id: String,
    pub name: String,
    pub members: Vec<Member>,
}

impl Batch {
    pub fn valid(&self) -> bool {
        let mut cards = BTreeSet::new();
        self.id
            .strip_prefix("prop-batch-")
            .is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            && !self.name.trim().is_empty()
            && self.name.chars().count() <= 80
            && !self.name.chars().any(char::is_control)
            && self.members.len() <= MAX_MEMBERS
            && self
                .members
                .iter()
                .all(|r| r.valid() && cards.insert(&r.asset_id))
    }

    pub fn new(root: &Path, name: &str) -> Result<Self, String> {
        let token = tempfile::Builder::new()
            .prefix("prop-batch-")
            .rand_bytes(12)
            .tempfile_in(root)
            .map_err(|e| e.to_string())?;
        let id = token
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid batch ID.")?;
        let batch = Self {
            id: id.into(),
            name: name.trim().into(),
            members: vec![],
        };
        if !batch.valid() {
            return Err("Enter a batch name of 1–80 characters.".into());
        }
        Ok(batch)
    }
}

/// Exports an all-or-nothing package of independent inputs; zero Review writes.
pub fn export(
    root: &Path,
    project: &str,
    expected: &Batch,
    parent: &Path,
) -> Result<PathBuf, String> {
    let (canonical, info) = projects::inspect_project(root)?;
    if canonical != root || info.id != project {
        return Err("This prop batch belongs to another project.".into());
    }
    if !expected.valid() || expected.members.len() < 2 {
        return Err("Choose 2–8 saved jobs, one per prop card.".into());
    }
    let dest = projects::directory(parent)?;
    if projects::reserved_storage(&dest) {
        return Err("Choose a destination outside projects and backups.".into());
    }
    let catalog = || -> Result<Catalog, String> {
        Catalog::from_stream(projects::open_regular_member(
            root,
            Path::new(assets_catalog::INDEX),
        )?)
    };
    let assets = catalog()?;
    if assets.prop_batches.iter().find(|b| b.id == expected.id) != Some(expected) {
        return Err("The prop batch changed. Reopen it before exporting.".into());
    }
    let mut total_source_bytes = 0u64;
    let mut members = vec![];
    for m in &expected.members {
        let (card, job) = m
            .resolve(&assets)
            .map_err(|e| format!("{} · {}: {e}", m.asset_id, m.job_id))?;
        let review = asset_jobs::load_review(root, &card.id)?;
        asset_jobs::check_baseline(&review, &job.baseline_sha256)
            .map_err(|e| format!("{} · {}: {e}", card.name, card.id))?;
        let file = job.reference.image.path(root);
        let path = file.strip_prefix(root).map_err(|e| e.to_string())?;
        let f = projects::open_regular_member(root, path)?;
        total_source_bytes = total_source_bytes
            .checked_add(f.metadata().map_err(|e| e.to_string())?.len())
            .ok_or("Batch source images are too large.")?;
        if total_source_bytes > MAX_PACKAGE_SOURCE_BYTES {
            return Err("Batch source images exceed 512 MiB.".into());
        }
        members.push((card, job, review));
    }

    let stage = tempfile::Builder::new()
        .prefix(".Prop-Batch-")
        .rand_bytes(12)
        .tempdir_in(&dest)
        .map_err(|e| e.to_string())?;
    let mut mapping = Vec::new();
    for (index, (card, job, _)) in members.iter().enumerate() {
        let key = format!("{:02}-{}", index + 1, card.id);
        let source_folder = asset_jobs::export(root, project, &card.id, job, stage.path())
            .map_err(|e| format!("{} · {}: {e}", card.name, card.id))?;
        let folder = stage.path().join(&key);
        fs::rename(source_folder, &folder).map_err(|e| e.to_string())?;
        let return_dir = folder.join("return");
        fs::create_dir(&return_dir).map_err(|e| e.to_string())?;
        if cfg!(unix) {
            // File payloads were synced by the single-job exporter.
            #[cfg(unix)]
            fs::File::open(&folder)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
        }
        mapping.push(serde_json::json!({
            "assetId": card.id, "assetName": card.name, "jobId": job.id, "title": job.title,
            "sourceFile": format!("{key}/source.{}", job.reference.image.extension),
            "sourceSha256": job.reference.image.sha256, "baselineCurrentSha256": job.baseline_sha256,
            "handoff": format!("{key}/handoff.json"),
            "suggestedReturn": format!("{key}/return/model.glb"),
        }));
    }
    let manifest = serde_json::json!({
        "format": 1, "kind": "manual-prop-batch", "projectId": project,
        "batchId": expected.id, "name": expected.name, "manualOnly": true, "members": mapping,
    });
    let text = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(stage.path().join("batch.json"))
        .map_err(|e| e.to_string())?;
    out.write_all(&text)
        .and_then(|_| out.sync_all())
        .map_err(|e| e.to_string())?;
    drop(out);

    // Check the whole snapshot before making the outer folder visible.
    let _catalog_lock = assets.lock(root)?;
    let mut review_locks = vec![];
    for (card, job, snapshot) in members {
        let review = asset_jobs::load_review(root, &card.id)?;
        if &review != &snapshot {
            return Err(format!(
                "Review changed during packaging: {} · {}",
                card.name, card.id
            ));
        }
        review_locks.push(review.lock(&card.path(root))?);
        asset_jobs::check_baseline(&review, &job.baseline_sha256)?;
    }
    publish_package(stage, &dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gallery::Gallery, projects::Library};
    use image::{Rgba, RgbaImage};

    #[test]
    fn exact_same_name_jobs_export_together_or_not_at_all() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("data"));
        let project = lib.create("Two props").unwrap();
        let other = lib.create("Other project").unwrap();
        let root = &project.root;
        let output = temp.path().join("out");
        fs::create_dir(&output).unwrap();
        let mut catalog = Catalog::default();
        let mut members = vec![];
        for i in 0..3 {
            let path = temp.path().join(format!("reference-{i}.png"));
            RgbaImage::from_pixel(32, 24, Rgba([i as u8 * 80, 60, 120, 255]))
                .save(&path)
                .unwrap();
            let (g, id) = Gallery::open(root)
                .unwrap()
                .import(root, None, &[path], Some("Lantern"), None)
                .unwrap();
            let src = g.get(&id).unwrap();
            let (next, review) = catalog
                .add(root, "Lantern.glb", Kind::Prop, &[i as u8, 33])
                .unwrap();
            let aid = next.active.clone().unwrap();
            let (next, _) = g
                .attach_to_asset(root, &next, &id, src.revision, &src.images[0].sha256, &aid)
                .unwrap();
            let card = next.get(&aid).unwrap();
            let reference = &card.gallery_references[0];
            let title = format!("Trim {i}");
            let (next, _) = next
                .start_prop_job(
                    root,
                    &aid,
                    reference,
                    review.current.as_ref().unwrap().id(),
                    &title,
                    "Retain its original shape",
                )
                .unwrap();
            let card = next.get(&aid).unwrap();
            members.push(Member::from_job(card, &card.prop_jobs[0]));
            catalog = next;
        }
        let (created, id) = catalog.new_prop_batch(root, "Lantern batch").unwrap();
        assert!(
            export(
                root,
                &project.info.id,
                created.prop_batches.last().unwrap(),
                &output
            )
            .is_err()
        );
        let next = created
            .toggle_prop_batch_member(root, &id, members[0].clone())
            .unwrap();
        assert!(
            created
                .toggle_prop_batch_member(root, &id, members[1].clone())
                .is_err()
        );
        let next = next
            .toggle_prop_batch_member(root, &id, members[1].clone())
            .unwrap();
        let next = next
            .toggle_prop_batch_member(root, &id, members[2].clone())
            .unwrap();
        let full = next.prop_batches.last().unwrap().clone();
        assert!(export(root, &other.info.id, &full, &output).is_err());
        let (bad, job) = members[2].resolve(&next).unwrap();
        let original = job.reference.image.path(root);
        let source = fs::read(&original).unwrap();
        fs::write(&original, b"wrong bytes").unwrap();
        assert!(export(root, &project.info.id, &full, &output).is_err());
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0); // after two valid earlier members
        fs::write(&original, source).unwrap();
        let before = asset_jobs::load_review(root, &bad.id).unwrap();
        let (pending, _) = before
            .stage(&bad.path(root), "model.glb", b"pending new bytes")
            .unwrap();
        assert!(
            export(root, &project.info.id, &full, &output)
                .unwrap_err()
                .contains("pending Candidate")
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
        assert_eq!(asset_jobs::load_review(root, &bad.id).unwrap(), pending);

        let next = next
            .toggle_prop_batch_member(root, &id, members[2].clone())
            .unwrap();
        assert!(export(root, &project.info.id, &full, &output).is_err()); // stale batch
        let restored = lib.restore(&lib.backup(&project, None).unwrap()).unwrap();
        let assets = Catalog::open(&restored.root).unwrap();
        let saved = assets.prop_batches.last().unwrap();
        assert_eq!(saved, next.prop_batches.last().unwrap());
        assert_eq!(saved.members, members[..2]);
        assert!(export(&restored.root, &project.info.id, saved, &output).is_err());
        let package = export(&restored.root, &restored.info.id, saved, &output).unwrap();
        let map: serde_json::Value =
            serde_json::from_slice(&fs::read(package.join("batch.json")).unwrap()).unwrap();
        assert_eq!(map["projectId"], restored.info.id);
        assert_eq!(map["members"].as_array().unwrap().len(), 2);
        for (i, row) in map["members"].as_array().unwrap().iter().enumerate() {
            let member = &members[i];
            assert_eq!(row["assetId"], member.asset_id);
            assert_eq!(row["jobId"], member.job_id);
            assert_eq!(row["baselineCurrentSha256"], member.baseline_sha256);
            let (_, approved_job) = member.resolve(&assets).unwrap();
            assert_eq!(
                fs::read(package.join(row["sourceFile"].as_str().unwrap())).unwrap(),
                fs::read(approved_job.reference.image.path(root)).unwrap()
            );
            let return_path = package.join(row["suggestedReturn"].as_str().unwrap());
            assert!(return_path.parent().unwrap().is_dir() && !return_path.exists());
        }
        assert_eq!(fs::read_dir(output).unwrap().count(), 1);

        use crate::prop_return_map::{State, scan};
        let run = || scan(&restored.root, &restored.info.id, saved, &package).unwrap();
        let initial = run();
        assert!(initial.rows.iter().all(|r| r.state == State::Missing));
        assert!(scan(&project.root, &project.info.id, saved, &package).is_err());
        let file = |i: usize| package.join(&initial.rows[i].relative_return);
        fs::write(file(0), crate::glb::test_triangle(1)).unwrap();
        let one = run();
        assert!(matches!(
            one.rows[0].state,
            State::Ready { triangles: 1, .. }
        ));
        assert_eq!(one.rows[1].state, State::Missing);
        fs::copy(file(0), file(1)).unwrap();
        assert!(
            run()
                .rows
                .iter()
                .all(|r| matches!(&r.state, State::Blocked(msg) if msg.contains("Identical")))
        );
        fs::write(file(1), crate::glb::test_triangle(0)).unwrap();
        assert!(
            run()
                .rows
                .iter()
                .all(|r| matches!(&r.state, State::Ready { .. }))
        );

        let manifest = package.join("batch.json");
        let bytes = fs::read(&manifest).unwrap();
        let mut wrong = map.clone();
        wrong["members"][1]["suggestedReturn"] = serde_json::json!("../another-project/model.glb");
        fs::write(&manifest, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(matches!(&run().rows[1].state, State::Invalid(msg) if msg.contains("fixed paths")));
        fs::write(&manifest, bytes).unwrap();
        let manifest_at = |i: usize| package.join(map["members"][i]["handoff"].as_str().unwrap());
        let second_note = fs::read(manifest_at(1)).unwrap();
        fs::copy(manifest_at(0), manifest_at(1)).unwrap();
        assert!(
            matches!(&run().rows[1].state, State::Invalid(msg) if msg.contains("different source"))
        );
        fs::write(manifest_at(1), second_note).unwrap();

        #[cfg(unix)]
        {
            fs::remove_file(file(1)).unwrap();
            std::os::unix::fs::symlink(file(0), file(1)).unwrap();
            assert!(matches!(&run().rows[1].state, State::Invalid(msg) if msg.contains("linked")));
            fs::remove_file(file(1)).unwrap();
            fs::write(file(1), crate::glb::test_triangle(0)).unwrap();
        }
        let first = &saved.members[0].asset_id;
        let second = &saved.members[1].asset_id;
        let one_before = asset_jobs::load_review(&restored.root, first).unwrap();
        let pending = asset_jobs::load_review(&restored.root, second)
            .unwrap()
            .stage(
                &assets.get(second).unwrap().path(&restored.root),
                "model.glb",
                b"unrelated pending",
            )
            .unwrap()
            .0;
        let checked = run();
        assert!(matches!(checked.rows[0].state, State::Ready { .. }));
        assert!(
            matches!(&checked.rows[1].state, State::Blocked(msg) if msg.contains("pending Candidate"))
        );
        assert_eq!(
            asset_jobs::load_review(&restored.root, first).unwrap(),
            one_before
        );
        assert_eq!(
            asset_jobs::load_review(&restored.root, second).unwrap(),
            pending
        );
        let submit = |s: &crate::prop_return_map::Scan, index| {
            s.submit(&restored.root, &restored.info.id, index)
        };
        assert!(submit(&checked, 1).is_err());
        assert!(checked.submit(&project.root, &project.info.id, 0).is_err());
        let approved_bytes = fs::read(file(0)).unwrap();
        let substitute = crate::glb::test_triangle(0);
        assert_eq!(approved_bytes.len(), substitute.len());
        fs::write(file(0), &substitute).unwrap();
        assert!(submit(&checked, 0).err().unwrap().contains("GLB changed"));
        fs::write(file(0), &approved_bytes).unwrap();

        // A newly duplicated sibling, even one whose review was blocked.
        fs::copy(file(0), file(1)).unwrap();
        assert!(submit(&checked, 0).err().unwrap().contains("Identical"));
        fs::write(file(1), &substitute).unwrap();

        let map_bytes = fs::read(&manifest).unwrap();
        let mut changed_map = map_bytes.clone();
        changed_map.push(b' '); // exactly the same JSON, but not the same scan
        fs::write(&manifest, changed_map).unwrap();
        assert!(submit(&checked, 0).err().unwrap().contains("map changed"));
        fs::write(&manifest, map_bytes).unwrap();

        let original = fs::read(manifest_at(0)).unwrap();
        let mut changed_handoff = original.clone();
        changed_handoff.push(b' ');
        fs::write(manifest_at(0), changed_handoff).unwrap();
        assert!(
            submit(&checked, 0)
                .err()
                .unwrap()
                .contains("handoff or target")
        );
        fs::write(manifest_at(0), original).unwrap();

        #[cfg(unix)]
        {
            fs::remove_file(file(0)).unwrap();
            std::os::unix::fs::symlink(file(1), file(0)).unwrap();
            assert!(submit(&checked, 0).is_err());
            fs::remove_file(file(0)).unwrap();
            fs::write(file(0), &approved_bytes).unwrap();
        }

        let first_card_path = assets.get(first).unwrap().path(&restored.root);
        let another_pending = one_before
            .stage(
                &first_card_path,
                "already-pending.glb",
                b"standalone alternative",
            )
            .unwrap()
            .0;
        assert!(
            submit(&checked, 0)
                .err()
                .unwrap()
                .contains("pending Candidate")
        );
        assert_eq!(
            asset_jobs::load_review(&restored.root, first).unwrap(),
            another_pending
        );
        another_pending.keep(&first_card_path).unwrap();

        assert_eq!(
            asset_jobs::load_review(&restored.root, first).unwrap(),
            one_before
        );
        assert_eq!(
            asset_jobs::load_review(&restored.root, second).unwrap(),
            pending
        );
        let (after, scene) = submit(&run(), 0).unwrap();
        assert_eq!(after.current, one_before.current);
        assert_eq!(after.previous, one_before.previous);
        let candidate = after.candidate.as_ref().unwrap();
        let origin = candidate.prop_return.as_ref().unwrap();
        assert_eq!(origin.project_id, restored.info.id);
        assert_eq!(origin.asset_id, *first);
        assert_eq!(origin.job_id, saved.members[0].job_id);
        assert_eq!(origin.source_sha256, saved.members[0].source_sha256);
        assert_eq!(origin.baseline_sha256, saved.members[0].baseline_sha256);
        assert_eq!(
            fs::read(candidate.path(&first_card_path)).unwrap(),
            approved_bytes
        );
        assert_eq!(scene.bytes.as_slice(), approved_bytes);
        assert_eq!(
            asset_jobs::load_review(&restored.root, first).unwrap(),
            after
        );
        assert_eq!(
            asset_jobs::load_review(&restored.root, second).unwrap(),
            pending
        );
        assert!(submit(&checked, 0).is_err()); // never replace the first Candidate
        assert_eq!(Catalog::open(&restored.root).unwrap(), assets);
    }
}
