//! A shared model belongs to the whole job, not the first tile or a
//! per-module review slot. Registration never creates a review candidate.
use super::super::model_inbox::{InboxGlb, LocalGlb, exact_uuid, geometry, lock_geometry};
use super::submission::SheetBinding;
use super::*;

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

    pub(super) fn verify(&self, root: &Path) -> R<()> {
        let file = self.open(root)?;
        if projects::stream(file, std::io::sink(), self.bytes)?.1 != self.sha256 {
            return Err("Registered shared model failed its SHA-256 check.".into());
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
                && keys.insert((&m.job_id, m.sheet_artifact_id, &m.sha256))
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
        self.0
            .iter()
            .map(|m| {
                m.verify(root)?;
                Ok((m.path(), m.sha256.clone()))
            })
            .collect()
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
        .find(|m| m.job_id == draft.id && m.matches(sheet) && m.sha256 == sha256)
}

struct CheckedInput<'a> {
    name: &'a str,
    sha256: &'a str,
    bytes: &'a [u8],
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
    let existing = prior(&book, draft, sheet, input.sha256);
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
        candidate::with_candidate_file(root, &model.path(), input.bytes, commit)
            .map_err(|_| stage_error.to_owned())?;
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
    let inbox = InboxGlb::new(&req.paths[0], &req.expected_sha256)?;
    let (_lease, book, draft) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    let sheet = current_sheet(root, project, &draft, sheet_id)?;
    let (stamp, bytes) = inbox.read(root)?;
    let (model, created) = commit_checked(
        root, project, book, &draft, sheet,
        CheckedInput {name: inbox.name, sha256: &req.expected_sha256, bytes: &bytes},
        || if inbox.unchanged(root, &stamp)? { Ok(()) } else {
            Err("The model or its accepted sheet changed. Reopen the job.".into())
        },
        "Could not register this shared model. Recheck the inbox file and accepted sheet.",
    )?;
    Ok(json!({
            "projectId":project, "jobId":model.job_id, "workflowRevision":req.expected_revision,
            "sheetArtifactId":sheet.id,"sheetHash":sheet.png.sha256,
            "sheetInputFingerprint":sheet.source_fingerprint,
            "source":{"id":model.id, "parentId":model.job_id, "sha256":model.sha256, "bytes":model.bytes},
            "created":created, "status":"registered", "pending":false,
            "reviewApproved":false, "stageAdvanced":false
        }))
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
        CheckedInput {name: &input.name, sha256: &input.sha256, bytes: &input.bytes},
        still_current,
        "Could not register the local shared GLB. Recheck the file and reopen Geometry.",
    ).map(|(model, _)| model)
}
