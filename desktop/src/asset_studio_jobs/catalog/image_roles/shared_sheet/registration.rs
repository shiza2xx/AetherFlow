//! A shared model belongs to the whole job, not the first tile or a
//! per-module review slot. Registration never creates a review candidate.
use super::super::model_inbox::{InboxGlb, LocalGlb, exact_uuid, geometry, lock_geometry};
use super::submission::SheetBinding;
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(crate) const MODEL_STORE: &str = "asset-studio-shared-model-sources";

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Models(Vec<Model>);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Model {
    id: Uuid,
    job_id: String,
    sheet_artifact_id: Uuid,
    sheet_hash: String,
    sheet_input_fingerprint: String,
    pub(super) sha256: String,
    pub(super) bytes: u64,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fbx: Option<OriginalFbx>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    obj: Option<OriginalObj>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zip: Option<OriginalZip>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OriginalFbx {
    name: String,
    sha256: String,
    bytes: u64,
}
impl OriginalFbx {
    fn valid(&self) -> bool {
        valid_digest(&self.sha256)
            && (1..=crate::production::STATIC_FBX_BYTES).contains(&self.bytes)
            && crate::production::inbox_model_path(
                &format!("production-model-inbox/{}", self.name), "fbx",
            ).is_ok()
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OriginalObj {
    name: String,
    manifest_sha256: String,
    members: Vec<crate::production::Artifact>,
}

fn manifest_sha(manifest: &BTreeMap<String, String>) -> R<String> {
    Ok(format!("{:x}", Sha256::digest(
        serde_json::to_vec(manifest).map_err(|_| "Cannot pin the shared OBJ manifest.")?,
    )))
}

impl OriginalObj {
    fn valid(&self) -> bool {
        let manifest: BTreeMap<_, _> = self.members.iter()
            .map(|a| (a.original.clone(), a.sha256.clone())).collect();
        !self.members.is_empty() && self.members.len() <= 32
            && self.members.windows(2).all(|p| p[0].original < p[1].original)
            && self.members.iter().any(|a| a.original == self.name && a.extension == "obj")
            && crate::production::valid_obj_originals(&self.members)
            && crate::production::inbox_model_path(&format!("production-model-inbox/{}", self.name), "obj")
                .is_ok_and(|member| crate::production::ObjSourceSnapshot::check_inbox_manifest(member, &manifest).is_ok())
            && manifest_sha(&manifest).is_ok_and(|sha| sha == self.manifest_sha256)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OriginalZip {
    name: String,
    origin: crate::assets_catalog::ZipImport,
}
impl OriginalZip {
    fn valid_for(&self, model: &Model) -> bool {
        self.origin.valid()
            && self.origin.model_sha256 == model.sha256
            && self.origin.model_bytes == model.bytes
            && crate::production::inbox_model_path(&format!("production-model-inbox/{}", self.name), "zip").is_ok()
    }
}

impl Model {
    pub(super) fn id(&self) -> Uuid {
        self.id
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    fn path(&self) -> PathBuf {
        Path::new(MODEL_STORE)
            .join(&self.job_id)
            .join(self.sheet_artifact_id.to_string())
            .join(format!("{}.glb", self.id))
    }

    pub(super) fn open(&self, root: &Path) -> R<fs::File> {
        projects::open_regular_member(root, &self.path())
            .map_err(|_| "Cannot open this job's registered shared GLB.".into())
    }

    fn original_path(&self) -> PathBuf {
        self.path().with_extension("fbx")
    }

    fn obj_path(&self, member: &crate::production::Artifact) -> PathBuf {
        self.path().with_extension("").join(format!("{}.{}", member.sha256, member.extension))
    }

    fn zip_path(&self) -> PathBuf {
        self.path().with_extension("zip")
    }

    fn zip_files<'a>(&self, zip: &'a OriginalZip) -> Vec<(PathBuf, u64, &'a str)> {
        let mut files = vec![(self.zip_path(), zip.origin.archive_bytes, zip.origin.archive_sha256.as_str())];
        if crate::production::asset_zip_model_format(&zip.origin.entry) == Some("FBX") {
            files.push((self.original_path(), zip.origin.member_bytes, zip.origin.member_sha256.as_str()));
        }
        let originals: BTreeMap<_, _> = zip.origin.obj_originals.iter()
            .map(|a| (self.obj_path(a), (a.bytes, a.sha256.as_str()))).collect();
        files.extend(originals.into_iter().map(|(path,(bytes,sha))| (path,bytes,sha)));
        files
    }

    pub(super) fn verify(&self, root: &Path) -> R<()> {
        let file = self.open(root)?;
        if projects::stream(file, std::io::sink(), self.bytes)?.1 != self.sha256 {
            return Err("Registered shared model failed its SHA-256 check.".into());
        }
        if let Some(fbx) = &self.fbx {
            let file = projects::open_regular_member(root, &self.original_path())
                .map_err(|_| "Cannot open this job's original shared FBX.")?;
            if projects::stream(file, std::io::sink(), fbx.bytes)?.1 != fbx.sha256 {
                return Err("Original shared FBX failed its SHA-256 check.".into());
            }
        }
        if let Some(obj) = &self.obj {
            for member in &obj.members {
                let file = projects::open_regular_member(root, &self.obj_path(member))
                    .map_err(|_| "Cannot open an original shared OBJ member.")?;
                if projects::stream(file, std::io::sink(), member.bytes)?.1 != member.sha256 {
                    return Err("An original shared OBJ member failed its SHA-256 check.".into());
                }
            }
        }
        if let Some(zip) = &self.zip {
            for (path, size, sha) in self.zip_files(zip) {
                let file = projects::open_regular_member(root, &path)
                    .map_err(|_| "Cannot open a retained shared ZIP file.")?;
                if projects::stream(file, std::io::sink(), size)?.1 != sha {
                    return Err("A retained shared ZIP file failed its SHA-256 check.".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn matches(&self, record: &Record) -> bool {
        record.status == Status::Accepted
            && self.sheet_artifact_id == record.id
            && self.sheet_hash == record.png.sha256
            && self.sheet_input_fingerprint == record.source_fingerprint
    }
}

impl Models {
    pub(super) fn get(&self, job: &str, id: Uuid) -> Option<&Model> {
        self.0.iter().find(|m| m.id == id && m.job_id == job)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, drafts: &[&Draft], module_ids: impl Iterator<Item = Uuid>) -> bool {
        let mut ids = module_ids.collect::<HashSet<_>>();
        let mut keys = HashSet::new();
        self.0.iter().all(|m| {
            !m.id.is_nil()
                && m.id != m.sheet_artifact_id
                && ids.insert(m.id)
                && keys.insert((&m.job_id, m.sheet_artifact_id, m.fbx.as_ref().map(|f|f.sha256.as_str()),
                    m.obj.as_ref().map(|o|o.manifest_sha256.as_str()),
                    m.zip.as_ref().map(|z|z.origin.archive_sha256.as_str()),
                    if m.fbx.is_none() && m.obj.is_none() && m.zip.is_none() { m.sha256.as_str() } else { "" }))
                && [m.fbx.is_some(),m.obj.is_some(),m.zip.is_some()].into_iter().filter(|v|*v).count() <= 1
                && m.zip.as_ref().is_none_or(|z|z.valid_for(m))
                && m.obj.as_ref().is_none_or(OriginalObj::valid)
                && m.fbx.as_ref().is_none_or(OriginalFbx::valid)
                && valid_digest(&m.sha256)
                && (1..=crate::glb::MAX_FILE).contains(&m.bytes)
                && crate::production::inbox_glb_path(&format!("production-model-inbox/{}", m.name)).is_ok()
                // Historical accepted sheets survive replacement and backups.
                && drafts.iter().any(|d| {
                    d.id == m.job_id && d.shared_sheets.0.iter().any(|r| m.matches(r))
                })
        }) && drafts.iter().all(|d| d.shared_sources.valid(d, self, &mut ids))
    }

    pub(crate) fn backup_files(&self, root: &Path) -> R<Vec<(PathBuf, String)>> {
        let mut files = Vec::new();
        for m in &self.0 {
            m.verify(root)?;
            files.push((m.path(), m.sha256.clone()));
            if let Some(fbx) = &m.fbx {
                files.push((m.original_path(), fbx.sha256.clone()));
            }
            if let Some(obj) = &m.obj {
                let originals: BTreeMap<_, _> = obj.members.iter()
                    .map(|member| (m.obj_path(member), member.sha256.clone())).collect();
                files.extend(originals);
            }
            if let Some(zip) = &m.zip {
                files.extend(m.zip_files(zip).into_iter().map(|(p,_,sha)|(p,sha.to_owned())));
            }
        }
        Ok(files)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Import {
    project_id: String,
    id: String,
    expected_revision: u64,
    sheet_artifact_id: String,
    paths: [String; 1],
    expected_sha256: String,
    expected_sidecars: Option<Vec<ObjSidecar>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObjSidecar {
    relative_path: String,
    expected_sha256: String,
}

fn current_sheet<'a>(root: &Path, project: &str, draft: &'a Draft, sheet_id: Uuid) -> R<&'a Record> {
    require_images_catalog(draft)?;
    request::verified_inputs(root, draft)
        .and_then(|plan| verified_sheet(root, project, draft, plan.as_deref()))
        .ok()
        .map(|(record, _)| record)
        .filter(|r| r.id == sheet_id)
        .ok_or_else(|| "Choose a current verified accepted shared sheet from asset_job_shared_sheets.".into())
}

fn prior<'a>(book: &'a Book, draft: &Draft, sheet: &Record, sha256: &str) -> Option<&'a Model> {
    book.shared_model_sources.0.iter()
        .find(|m| m.job_id == draft.id && m.matches(sheet) && m.fbx.is_none() && m.obj.is_none() && m.zip.is_none() && m.sha256 == sha256)
}

struct CheckedInput<'a> {
    name: &'a str,
    sha256: &'a str,
    bytes: &'a [u8],
    fbx: Option<(&'a OriginalFbx, &'a [u8])>,
    obj: Option<(&'a OriginalObj, Vec<(&'a crate::production::Artifact, &'a [u8])>)>,
    zip: Option<(&'a OriginalZip, &'a crate::production::AssetZipSnapshot)>,
}

fn with_members<T, F: FnOnce() -> R<T>>(
    root: &Path, files: &[(PathBuf, &[u8])], commit: F,
) -> R<T> {
    match files.split_first() {
        Some(((path, bytes), rest)) => candidate::with_candidate_file(root, path, bytes, || {
            with_members(root, rest, commit)
        }),
        None => commit(),
    }
}

fn commit_checked(
    root: &Path,
    project: &str,
    mut book: Book,
    draft: &Draft,
    sheet: &Record,
    input: CheckedInput<'_>,
    still_current: impl Fn() -> R<()>,
    stage_error: &str,
) -> R<(Model, bool)> {
    let existing = if let Some((fbx, _)) = input.fbx {
        prior_fbx(&book, draft, sheet, &fbx.sha256)
    } else if let Some((obj, _)) = &input.obj {
        prior_obj(&book, draft, sheet, &obj.manifest_sha256)
    } else if let Some((zip, _)) = input.zip {
        prior_zip(&book, draft, sheet, &zip.origin.archive_sha256)
    } else {
        prior(&book, draft, sheet, input.sha256)
    };
    let created = existing.is_none();
    let model = existing.cloned().unwrap_or_else(|| Model {
        id: Uuid::new_v4(),
        job_id: draft.id.clone(),
        sheet_artifact_id: sheet.id,
        sheet_hash: sheet.png.sha256.clone(),
        sheet_input_fingerprint: sheet.source_fingerprint.clone(),
        sha256: input.sha256.into(),
        bytes: input.bytes.len() as u64,
        name: input.name.into(),
        fbx: input.fbx.map(|(fbx, _)| fbx.clone()),
        obj: input.obj.as_ref().map(|(obj, _)| (*obj).clone()),
        zip: input.zip.map(|(zip, _)| zip.clone()),
    });
    let mut commit = || {
        model.verify(root)
            .map_err(|_| "Registered shared model failed verification; no file was replaced.")?;
        if !model.matches(current_sheet(root, project, draft, sheet.id)?)
            || Book::load(root)? != book
        {
            return Err("The model or its accepted sheet changed. Reopen the job.".into());
        }
        check_project(root, project)?;
        still_current()?;
        if created {
            book.shared_model_sources.0.push(model.clone());
            book.save(root)?;
        }
        Ok(())
    };
    if created {
        let publish = || candidate::with_candidate_file(root, &model.path(), input.bytes, commit);
        if let Some((_, bytes)) = input.fbx {
            candidate::with_candidate_file(root, &model.original_path(), bytes, publish)
                .map_err(|_| stage_error.to_owned())?;
        } else if let Some((_, members)) = &input.obj {
            let unique: BTreeMap<_, _> = members.iter()
                .map(|(member, bytes)| (model.obj_path(member), *bytes)).collect();
            let files: Vec<_> = unique.into_iter().collect();
            with_members(root, &files, publish).map_err(|_| stage_error.to_owned())?;
        } else if let Some((_, zip)) = input.zip {
            let mut files=BTreeMap::from([(model.zip_path(),zip.bytes())]);
            if let Some(fbx)=&zip.fbx { files.insert(model.original_path(),fbx.as_slice()); }
            if let Some(obj)=&zip.obj {
                files.extend(obj.originals().map(|(a,bytes)|(model.obj_path(a),bytes)));
            }
            let files: Vec<_>=files.into_iter().collect();
            with_members(root,&files,publish).map_err(|_|stage_error.to_owned())?;
        } else {
            publish().map_err(|_| stage_error.to_owned())?;
        }
    } else {
        commit()?;
    }
    Ok((model, created))
}

pub(crate) fn register_model(root: &Path, project: &str, req: Import) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let sheet_id = exact_uuid(&req.sheet_artifact_id)?;
    if Path::new(&req.paths[0]).extension().and_then(|ext|ext.to_str())
        .is_some_and(|ext|ext.eq_ignore_ascii_case("obj"))
    {
        return register_obj(root, project, &req, sheet_id);
    }
    if req.expected_sidecars.is_some() {
        return Err("Expected sidecars are only valid for loose OBJ registration.".into());
    }
    if Path::new(&req.paths[0]).extension().and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
        return register_zip(root,project,&req,sheet_id);
    }
    if Path::new(&req.paths[0]).extension().and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("fbx"))
    {
        return register_fbx(root, project, &req, sheet_id);
    }
    let inbox = InboxGlb::new(&req.paths[0], &req.expected_sha256)?;
    let (_lease, book, draft) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    let sheet = current_sheet(root, project, &draft, sheet_id)?;
    let (stamp, bytes) = inbox.read(root)?;
    let (model, created) = commit_checked(
        root, project, book, &draft, sheet,
        CheckedInput {name: inbox.name, sha256: &req.expected_sha256, bytes: &bytes, fbx: None, obj: None, zip:None},
        || if inbox.unchanged(root, &stamp)? { Ok(()) } else {
            Err("The model or its accepted sheet changed. Reopen the job.".into())
        },
        "Could not register this shared model. Recheck the inbox file and accepted sheet.",
    )?;
    Ok(registration_result(project, &req, sheet, &model, created))
}

fn prior_fbx<'a>(book: &'a Book, draft: &Draft, sheet: &Record, sha: &str) -> Option<&'a Model> {
    book.shared_model_sources.0.iter().find(|m| {
        m.job_id == draft.id && m.matches(sheet)
            && m.fbx.as_ref().is_some_and(|fbx| fbx.sha256 == sha)
    })
}

fn register_fbx(root: &Path, project: &str, req: &Import, sheet_id: Uuid) -> R<Value> {
    use std::io::{Read, Seek};
    use sha2::{Digest, Sha256};
    if !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact original FBX SHA-256.".into());
    }
    let member = crate::production::inbox_model_path(&req.paths[0], "fbx")?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let before = geometry(&snapshot, project, &req.id, req.expected_revision)?;
    let sheet = current_sheet(root, project, before, sheet_id)?;
    let stamp = projects::open_regular_member(root, member)?.metadata()
        .map_err(|_| "Cannot capture the exact shared FBX.")?;
    let capture = crate::production::FbxSourceSnapshot::from_inbox(
        root, member, crate::production::STATIC_FBX_BYTES, &req.expected_sha256,
    )?;
    let unchanged = || -> R<()> {
        capture.check_source()?;
        let now = projects::open_regular_member(root, member)?.metadata()
            .map_err(|_| "Cannot recheck the exact shared FBX.")?;
        if !crate::viewer_inspect::same_object(&stamp, &now) {
            return Err("The exact original shared FBX changed.".into());
        }
        Ok(())
    };
    if let Some(old) = prior_fbx(&snapshot, before, sheet, &req.expected_sha256) {
        let (_lease, latest, fresh) = lock_geometry(root, project, &req.id, req.expected_revision)?;
        let current = current_sheet(root, project, &fresh, sheet_id)?;
        if latest != snapshot || !old.matches(current) {
            return Err("The exact shared sheet changed before FBX replay.".into());
        }
        old.verify(root)?;
        unchanged()?;
        return Ok(registration_result(project, req, current, old, false));
    }
    let scene = capture.scene()?;
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > crate::glb::MAX_FILE {
        return Err("The converted shared GLB is empty or exceeds its limit.".into());
    }
    let working_sha = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    let mut original_file = tempfile::tempfile().map_err(|_| "Cannot stage the original shared FBX.")?;
    capture.write_original(&mut original_file)?;
    original_file.rewind().map_err(|_| "Cannot rewind the original shared FBX.")?;
    let mut raw = Vec::new();
    original_file.read_to_end(&mut raw).map_err(|_| "Cannot read the original shared FBX.")?;
    let origin = OriginalFbx {
        name: capture.original.original.clone(),
        sha256: format!("{:x}", Sha256::digest(&raw)),
        bytes: raw.len() as u64,
    };
    if !origin.valid() || origin.sha256 != req.expected_sha256 || origin.bytes != stamp.len() {
        return Err("The exact original shared FBX changed while preparing it.".into());
    }
    let (_lease, latest, fresh) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    let current = current_sheet(root, project, &fresh, sheet_id)?.clone();
    if latest != snapshot {
        return Err("The exact shared sheet changed while preparing the FBX.".into());
    }
    unchanged()?;
    let (model, created) = commit_checked(root, project, latest, &fresh, &current,
        CheckedInput {name:"converted-shared.glb", sha256:&working_sha, bytes:scene.bytes.as_slice(),
            fbx:Some((&origin, &raw)),obj:None,zip:None}, unchanged,
        "Could not register the shared FBX and its verified GLB together.")?;
    Ok(registration_result(project, req, &current, &model, created))
}

fn prior_obj<'a>(book: &'a Book, draft: &Draft, sheet: &Record, manifest: &str) -> Option<&'a Model> {
    book.shared_model_sources.0.iter().find(|m| m.job_id == draft.id && m.matches(sheet)
        && m.obj.as_ref().is_some_and(|o| o.manifest_sha256 == manifest))
}

fn register_obj(root: &Path, project: &str, req: &Import, sheet_id: Uuid) -> R<Value> {
    let member = crate::production::inbox_model_path(&req.paths[0], "obj")?;
    let name = member.file_name().and_then(|s|s.to_str()).ok_or("Missing exact OBJ name.")?;
    let sidecars = req.expected_sidecars.as_ref()
        .ok_or("OBJ needs exact expectedSidecars, including an empty list when none.")?;
    if sidecars.len()>31 { return Err("Use at most 31 exact OBJ sidecar members.".into()); }
    let mut manifest = BTreeMap::from([(name.to_owned(), req.expected_sha256.clone())]);
    for sidecar in sidecars {
        if manifest.insert(sidecar.relative_path.clone(), sidecar.expected_sha256.clone()).is_some() {
            return Err("An OBJ source or sidecar was declared twice.".into());
        }
    }
    let manifest_sha256 = manifest_sha(&manifest)?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let before = geometry(&snapshot, project, &req.id, req.expected_revision)?;
    let sheet = current_sheet(root, project, before, sheet_id)?;
    let capture = crate::production::ObjSourceSnapshot::from_inbox(root, member, 192 * 1024 * 1024, manifest)?;
    if let Some(old) = prior_obj(&snapshot, before, sheet, &manifest_sha256) {
        let (_lease, latest, fresh) = lock_geometry(root, project, &req.id, req.expected_revision)?;
        let current = current_sheet(root, project, &fresh, sheet_id)?;
        if latest != snapshot || !old.matches(current) {
            return Err("The exact shared sheet changed before OBJ replay.".into());
        }
        old.verify(root)?;
        capture.check_input_members()?;
        return Ok(registration_result(project, req, current, old, false));
    }

    let mut files: Vec<_> = capture.originals().collect();
    files.sort_by(|a,b|a.0.original.cmp(&b.0.original));
    let origin = OriginalObj {
        name: name.to_owned(), manifest_sha256, members: files.iter().map(|(a,_)|(*a).clone()).collect(),
    };
    if !origin.valid() { return Err("Invalid exact shared OBJ provenance.".into()); }
    let scene = capture.scene()?;
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > crate::glb::MAX_FILE {
        return Err("The converted shared OBJ GLB is empty or exceeds its limit.".into());
    }
    let working_sha = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    let (_lease, latest, fresh) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    let current = current_sheet(root, project, &fresh, sheet_id)?.clone();
    if latest != snapshot { return Err("The exact shared sheet changed while preparing the OBJ.".into()); }
    capture.check_input_members()?;
    let (model, created) = commit_checked(root, project, latest, &fresh, &current,
        CheckedInput {name:"converted-shared.glb", sha256:&working_sha, bytes:scene.bytes.as_slice(),
            fbx:None, obj:Some((&origin, files)),zip:None}, || capture.check_input_members(),
        "Could not register the shared OBJ bundle and its verified GLB together.")?;
    Ok(registration_result(project, req, &current, &model, created))
}

fn prior_zip<'a>(book: &'a Book, draft: &Draft, sheet: &Record, sha: &str) -> Option<&'a Model> {
    book.shared_model_sources.0.iter().find(|m|m.job_id==draft.id && m.matches(sheet)
        && m.zip.as_ref().is_some_and(|zip|zip.origin.archive_sha256==sha))
}

