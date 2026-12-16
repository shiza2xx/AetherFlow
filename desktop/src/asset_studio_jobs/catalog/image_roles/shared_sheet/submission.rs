//! One verified, whole-sheet Pending record; this does not split or approve a
//! source or populate any of the native per-module return slots.
use super::{
    super::model_inbox::{exact_uuid, geometry, lock_geometry},
    registration::Model,
    *,
};
use crate::production::{SharedModelAudit, verify_shared_model};

const MAX_SUBMISSIONS: usize = 1000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PendingReturns(Vec<Pending>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pending {
    id: Uuid,
    artifact_id: Uuid,
    sha256: String,
    submitted_at_unix_ms: u64,
    status: ReturnStatus,
    sheet: SheetBinding,
    verification: SharedModelAudit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReturnStatus {
    Pending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SheetBinding {
    artifact_id: Uuid,
    hash: String,
    map_sha256: String,
    input_fingerprint: String,
    members: Vec<Source>,
}

impl SheetBinding {
    fn read(root: &Path, project: &str, draft: &Draft, id: Uuid) -> R<Self> {
        if !accepted_current(draft) {
            return Err("Accept the current catalog first.".into());
        }
        let (record, inputs) = request::verified_inputs(root, draft)
            .and_then(|plan| verified_sheet(root, project, draft, plan.as_deref()))
            .map_err(|_| "Choose a current verified accepted shared sheet.")?;
        if record.id != id || record.status != Status::Accepted {
            return Err("Choose a current verified accepted shared sheet.".into());
        }
        Ok(Self {
            artifact_id: record.id,
            hash: record.png.sha256.clone(),
            map_sha256: record.map.sha256.clone(),
            input_fingerprint: record.source_fingerprint.clone(),
            members: inputs.into_iter().map(|input| input.source).collect(),
        })
    }

    fn matches(&self, record: &Record) -> bool {
        record.id == self.artifact_id
            && record.status == Status::Accepted
            && record.png.sha256 == self.hash
            && record.map.sha256 == self.map_sha256
            && record.source_fingerprint == self.input_fingerprint
            && self
                .members
                .first()
                .is_some_and(|m| m.item_id == record.owner_item_id)
    }
}

impl Pending {
    fn summary(&self) -> Value {
        json!({
            "id":self.id,"artifactId":self.artifact_id,"sha256":self.sha256,
            "sheetArtifactId":self.sheet.artifact_id,"sheetHash":self.sheet.hash,
            "sheetInputFingerprint":self.sheet.input_fingerprint,
            "memberCount":self.sheet.members.len(),"status":self.status,
            "verification":self.verification,
        })
    }
}

impl PendingReturns {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn summary(&self) -> Vec<Value> {
        self.0.iter().map(Pending::summary).collect()
    }

    pub(super) fn valid(&self, draft: &Draft, models: &Models, ids: &mut HashSet<Uuid>) -> bool {
        if self.0.len() > MAX_SUBMISSIONS {
            return false;
        }
        let mut intents = HashSet::new();
        self.0.iter().all(|p| {
            let sheet = &p.sheet;
            !p.id.is_nil()
                && p.id != sheet.artifact_id
                && ids.insert(p.id)
                && intents.insert((sheet.artifact_id, &p.sha256))
                && p.submitted_at_unix_ms > 0
                && valid_digest(&p.sha256)
                && p.verification.valid()
                && validate_sources(sheet.members.iter()).is_ok()
                && fingerprint(&draft.id, &draft.workflow_id, sheet.members.iter())
                    .is_ok_and(|hash| hash == sheet.input_fingerprint)
                && draft.shared_sheets.0.iter().any(|record| {
                    sheet.matches(record)
                        && models
                            .get(&draft.id, p.artifact_id)
                            .is_some_and(|model| model.sha256 == p.sha256 && model.matches(record))
                })
        })
    }

    fn matching(&self, sheet: &SheetBinding, model: &Model) -> Option<&Pending> {
        self.0
            .iter()
            .find(|p| p.sheet == *sheet && p.sha256 == model.sha256)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Submit {
    project_id: String,
    id: String,
    expected_revision: u64,
    sheet_artifact_id: String,
    artifact_id: String,
}

fn selected<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    sheet_id: Uuid,
    model_id: Uuid,
) -> R<(&'a Model, SheetBinding)> {
    let model = book
        .shared_model_sources
        .get(&draft.id, model_id)
        .ok_or("Choose a shared GLB registered directly to this job.")?;
    let sheet = SheetBinding::read(root, project, draft, sheet_id)?;
    if !draft
        .shared_sheets
        .0
        .iter()
        .any(|r| r.active && sheet.matches(r) && model.matches(r))
    {
        return Err("The registered shared model does not match this accepted sheet.".into());
    }
    Ok((model, sheet))
}

pub(crate) fn submit_shared(root: &Path, project: &str, req: Submit) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let sheet_id = exact_uuid(&req.sheet_artifact_id)?;
    let model_id = exact_uuid(&req.artifact_id)?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.id, req.expected_revision)?;
    let (model, binding) = selected(root, project, &book, draft, sheet_id, model_id)?;
    let reply = |d: &Draft, source: &Pending, duplicate| {
        json!({
            "projectId":project,"jobId":d.id,"workflowRevision":revision(d,project,b"workflow"),
            "source":source.summary(),"duplicate":duplicate,"reviewApproved":false,"stageAdvanced":false,
        })
    };
    let check = |current: &Book, fresh: &Draft| -> R<()> {
        let (reopened, current_sheet) =
            selected(root, project, current, fresh, sheet_id, model_id)?;
        if fresh != draft || reopened != model || current_sheet != binding {
            return Err(
                "The shared sheet or registered source changed during verification.".into(),
            );
        }
        reopened
            .verify(root)
            .map_err(|_| "The registered shared GLB failed verification.")?;
        check_project(root, project)
    };
    if let Some(previous) = draft.shared_sources.matching(&binding, model) {
        // Replaying a still-current request does not create even a lock file
        // (including on a restored project) or launch Blender again.
        let current = Book::load(root)?;
        let fresh = geometry(&current, project, &req.id, req.expected_revision)?;
        check(&current, fresh)?;
        return Ok(reply(fresh, previous, true));
    }
    if draft.shared_sources.0.len() >= MAX_SUBMISSIONS {
        return Err("This job reached its shared return history limit.".into());
    }

    // The expensive import reads only hash-checked copies in private scratch.
    // No project lease is held across its process lifetime.
    let verification = verify_shared_model(model.open(root)?, model.bytes, &model.sha256)?;
    let (_lease, mut current, fresh) =
        lock_geometry(root, project, &req.id, req.expected_revision)?;
    check(&current, &fresh)?;
    if Book::load(root)? != current {
        return Err("The job index changed during shared verification.".into());
    }
    let candidate = Pending {
        id: Uuid::new_v4(),
        artifact_id: model_id,
        sha256: model.sha256.clone(),
        submitted_at_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "Cannot record the shared return time.")?
            .as_millis() as u64,
        status: ReturnStatus::Pending,
        sheet: binding,
        verification,
    };
    let draft = current
        .drafts
        .iter_mut()
        .find(|d| d.id == fresh.id)
        .ok_or("The exact job was closed during shared verification.")?;
    draft.shared_sources.0.push(candidate.clone());
    let response = reply(draft, &candidate, false);
    // No second GLB/report is registered. The same atomic index owns the
    // already managed artifact and the pending, digest-bound evidence.
    if !current
        .shared_model_sources
        .valid(&current.drafts, current.module_sources.ids())
    {
        return Err("Could not bind the verified model to the accepted sheet.".into());
    }
    current.save(root)?;
    Ok(response)
}
