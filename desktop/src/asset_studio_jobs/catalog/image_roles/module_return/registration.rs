//! Project MCP registers an item-owned source, not a review candidate.
//! An explicit desktop import remains a separate, human-initiated operation.
use super::*;

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Sources(Vec<Source>);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Source {
    id: Uuid,
    job_id: String,
    item_id: Uuid,
    operation_id: Uuid,
    lineage_sha256: String,
    sha256: String,
    bytes: u64,
    name: String,
}

impl Source {
    fn path(&self) -> PathBuf {
        storage_path(&self.job_id, self.item_id, self.id)
    }

    fn identity(&self) -> (&str, Uuid, Uuid, &str, &str) {
        (
            &self.job_id,
            self.item_id,
            self.operation_id,
            &self.lineage_sha256,
            &self.sha256,
        )
    }
}

impl Sources {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, drafts: &[Draft]) -> bool {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        self.0.iter().all(|s| {
            !s.id.is_nil()
                && !s.item_id.is_nil()
                && !s.operation_id.is_nil()
                && ids.insert(s.id)
                && keys.insert(s.identity())
                && digest(&s.lineage_sha256)
                && digest(&s.sha256)
                && (1..=MAX_BYTES).contains(&s.bytes)
                && crate::production::inbox_glb_path(&format!("production-model-inbox/{}", s.name))
                    .is_ok()
                && drafts
                    .iter()
                    .any(|d| d.id == s.job_id && !d.module_returns.0.iter().any(|r| r.id == s.id))
        })
    }

    pub(crate) fn backup_files(&self, root: &Path) -> R<Vec<(PathBuf, String)>> {
        self.0
            .iter()
            .map(|s| {
                let path = s.path();
                verify_file(root, &path, s.bytes, &s.sha256)?;
                Ok((path, s.sha256.clone()))
            })
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    id: String,
    item_id: String,
    expected_revision: u64,
    operation_id: String,
    paths: [String; 1],
    expected_sha256: String,
}

fn exact_uuid(value: &str) -> R<Uuid> {
    Uuid::try_parse(value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
        .ok_or_else(|| "Use the exact itemId and operationId from the photo export.".into())
}

pub(crate) fn register(root: &Path, project: &str, req: Request) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let item = exact_uuid(&req.item_id)?;
    let operation = exact_uuid(&req.operation_id)?;
    if !digest(&req.expected_sha256) {
        return Err("Supply the exact GLB SHA-256.".into());
    }
    let member = crate::production::inbox_glb_path(&req.paths[0])?;
    let name = member
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Missing GLB name.")?;
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let draft = book
        .drafts
        .iter()
        .find(|d| d.id == req.id)
        .ok_or("Asset Studio draft not found in this project.")?
        .clone();
    if revision(&draft, project, b"workflow") != req.expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before registering a module.".into());
    }
    // The registered photo operation must still be the current verified package,
    // and the exact module must have a usable Front in that package.
    let binding = || {
        let (_, mut lineages) = guarded_inputs(root, project, &draft, Some(operation))
            .map_err(|_| "Verify the current Geometry photo export and operationId.")?;
        lineages
            .remove(&item)
            .ok_or("Choose an exact module with a current Front.")
    };
    let lineage = binding()?;
    let open = || {
        projects::open_regular_member(root, member)
            .map_err(|_| "Choose a regular GLB in this project's production-model-inbox.")
    };
    let file = open()?;
    let stamp = file
        .metadata()
        .map_err(|_| "Cannot inspect the inbox GLB.")?;
    let scene = crate::glb::load_sized_verified_stream(
        name.into(),
        file,
        stamp.len(),
        &req.expected_sha256,
    )
    .map_err(|_| "Check the GLB SHA-256, size (384 MiB maximum) and self-contained model data.")?;
    if scene.triangles == 0 {
        return Err("The GLB contains no visible triangle geometry.".into());
    }
    let bytes = scene.bytes;
    let key = (
        req.id.as_str(),
        item,
        operation,
        lineage.as_str(),
        req.expected_sha256.as_str(),
    );
    let prior = book.module_sources.0.iter().find(|s| s.identity() == key);
    let created = prior.is_none();
    let source = prior.cloned().unwrap_or_else(|| Source {
        id: Uuid::new_v4(),
        job_id: req.id,
        item_id: item,
        operation_id: operation,
        lineage_sha256: lineage,
        sha256: req.expected_sha256,
        bytes: stamp.len(),
        name: name.into(),
    });
    let path = source.path();
    let mut commit = || {
        verify_file(root, &path, source.bytes, &source.sha256)
            .map_err(|_| "Registered model failed verification; no file was replaced.")?;
        let after = open()?
            .metadata()
            .map_err(|_| "Cannot recheck the inbox GLB.")?;
        if !crate::viewer_inspect::same_object(&stamp, &after)
            || binding()? != source.lineage_sha256
            || Book::load(root)? != book
        {
            return Err("The GLB or its Geometry inputs changed. Reopen the job.".into());
        }
        check_project(root, project)?;
        if created {
            book.module_sources.0.push(source.clone());
            book.save(root)?;
        }
        Ok(json!({
            "projectId":project, "jobId":source.job_id, "itemId":item,
            "workflowRevision":req.expected_revision, "operationId":operation,
            "source":{"id":source.id, "parentId":item, "sha256":source.sha256,
                "bytes":source.bytes, "lineageSha256":source.lineage_sha256},
            "created":created, "status":"registered", "pending":false,
            "reviewApproved":false, "stageAdvanced":false
        }))
    };
    if !created {
        return commit();
    }
    candidate::with_candidate_file(root, &path, &bytes, commit).map_err(|_| {
        "Could not register this module. Recheck the inbox file and Geometry export.".into()
    })
}