fn register_zip(root: &Path, project: &str, req: &Import, sheet_id: Uuid) -> R<Value> {
    use crate::production::AssetZipSnapshot;
    if !valid_digest(&req.expected_sha256) { return Err("Supply the exact original shared ZIP SHA-256.".into()); }
    let member=crate::production::inbox_model_path(&req.paths[0],"zip")?;
    let name=member.file_name().and_then(|v|v.to_str()).ok_or("Missing safe shared ZIP name.")?;
    check_project(root,project)?;
    let before=Book::load(root)?;
    let draft=geometry(&before,project,&req.id,req.expected_revision)?;
    let sheet=current_sheet(root,project,draft,sheet_id)?;
    if let Some(old)=prior_zip(&before,draft,sheet,&req.expected_sha256) {
        let origin=old.zip.as_ref().ok_or("Missing shared ZIP receipt.")?;
        if origin.name!=name { return Err("Registered ZIP belongs to another exact archive name.".into()); }
        let (_lease, latest, fresh)=lock_geometry(root,project,&req.id,req.expected_revision)?;
        let current=current_sheet(root,project,&fresh,sheet_id)?;
        if latest!=before || !old.matches(current) { return Err("The exact shared sheet changed before ZIP replay.".into()); }
        old.verify(root)?;
        let input=projects::open_regular_member(root,member)?;
        if projects::stream(input,std::io::sink(),origin.origin.archive_bytes)?.1!=origin.origin.archive_sha256 {
            return Err("Shared ZIP replay requires the exact original archive.".into());
        }
        return Ok(registration_result(project,req,current,old,false));
    }
    let (capture,scene)=AssetZipSnapshot::from_inbox(root,member,192*1024*1024,&req.expected_sha256)?;
    if scene.triangles==0 || scene.bytes.is_empty() || scene.bytes.len() as u64>crate::glb::MAX_FILE {
        return Err("The derived shared ZIP GLB is empty or exceeds its limit.".into());
    }
    let working_sha=format!("{:x}",Sha256::digest(scene.bytes.as_slice()));
    let origin=OriginalZip{name:name.to_owned(),origin:crate::assets_catalog::ZipImport {
        entry:capture.entry.clone(),archive_sha256:capture.archive_sha256.clone(),archive_bytes:capture.bytes().len() as u64,
        member_sha256:capture.member_sha256.clone(),member_bytes:capture.member_bytes,
        model_sha256:working_sha.clone(),model_bytes:scene.bytes.len() as u64,
        obj_originals:capture.obj.as_ref().map_or_else(Vec::new,|obj|obj.originals().map(|(a,_)|a.clone()).collect()),
    }};
    if !origin.origin.valid() || origin.origin.archive_sha256!=req.expected_sha256 {
        return Err("Invalid exact shared ZIP archive, member, or GLB receipt.".into());
    }
    let (_lease,latest,fresh)=lock_geometry(root,project,&req.id,req.expected_revision)?;
    let current=current_sheet(root,project,&fresh,sheet_id)?.clone();
    if latest!=before { return Err("The exact shared sheet changed while preparing the ZIP.".into()); }
    capture.check_inbox_source()?;
    let (model,created)=commit_checked(root,project,latest,&fresh,&current,
        CheckedInput{name:"converted-shared.glb",sha256:&working_sha,bytes:scene.bytes.as_slice(),
            fbx:None,obj:None,zip:Some((&origin,&capture))},||capture.check_inbox_source(),
        "Could not register the shared ZIP archive and its verified GLB together.")?;
    Ok(registration_result(project,req,&current,&model,created))
}

