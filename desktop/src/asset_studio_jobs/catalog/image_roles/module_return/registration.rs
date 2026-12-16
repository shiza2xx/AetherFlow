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

    fn current<'a>(&'a self, draft: &'a Draft) -> impl Iterator<Item = &'a Record> {
        draft.module_returns.0.iter().filter(|r| {
            r.item_id == self.item_id
                && r.lineage_sha256 == self.lineage_sha256
                && (r.status == Status::Pending || r.active)
        })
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

    fn load(&self, root: &Path) -> R<crate::glb::Scene> {
        let open = || projects::open_regular_member(root, &self.path());
        let file = open()?;
        let stamp = file
            .metadata()
            .map_err(|_| "Cannot inspect registered GLB.")?;
        let scene = crate::glb::load_sized_verified_stream(
            self.name.clone().into(),
            file,
            self.bytes,
            &self.sha256,
        )?;
        let after = open()?
            .metadata()
            .map_err(|_| "Cannot recheck registered GLB.")?;
        if scene.triangles == 0 || !crate::viewer_inspect::same_object(&stamp, &after) {
            return Err("Registered GLB changed or has no visible triangles.".into());
        }
        Ok(scene)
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
        .ok_or_else(|| "Supply exact canonical UUIDs.".into())
}

fn geometry<'a>(book: &'a Book, project: &str, id: &str, expected_revision: u64) -> R<&'a Draft> {
    let draft = book
        .drafts
        .iter()
        .find(|d| d.id == id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(draft, project, b"workflow") != expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before returning a module.".into());
    }
    Ok(draft)
}

fn lineage(root: &Path, project: &str, draft: &Draft, operation: Uuid, item: Uuid) -> R<String> {
    let (_, mut lineages) = guarded_inputs(root, project, draft, Some(operation))
        .map_err(|_| "Verify the current Geometry photo export and operationId.")?;
    lineages
        .remove(&item)
        .ok_or_else(|| "Choose an exact module with a current Front.".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MapRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: String,
    item_id: String,
    operation_id: String,
    artifact_ids: [String; 1],
}

fn registered<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    item: Uuid,
    operation: Uuid,
    artifact: Uuid,
) -> R<&'a Source> {
    let source = book
        .module_sources
        .0
        .iter()
        .find(|s| {
            s.id == artifact
                && s.job_id == draft.id
                && s.item_id == item
                && s.operation_id == operation
        })
        .ok_or("No registered source for this exact job, item and operationId.")?;
    if lineage(root, project, draft, operation, item)? != source.lineage_sha256 {
        return Err("The registered module inputs have changed. Check the photo export.".into());
    }
    Ok(source)
}

/// Only registered modules have an unambiguous owner in this native slice.
/// Never fall back to a similarly named row or the only other available slot.
pub(crate) fn map_return(root: &Path, project: &str, req: MapRequest) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.stage != "geometry" {
        return Err("Only the geometry stage supports module mapping.".into());
    }
    let item = exact_uuid(&req.item_id)?;
    let operation = exact_uuid(&req.operation_id)?;
    let artifact = exact_uuid(&req.artifact_ids[0])?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.id, req.expected_revision)?;
    let source = registered(root, project, &book, draft, item, operation, artifact)?;

    // No lease, not even an empty lock file. A fresh export or a registration
    // can change independently of the workflow while we check a large GLB.
    let occupied = |status| source.current(draft).any(|r| r.status == status);
    let blocker = if source.load(root).is_err() {
        Some("damaged")
    } else if occupied(Status::Pending) {
        Some("pending")
    } else if occupied(Status::Accepted) {
        Some("accepted")
    } else {
        None
    };
    check_project(root, project)?;
    if Book::load(root)? != book
        || photo_export::recorded_id(root, project, draft) != Some(operation)
    {
        return Err(
            "The Geometry job or photo operation changed. Read asset_job_get again.".into(),
        );
    }
    // requiresMapping means unresolved ownership, not permission to submit.
    let candidates = if blocker.is_some() {
        json!([])
    } else {
        json!([{"itemId":item}])
    };
    Ok(json!({
        "projectId":project, "jobId":draft.id, "workflowRevision":req.expected_revision,
        "stage":"geometry", "operationId":operation, "requiresMapping":false,
        "rows":[{"artifactId":artifact,"itemId":item,"candidates":candidates,
            "blocked":blocker.is_some(),"blocker":blocker}]
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Assignment {
    artifact_id: String,
    item_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SubmitRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: String,
    operation_id: String,
    assignments: [Assignment; 1],
}

pub(crate) fn submit(root: &Path, project: &str, req: SubmitRequest) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.stage != "geometry" {
        return Err("Only the geometry stage supports module returns.".into());
    }
    let [assignment] = req.assignments;
    let artifact = exact_uuid(&assignment.artifact_id)?;
    let item = exact_uuid(&assignment.item_id)?;
    let operation = exact_uuid(&req.operation_id)?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.id, req.expected_revision)?;
    let scope = request::lock_expected(root, project, draft)?;
    // Registrations are deliberately outside the draft's workflow revision.
    // Check the entire snapshot under the lease before using any source bytes.
    if Book::load(root)? != book {
        return Err("The registered sources changed. Refresh the mapping.".into());
    }
    let source = registered(root, project, &book, draft, item, operation, artifact)?;
    let scene = source
        .load(root)
        .map_err(|_| "The registered GLB failed verification.")?;
    let binding = Binding {
        item,
        export: operation,
        lineage: source.lineage_sha256.clone(),
    };
    let recheck = |disk: &Book| -> R<()> {
        verify_file(root, &source.path(), source.bytes, &source.sha256)
            .map_err(|_| "The registered GLB failed verification.")?;
        check_project(root, project)?;
        if disk != &book || photo_export::recorded_id(root, project, draft) != Some(operation) {
            return Err("The Geometry mapping changed. Refresh it before submitting.".into());
        }
        Ok(())
    };
    let reply = |saved: &Draft, ids: Value, duplicates: Value| {
        json!({
            "projectId":project, "jobId":draft.id, "stage":"geometry", "operationId":operation,
            "workflowRevision":revision(saved,project,b"workflow"),
            "candidateIds":ids, "duplicates":duplicates,
        })
    };
    // Match the bound inputs and model, not the disposable photo operation or
    // source UUID. Rejected or displaced versions cannot suppress a new review.
    if let Some(old) = source.current(draft).find(|r| r.sha256 == source.sha256) {
        old.verify(root, &draft.id)
            .map_err(|_| "The current return failed verification.")?;
        binding
            .check(root, project, draft)
            .map_err(|_| "The Geometry inputs changed.")?;
        recheck(&Book::load(root)?)?;
        return Ok(reply(
            draft,
            json!([]),
            json!([{
                "artifactId":artifact, "itemId":item, "candidateId":old.id,
            }]),
        ));
    }
    if source.current(draft).next().is_some() {
        return Err("This module has a different current pending or accepted return.".into());
    }
    let (saved, id) = save_pending(
        root,
        project,
        scope,
        draft,
        &binding,
        (source.name.clone(), source.sha256.clone(), scene),
        recheck,
    )
    .map_err(
        |_| "Could not submit the registered GLB. Verify the source and refresh the mapping.",
    )?;
    Ok(reply(&saved, json!([id]), json!([])))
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
    let draft = geometry(&book, project, &req.id, req.expected_revision)?.clone();
    // The registered photo operation must still be the current verified package,
    // and the exact module must have a usable Front in that package.
    let binding = || lineage(root, project, &draft, operation, item);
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
