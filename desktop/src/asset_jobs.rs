//! Local manual prop work. No provider, automation, or review writes.
use crate::{
    asset_layout::publish_package,
    assets_catalog::{Catalog, Kind},
    characters::valid_digest,
    gallery::AssetReference,
    projects,
    workspace::{self, Review},
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub reference: AssetReference,
    pub baseline_sha256: String,
}

pub const MAX_JOBS: usize = 16;
const MAX_ORIGINAL: u64 = 128 * 1024 * 1024;

pub fn validate_brief(title: &str, goal: &str) -> Result<(), String> {
    if !label(title, 80) || !label(goal, 1200) {
        return Err("Enter a title (1–80 characters) and a goal (1–1200 characters), without control characters.".into());
    }
    Ok(())
}

fn label(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= limit && !s.chars().any(char::is_control)
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("prop-job-")
        .is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl Job {
    pub(crate) fn valid(&self) -> bool {
        valid_id(&self.id)
            && validate_brief(&self.title, &self.goal).is_ok()
            && self.reference.valid()
            && valid_digest(&self.baseline_sha256)
    }

    pub(crate) fn matches_revision(&self, asset_id: &str, revision: &workspace::Revision) -> bool {
        revision.prop_return.as_ref().is_some_and(|o| {
            o.asset_id == asset_id
                && o.job_id == self.id
                && o.source_sha256 == self.reference.image.sha256
                && o.baseline_sha256 == self.baseline_sha256
        })
    }

    pub(crate) fn create(
        root: &Path,
        title: &str,
        goal: &str,
        reference: AssetReference,
        baseline_sha256: String,
    ) -> Result<Self, String> {
        validate_brief(title, goal)?;
        let token = tempfile::Builder::new()
            .prefix("prop-job-")
            .rand_bytes(12)
            .tempfile_in(root)
            .map_err(|e| e.to_string())?;
        let id = token
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid job ID.")?;
        let job = Self {
            id: id.into(),
            title: title.trim().into(),
            goal: goal.trim().into(),
            reference,
            baseline_sha256,
        };
        if !job.valid() {
            return Err("Invalid prop job.".into());
        }
        Ok(job)
    }
}

pub(crate) fn load_review(root: &Path, asset: &str) -> Result<Review, String> {
    if !crate::assets_catalog::valid_id(asset) {
        return Err("Invalid target card ID.".into());
    }
    Review::from_stream(projects::open_regular_member(
        root,
        &Path::new("assets").join(asset).join(workspace::INDEX),
    )?)
}

pub(crate) fn check_baseline(review: &Review, expected: &str) -> Result<(), String> {
    if review.candidate.is_some() || !review.current.as_ref().is_some_and(|r| r.id() == expected) {
        return Err("Target Current changed or has a pending Candidate. Resolve review before starting a new handoff.".into());
    }
    Ok(())
}

pub(crate) fn verify_target_bytes(root: &Path, asset: &str, digest: &str) -> Result<(), String> {
    if !crate::assets_catalog::valid_id(asset) || !valid_digest(digest) {
        return Err("Invalid target card revision.".into());
    }
    let file = projects::open_regular_member(
        root,
        &Path::new("assets")
            .join(asset)
            .join("objects")
            .join(format!("{digest}.glb")),
    )?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0
        || len > 384 * 1024 * 1024
        || projects::stream(file, std::io::sink(), len)?.1 != digest
    {
        return Err("The target Current file did not match its saved checksum.".into());
    }
    Ok(())
}

pub(crate) fn check_reference(root: &Path, reference: &AssetReference) -> Result<(), String> {
    for (index, (file, expected)) in reference.backup_files(root).into_iter().enumerate() {
        check_reference_member(root, &file, expected, index == 0)?;
    }
    Ok(())
}

pub(crate) fn check_reference_member(
    root: &Path,
    file: &Path,
    expected: &str,
    original: bool,
) -> Result<(), String> {
    let path = file.strip_prefix(root).map_err(|e| e.to_string())?;
    let f = projects::open_regular_member(root, path)?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let limit = if original {
        MAX_ORIGINAL
    } else {
        8 * 1024 * 1024
    };
    if len == 0 || len > limit || projects::stream(f, std::io::sink(), len)?.1 != expected {
        return Err("The job reference no longer matches its saved checksum.".into());
    }
    Ok(())
}

pub fn export(
    root: &Path,
    project_id: &str,
    asset_id: &str,
    expected: &Job,
    parent: &Path,
) -> Result<PathBuf, String> {
    let (real, info) = projects::inspect_project(root)?;
    if real != root || info.id != project_id {
        return Err("The prop job belongs to another project.".into());
    }
    let output = projects::directory(parent)?;
    if projects::reserved_storage(&output) {
        return Err("Choose a destination outside projects and backups.".into());
    }
    if !expected.valid() {
        return Err("Invalid prop job.".into());
    }
    let catalog = || -> Result<Catalog, String> {
        Catalog::from_stream(projects::open_regular_member(
            root,
            Path::new(crate::assets_catalog::INDEX),
        )?)
    };
    let assets = catalog()?;
    let card = assets
        .get(asset_id)
        .ok_or("Target prop card no longer exists.")?;
    if card.kind != Kind::Prop || !card.prop_jobs.contains(expected) {
        return Err("The selected prop job changed. Reopen its asset card.".into());
    }
    let review = load_review(root, asset_id)?;
    check_baseline(&review, &expected.baseline_sha256)?;
    verify_target_bytes(root, asset_id, &expected.baseline_sha256)?;
    check_reference(root, &expected.reference)?;
    let staged = tempfile::Builder::new()
        .prefix(".Prop-Handoff-")
        .rand_bytes(12)
        .tempdir_in(&output)
        .map_err(|e| e.to_string())?;
    let original = &expected.reference.image;
    let input = original.path(root);
    let rel = input.strip_prefix(root).map_err(|e| e.to_string())?;
    let file = projects::open_regular_member(root, rel)?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size == 0 || size > MAX_ORIGINAL {
        return Err("The original exceeds the handoff limit.".into());
    }
    let source_file = format!("source.{}", original.extension);
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(staged.path().join(&source_file))
        .map_err(|e| e.to_string())?;
    let (_, hash) = projects::stream(file, &mut dst, size)?;
    dst.sync_all().map_err(|e| e.to_string())?;
    drop(dst);
    let saved = projects::open_regular_member(staged.path(), Path::new(&source_file))?;
    if hash != original.sha256 || projects::stream(saved, std::io::sink(), size)?.1 != hash {
        return Err("The exported original did not match the saved Gallery image.".into());
    }
    let manifest = serde_json::json!({
        "format": 1, "kind": "manual-prop-handoff",
        "projectId": project_id, "assetId": asset_id, "assetName": card.name,
        "jobId": expected.id, "title": expected.title, "goal": expected.goal,
        "baselineCurrentSha256": expected.baseline_sha256,
        "source": {"file": source_file, "sha256": hash, "bytes": size,
            "conceptId": expected.reference.concept_id, "conceptRevision": expected.reference.concept_revision},
        "manualOnly": true,
    });
    let text = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let mut manifest_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(staged.path().join("handoff.json"))
        .map_err(|e| e.to_string())?;
    manifest_file
        .write_all(&text)
        .and_then(|_| manifest_file.sync_all())
        .map_err(|e| e.to_string())?;
    drop(manifest_file);
    if catalog()?
        .get(asset_id)
        .is_none_or(|a| a.kind != Kind::Prop || !a.prop_jobs.contains(expected))
    {
        return Err("Target prop job changed during export.".into());
    }
    let latest = load_review(root, asset_id)?;
    let _review_lock = latest.lock(&card.path(root))?;
    check_baseline(&latest, &expected.baseline_sha256)?;
    publish_package(staged, &output)
}

pub(crate) fn return_glb(
    root: &Path,
    project_id: &str,
    asset_id: &str,
    job: &Job,
    file: &Path,
) -> Result<(Review, crate::glb::Scene), String> {
    let (real, info) = projects::inspect_project(root)?;
    if real != root || info.id != project_id {
        return Err("The job belongs to another project.".into());
    }
    if !job.valid() {
        return Err("Invalid prop job.".into());
    }
    let catalog = Catalog::from_stream(projects::open_regular_member(
        root,
        Path::new(crate::assets_catalog::INDEX),
    )?)?;
    let card = catalog
        .get(asset_id)
        .filter(|c| c.kind == Kind::Prop && c.prop_jobs.contains(job))
        .ok_or("The job does not belong to the selected prop card.")?;
    let review = load_review(root, asset_id)?;
    check_baseline(&review, &job.baseline_sha256)?;
    check_reference(root, &job.reference)?;
    verify_target_bytes(root, asset_id, &job.baseline_sha256)?;
    if !file.is_absolute()
        || !file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
    {
        return Err("Choose an absolute path to a self-contained GLB.".into());
    }
    let source = std::fs::symlink_metadata(file).map_err(|e| format!("Cannot read GLB: {e}"))?;
    if !source.is_file() || !projects::ordinary(&source) {
        return Err("Choose a regular GLB file, not a link.".into());
    }
    let scene = load_static_return(
        file.to_path_buf(),
        std::fs::File::open(file).map_err(|e| e.to_string())?,
    )?;
    let _catalog_lock = catalog.lock(root)?;
    let latest = load_review(root, asset_id)?;
    if latest != review {
        return Err("Review changed while checking the returned GLB. Reopen this job.".into());
    }
    let origin = workspace::PropReturn {
        project_id: project_id.into(),
        asset_id: asset_id.into(),
        job_id: job.id.clone(),
        source_sha256: job.reference.image.sha256.clone(),
        baseline_sha256: job.baseline_sha256.clone(),
    };
    let next = latest.stage_prop_candidate(&card.path(root), &scene.name, &scene.bytes, origin)?;
    Ok((next, scene))
}

pub(crate) fn load_static_return(
    source: PathBuf,
    file: std::fs::File,
) -> Result<crate::glb::Scene, String> {
    let scene = crate::glb::load_stream(source, file, None)?;
    validate_static_return(scene)
}

pub(crate) fn load_verified_static_return(
    source: PathBuf,
    file: std::fs::File,
    digest: &str,
) -> Result<crate::glb::Scene, String> {
    validate_static_return(crate::glb::load_verified_stream(source, file, digest)?)
}

fn validate_static_return(scene: crate::glb::Scene) -> Result<crate::glb::Scene, String> {
    let document = gltf::Gltf::from_slice(&scene.bytes).map_err(|e| e.to_string())?;
    if document.document.skins().len() != 0
        || document.document.animations().len() != 0
        || document.document.extensions_required().next().is_some()
    {
        return Err("Manual prop return supports static GLB without rigs, animation or required extensions.".into());
    }
    Ok(scene)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{assets_catalog, gallery::Gallery, projects::Library};
    use image::{Rgba, RgbaImage};
    use std::fs;

    #[test]
    fn exact_job_handoff_survives_selection_and_restore_and_rejects_stale_current() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::at(temp.path().join("data"));
        let project = lib.create("Manual work").unwrap();
        let second = lib.create("Independent").unwrap();
        let root = &project.root;
        let (assets, first_review) = Catalog::default()
            .add(root, "Lantern.glb", Kind::Prop, b"known current")
            .unwrap();
        let first = assets.active.clone().unwrap();
        let (catalog, decoy_review) = assets
            .add(root, "Lantern.glb", Kind::Prop, b"another current")
            .unwrap();
        let decoy = catalog.active.clone().unwrap();
        let files = ["front.png", "side.png"].map(|name| temp.path().join(name));
        for (i, p) in files.iter().enumerate() {
            RgbaImage::from_pixel(32, 24, Rgba([148, 87, i as u8, 255]))
                .save(p)
                .unwrap();
        }
        let (gallery, concept) = Gallery::open(root)
            .unwrap()
            .import(root, None, &files, Some("Lantern"), None)
            .unwrap();
        let g = gallery.get(&concept).unwrap();
        let (c, _) = gallery
            .attach_to_asset(
                root,
                &catalog,
                &concept,
                g.revision,
                &g.images[0].sha256,
                &first,
            )
            .unwrap();
        let (c, _) = gallery
            .attach_to_asset(root, &c, &concept, g.revision, &g.images[1].sha256, &first)
            .unwrap();
        let reference = &c.get(&first).unwrap().gallery_references[0];
        let sha = first_review.current.as_ref().unwrap().id();
        let create = |catalog: &Catalog| {
            catalog.start_prop_job(
                root,
                &first,
                reference,
                sha,
                "Lantern B",
                "More readable metal trim",
            )
        };
        let (d, id) = create(&c).unwrap();
        assert!(create(&c).is_err());
        assert_eq!(create(&d).unwrap(), (d.clone(), id.clone()));
        let job = d.get(&first).unwrap().prop_jobs[0].clone();
        assert_eq!(d.active.as_deref(), Some(decoy.as_str()));
        assert!(d.get(&decoy).unwrap().prop_jobs.is_empty());

        let g2 = gallery
            .remove_image(root, &concept, &g.images[0].sha256)
            .unwrap();
        assert_eq!(g2.get(&concept).unwrap().images.len(), 1);
        let reopened = Catalog::open(root).unwrap();
        assert_eq!(reopened.get(&first).unwrap().prop_jobs[0], job);
        let output = temp.path().join("out");
        fs::create_dir(&output).unwrap();
        assert!(export(root, &project.info.id, &decoy, &job, &output).is_err());
        assert!(export(root, &second.info.id, &first, &job, &output).is_err());
        assert!(export(root, &project.info.id, &first, &job, root).is_err());
        let delivery = export(root, &project.info.id, &first, &job, &output).unwrap();
        assert_eq!(
            fs::read(delivery.join("source.png")).unwrap(),
            fs::read(&files[0]).unwrap()
        );
        let meta: serde_json::Value =
            serde_json::from_slice(&fs::read(delivery.join("handoff.json")).unwrap()).unwrap();
        assert_eq!(meta["assetId"], first);
        assert_eq!(meta["jobId"], id);
        assert_eq!(meta["baselineCurrentSha256"], sha);
        assert_eq!(load_review(root, &decoy).unwrap(), decoy_review);
        assert_eq!(load_review(root, &first).unwrap(), first_review);
        assert!(
            assets_catalog::Catalog::open(&second.root)
                .unwrap()
                .entries
                .is_empty()
        );

        let restored = lib.restore(&lib.backup(&project, None).unwrap()).unwrap();
        assert_ne!(restored.info.id, project.info.id);
        let saved = Catalog::open(&restored.root)
            .unwrap()
            .get(&first)
            .unwrap()
            .prop_jobs[0]
            .clone();
        assert_eq!(saved, job);
        assert!(export(&restored.root, &project.info.id, &first, &saved, &output).is_err());
        assert!(export(&restored.root, &restored.info.id, &first, &saved, &output).is_ok());

        let current_path = reopened.get(&first).unwrap().path(root);
        let (pending, _) = first_review
            .stage(&current_path, "same-filename.glb", b"new candidate")
            .unwrap();
        assert!(
            export(root, &project.info.id, &first, &job, &output)
                .unwrap_err()
                .contains("pending Candidate")
        );
        let returned = temp.path().join("model.glb");
        fs::write(&returned, crate::glb::test_triangle(1)).unwrap();
        let same_name = temp.path().join("alternate");
        fs::create_dir(&same_name).unwrap();
        let malformed = same_name.join("model.glb");
        fs::write(&malformed, b"wrong model").unwrap();
        assert!(
            return_glb(root, &project.info.id, &first, &job, &returned)
                .err()
                .unwrap()
                .contains("pending Candidate")
        );
        assert_eq!(load_review(root, &first).unwrap(), pending);
        pending.keep(&current_path).unwrap();
        assert!(return_glb(root, &project.info.id, &decoy, &job, &returned).is_err());
        assert!(return_glb(root, &second.info.id, &first, &job, &returned).is_err());
        assert!(return_glb(root, &project.info.id, &first, &job, &malformed).is_err());
        assert_eq!(load_review(root, &first).unwrap(), first_review);
        let (review, scene) = return_glb(root, &project.info.id, &first, &job, &returned).unwrap();
        assert_eq!(scene.triangles, 1);
        assert_eq!(review.current, first_review.current);
        assert_eq!(review.previous, first_review.previous);
        let candidate = review.candidate.as_ref().unwrap();
        assert_eq!(candidate.name, "model.glb");
        assert_eq!(
            candidate.prop_return.as_ref().unwrap().source_sha256,
            g.images[0].sha256
        );
        assert_eq!(candidate.prop_return.as_ref().unwrap().job_id, job.id);
        assert_eq!(candidate.prop_return.as_ref().unwrap().asset_id, first);
        assert_eq!(
            candidate.prop_return.as_ref().unwrap().project_id,
            project.info.id
        );
        assert_eq!(
            fs::read(candidate.path(&current_path)).unwrap(),
            fs::read(&returned).unwrap()
        );
        assert_eq!(load_review(root, &first).unwrap(), review);
        let copy = lib.restore(&lib.backup(&project, None).unwrap()).unwrap();
        assert_eq!(load_review(&copy.root, &first).unwrap(), review);
        assert!(return_glb(root, &project.info.id, &first, &job, &returned).is_err());
        let approved = review.accept(&current_path).unwrap();
        assert_eq!(approved.current.as_ref(), Some(candidate));
        assert_eq!(approved.previous, first_review.current);
        assert!(return_glb(root, &project.info.id, &first, &job, &returned).is_err());
        assert_eq!(load_review(root, &decoy).unwrap(), decoy_review);
    }
}