fn registration_result(project: &str, req: &Import, sheet: &Record, model: &Model, created: bool) -> Value {
    let mut reply = json!({
        "projectId":project, "jobId":model.job_id, "workflowRevision":req.expected_revision,
        "sheetArtifactId":sheet.id, "sheetHash":sheet.png.sha256,
        "sheetInputFingerprint":sheet.source_fingerprint,
        "source":{"id":model.id, "parentId":model.job_id, "sha256":model.sha256, "bytes":model.bytes},
        "created":created,"status":"registered","pending":false,"reviewApproved":false,"stageAdvanced":false
    });
    if let Some(fbx) = &model.fbx {
        reply["source"]["sourceFormat"] = json!("fbx");
        reply["source"]["originalName"] = json!(fbx.name);
        reply["source"]["originalSha256"] = json!(fbx.sha256);
        reply["source"]["originalBytes"] = json!(fbx.bytes);
    }
    if let Some(obj) = &model.obj {
        reply["source"]["sourceFormat"] = json!("obj");
        reply["source"]["originalName"] = json!(obj.name);
        reply["source"]["originalManifestSha256"] = json!(obj.manifest_sha256);
        reply["source"]["originalFiles"] = json!(obj.members.len());
    }
    if let Some(zip)=&model.zip {
        reply["source"]["sourceFormat"]=json!("zip");
        reply["source"]["originalSha256"]=json!(zip.origin.archive_sha256);
        reply["source"]["originalName"]=json!(zip.name);
        reply["source"]["memberSha256"]=json!(zip.origin.member_sha256);
        reply["source"]["memberFormat"]=json!(crate::production::asset_zip_model_format(&zip.origin.entry));
    }
    reply
}

