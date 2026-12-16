//! A shared model belongs to the whole job, not the first tile or a
//! per-module review slot. Registration never creates a review candidate.
use super::super::model_inbox::{InboxGlb, exact_uuid, lock_geometry};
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

    pub(crate) fn valid(&self, drafts: &[Draft], module_ids: impl Iterator<Item = Uuid>) -> bool {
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

pub(crate) fn register_model(root: &Path, project: &str, req: Import) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let sheet_id = exact_uuid(&req.sheet_artifact_id)?;
    let inbox = InboxGlb::new(&req.paths[0], &req.expected_sha256)?;
    let (_lease, mut book, draft) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    require_images_catalog(&draft)?;
    let binding = || {
        request::verified_inputs(root, &draft)
            .and_then(|plan| verified_sheet(root, project, &draft, plan.as_deref()))
            .ok()
            .map(|(record, _)| record)
            .filter(|r| r.id == sheet_id)
            .ok_or("Choose a current verified accepted shared sheet from asset_job_shared_sheets.")
    };
    let sheet = binding()?;
    let (stamp, bytes) = inbox.read(root)?;
    let prior = book
        .shared_model_sources
        .0
        .iter()
        .find(|m| m.job_id == req.id && m.matches(sheet) && m.sha256 == req.expected_sha256);
    let created = prior.is_none();
    let model = prior.cloned().unwrap_or_else(|| Model {
        id: Uuid::new_v4(),
        job_id: req.id,
        sheet_artifact_id: sheet.id,
        sheet_hash: sheet.png.sha256.clone(),
        sheet_input_fingerprint: sheet.source_fingerprint.clone(),
        sha256: req.expected_sha256.clone(),
        bytes: stamp.len(),
        name: inbox.name.into(),
    });
    let mut commit = || {
        model
            .verify(root)
            .map_err(|_| "Registered shared model failed verification; no file was replaced.")?;
        if !inbox.unchanged(root, &stamp)?
            || !model.matches(binding()?)
            || Book::load(root)? != book
        {
            return Err("The model or its accepted sheet changed. Reopen the job.".into());
        }
        check_project(root, project)?;
        if created {
            book.shared_model_sources.0.push(model.clone());
            book.save(root)?;
        }
        Ok(json!({
            "projectId":project, "jobId":model.job_id, "workflowRevision":req.expected_revision,
            "sheetArtifactId":sheet.id,"sheetHash":sheet.png.sha256,
            "sheetInputFingerprint":sheet.source_fingerprint,
            "source":{"id":model.id, "parentId":model.job_id, "sha256":model.sha256, "bytes":model.bytes},
            "created":created, "status":"registered", "pending":false,
            "reviewApproved":false, "stageAdvanced":false
        }))
    };
    if !created {
        return commit();
    }
    candidate::with_candidate_file(root, &model.path(), &bytes, commit).map_err(|_| {
        "Could not register this shared model. Recheck the inbox file and accepted sheet.".into()
    })
}