pub(super) fn register_local_fbx(
    root: &Path,
    project: &str,
    expected: &Draft,
    binding: &SheetBinding,
    path: &Path,
    running: &impl Fn() -> R<()>,
) -> R<Model> {
    use std::io::{Read, Seek};
    let expected_revision = revision(expected, project, b"workflow");
    let still_current = || -> R<()> {
        running()?;
        if SheetBinding::read(root, project, expected, binding.artifact_id)? != *binding {
            return Err("The accepted sheet changed. Reopen Geometry.".into());
        }
        Ok(())
    };
    still_current()?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, &expected.id, expected_revision)?;
    if draft != expected { return Err("The shared return changed. Reopen Geometry.".into()); }
    let sheet = current_sheet(root, project, draft, binding.artifact_id)?;
    let capture = crate::production::FbxSourceSnapshot::from_path(path, crate::production::STATIC_FBX_BYTES)
        .map_err(|_| "Cannot read the selected static binary FBX.")?;
    let unchanged = || -> R<()> {
        still_current()?;
        capture.check_source().map_err(|_| "The selected FBX changed while registering it.")?;
        running()
    };
    if let Some(old) = prior_fbx(&snapshot,draft,sheet,&capture.original.sha256) {
        old.verify(root)?;
        unchanged()?;
        check_project(root, project)?;
        if Book::load(root)? != snapshot {
            return Err("The shared return changed. Reopen Geometry.".into());
        }
        return Ok(old.clone());
    }
    let scene = capture.scene().map_err(|_| "Blender could not convert the selected static binary FBX.")?;
    if scene.triangles==0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > crate::glb::MAX_FILE {
        return Err("The converted shared GLB is empty or exceeds its limit.".into());
    }
    unchanged()?;
    let mut source = tempfile::tempfile().map_err(|_| "Cannot stage the selected FBX privately.")?;
    capture.write_original(&mut source).map_err(|_| "Cannot retain the selected FBX.")?;
    source.rewind().map_err(|_| "Cannot rewind the selected FBX.")?;
    let mut raw=Vec::new();
    source.read_to_end(&mut raw).map_err(|_| "Cannot copy the selected FBX.")?;
    let origin=OriginalFbx{
        name:capture.original.original.clone(),
        sha256:format!("{:x}",Sha256::digest(raw.as_slice())),
        bytes:raw.len() as u64,
    };
    if !origin.valid() || origin.sha256!=capture.original.sha256 || origin.bytes!=capture.original.bytes {
        return Err("The selected FBX changed during intake.".into());
    }
    let working_sha=format!("{:x}",Sha256::digest(scene.bytes.as_slice()));
    let (_lease, latest, fresh)=lock_geometry(root,project,&expected.id,expected_revision)?;
    if fresh!=*expected || latest!=snapshot { return Err("The shared return changed. Reopen Geometry.".into()); }
    let sheet=current_sheet(root,project,&fresh,binding.artifact_id)?.clone();
    unchanged()?;
    commit_checked(root,project,latest,&fresh,&sheet,CheckedInput{
        name:"converted-shared.glb",sha256:&working_sha,bytes:scene.bytes.as_slice(),
        fbx:Some((&origin,&raw)),obj:None,zip:None,
    },unchanged,"Could not register the selected FBX and its working GLB together.").map(|(model,_)|model)
}

pub(super) fn register_local_obj(
    root: &Path,
    project: &str,
    expected: &Draft,
    binding: &SheetBinding,
    path: &Path,
    running: &impl Fn() -> R<()>,
) -> R<Model> {
    use crate::production::ObjSourceSnapshot;
    let expected_revision = revision(expected, project, b"workflow");
    let still_current = || -> R<()> {
        running()?;
        if SheetBinding::read(root, project, expected, binding.artifact_id)? != *binding {
            return Err("The accepted sheet changed. Reopen Geometry.".into());
        }
        Ok(())
    };
    still_current()?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, &expected.id, expected_revision)?;
    if draft != expected { return Err("The shared return changed. Reopen Geometry.".into()); }
    let sheet = current_sheet(root, project, draft, binding.artifact_id)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("Choose one local OBJ with a valid filename.")?;
    crate::production::inbox_model_path(&format!("production-model-inbox/{name}"), "obj")
        .map_err(|_| "Choose one local OBJ with a valid filename.")?;
    let capture = ObjSourceSnapshot::from_path(path, 192 * 1024 * 1024)
        .map_err(|_| "Cannot read the selected OBJ and all of its referenced materials and textures.")?;
    let unchanged = || -> R<()> {
        still_current()?;
        capture.check_input_members().map_err(|_| "The selected OBJ or one of its dependencies changed.")?;
        running()
    };
    let mut files: Vec<_> = capture.originals().collect();
    files.sort_by(|a,b| a.0.original.cmp(&b.0.original));
    let members: Vec<_> = files.iter().map(|(a,_)| (*a).clone()).collect();
    let manifest = members.iter().map(|a| (a.original.clone(), a.sha256.clone())).collect();
    let origin = OriginalObj { name: name.to_owned(), manifest_sha256: manifest_sha(&manifest)?, members };
    if !origin.valid() { return Err("Invalid exact shared OBJ provenance.".into()); }
    if let Some(old) = prior_obj(&snapshot, draft, sheet, &origin.manifest_sha256) {
        old.verify(root)?;
        unchanged()?;
        check_project(root, project)?;
        if Book::load(root)? != snapshot {
            return Err("The shared return changed. Reopen Geometry.".into());
        }
        return Ok(old.clone());
    }
    running()?;
    let scene = capture.scene().map_err(|_| "Blender could not convert the selected OBJ.")?;
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > crate::glb::MAX_FILE {
        return Err("The converted shared GLB is empty or exceeds its limit.".into());
    }
    unchanged()?;
    let working_sha = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    let (_lease, latest, fresh) = lock_geometry(root, project, &expected.id, expected_revision)?;
    if fresh != *expected || latest != snapshot { return Err("The shared return changed. Reopen Geometry.".into()); }
    let sheet = current_sheet(root, project, &fresh, binding.artifact_id)?.clone();
    unchanged()?;
    commit_checked(root, project, latest, &fresh, &sheet, CheckedInput {
        name: "converted-shared.glb", sha256: &working_sha, bytes: scene.bytes.as_slice(),
        fbx: None, obj: Some((&origin, files)), zip: None,
    }, unchanged, "Could not register the selected OBJ bundle and its working GLB together.").map(|(model,_)| model)
}

pub(super) fn register_local_zip(
    root: &Path,
    project: &str,
    expected: &Draft,
    binding: &SheetBinding,
    path: &Path,
    running: &impl Fn() -> R<()>,
) -> R<Model> {
    use crate::production::AssetZipSnapshot;
    let expected_revision = revision(expected, project, b"workflow");
    let still_current = || -> R<()> {
        running()?;
        if SheetBinding::read(root, project, expected, binding.artifact_id)? != *binding {
            return Err("The accepted sheet changed. Reopen Geometry.".into());
        }
        Ok(())
    };
    still_current()?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, &expected.id, expected_revision)?;
    if draft != expected { return Err("The shared return changed. Reopen Geometry.".into()); }
    let sheet = current_sheet(root, project, draft, binding.artifact_id)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("Choose one local ZIP with a valid filename.")?;
    crate::production::inbox_model_path(&format!("production-model-inbox/{name}"), "zip")
        .map_err(|_| "Choose one local ZIP with a valid filename.")?;
    let (capture, scene) = AssetZipSnapshot::from_path(path, 192 * 1024 * 1024)
        .map_err(|_| "Cannot read the selected ZIP as a complete single-model archive.")?;
    let unchanged = || -> R<()> {
        still_current()?;
        capture.check_inbox_source().map_err(|_| "The selected ZIP changed while registering it.")?;
        running()
    };
    unchanged()?;
    if let Some(old) = prior_zip(&snapshot, draft, sheet, &capture.archive_sha256) {
        if old.zip.as_ref().is_none_or(|zip| zip.name != name) {
            return Err("Registered ZIP belongs to another exact archive name.".into());
        }
        old.verify(root)?;
        unchanged()?;
        check_project(root, project)?;
        if Book::load(root)? != snapshot {
            return Err("The shared return changed. Reopen Geometry.".into());
        }
        return Ok(old.clone());
    }
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > crate::glb::MAX_FILE {
        return Err("The shared GLB from the ZIP is empty or exceeds its limit.".into());
    }
    let working_sha = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    let origin = OriginalZip { name: name.to_owned(), origin: crate::assets_catalog::ZipImport {
        entry: capture.entry.clone(), archive_sha256: capture.archive_sha256.clone(),
        archive_bytes: capture.bytes().len() as u64, member_sha256: capture.member_sha256.clone(),
        member_bytes: capture.member_bytes, model_sha256: working_sha.clone(),
        model_bytes: scene.bytes.len() as u64,
        obj_originals: capture.obj.as_ref().map_or_else(Vec::new, |obj| obj.originals().map(|(a,_)| a.clone()).collect()),
    }};
    if !origin.origin.valid() || !valid_digest(&capture.archive_sha256) {
        return Err("Invalid exact shared ZIP archive, member, or GLB receipt.".into());
    }
    let (_lease, latest, fresh) = lock_geometry(root, project, &expected.id, expected_revision)?;
    if fresh != *expected || latest != snapshot { return Err("The shared return changed. Reopen Geometry.".into()); }
    let sheet = current_sheet(root, project, &fresh, binding.artifact_id)?.clone();
    unchanged()?;
    commit_checked(root, project, latest, &fresh, &sheet, CheckedInput {
        name: "converted-shared.glb", sha256: &working_sha, bytes: scene.bytes.as_slice(),
        fbx: None, obj: None, zip: Some((&origin, &capture)),
    }, unchanged, "Could not register the selected ZIP and its working GLB together.").map(|(model,_)| model)
}

pub(super) fn register_local(
    root: &Path,
    project: &str,
    expected: &Draft,
    binding: &SheetBinding,
    input: &LocalGlb,
    running: &impl Fn() -> R<()>,
) -> R<Model> {
    let expected_revision = revision(expected, project, b"workflow");
    let still_current = || -> R<()> {
        running()?;
        if SheetBinding::read(root, project, expected, binding.artifact_id)? != *binding {
            return Err("The accepted sheet changed. Reopen Geometry.".into());
        }
        if !input.unchanged() {
            return Err("The selected GLB changed while registering it.".into());
        }
        running()
    };
    running()?;
    check_project(root, project)?;
    let snapshot = Book::load(root)?;
    let draft = geometry(&snapshot, project, &expected.id, expected_revision)?;
    if draft != expected {
        return Err("The shared return changed. Reopen Geometry.".into());
    }
    let sheet = current_sheet(root, project, draft, binding.artifact_id)?;
    if let Some(model) = prior(&snapshot, draft, sheet, &input.sha256) {
        model.verify(root)
            .map_err(|_| "The exact registered shared GLB is damaged. No file was replaced.")?;
        still_current()?;
        check_project(root, project)?;
        if Book::load(root)? != snapshot {
            return Err("The shared return changed. Reopen Geometry.".into());
        }
        return Ok(model.clone());
    }

    let (_lease, latest, fresh) = lock_geometry(root, project, &expected.id, expected_revision)?;
    if fresh != *expected {
        return Err("The shared return changed. Reopen Geometry.".into());
    }
    still_current()?;
    let sheet = current_sheet(root, project, &fresh, binding.artifact_id)?;
    commit_checked(
        root, project, latest, &fresh, sheet,
        CheckedInput {name: &input.name, sha256: &input.sha256, bytes: &input.bytes, fbx: None, obj: None, zip:None},
        still_current,
        "Could not register the local shared GLB. Recheck the file and reopen Geometry.",
    ).map(|(model, _)| model)
}
