//! A Workbench copy is bound to the exact approved Module and live Geometry
//! inputs. User-picked folders and app-owned editing operations have separate custody.
use super::*;
use crate::production::{
    ModuleEditor, ModulePositionProof, ModuleWorkBinding, ModuleWorkDestination, ModuleWorkTarget,
    ModuleWorkingCopy, audit_module_working_copy, module_work_note, module_work_targets,
    select_managed_module_working_copy, select_module_working_copy, stage_module_working_copy,
};

const CHANGED: &str = "The exact Module or its approved inputs changed. Reopen Geometry.";
const PENDING: &str = "Review the current pending Module before preparing another correction.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub(super) item: Uuid,
    pub(super) lineage: String,
    parent: Uuid,
    sha256: String,
    bytes: u64,
}

impl Key {
    pub(super) fn of(row: &Record) -> Self {
        Self {
            item: row.item_id,
            lineage: row.lineage_sha256.clone(),
            parent: row.id,
            sha256: row.sha256.clone(),
            bytes: row.bytes,
        }
    }

    pub(crate) fn item_id(&self) -> Uuid {
        self.item
    }

    pub(crate) fn source_sha256(&self) -> &str {
        &self.sha256
    }

    fn parent<'a>(&self, draft: &'a Draft) -> R<&'a Record> {
        if draft.stage != Stage::Geometry {
            return Err(CHANGED.into());
        }
        let same_input =
            |row: &&Record| row.item_id == self.item && row.lineage_sha256 == self.lineage;
        if draft
            .module_returns
            .0
            .iter()
            .filter(same_input)
            .any(|row| row.status == Status::Pending)
        {
            return Err(PENDING.into());
        }
        draft
            .module_returns
            .0
            .iter()
            .filter(same_input)
            .find(|row| {
                row.id == self.parent
                    && row.active
                    && row.status == Status::Accepted
                    && row.sha256 == self.sha256
                    && row.bytes == self.bytes
            })
            .ok_or_else(|| CHANGED.into())
    }

    pub(super) fn current_parent<'a>(
        &self,
        root: &Path,
        project: &str,
        draft: &'a Draft,
    ) -> R<&'a Record> {
        let row = self.parent(draft)?;
        check_lineage(root, project, draft, self.item, &self.lineage)?;
        row.verify(root, &draft.id)
            .map_err(|_| "The exact approved Module GLB is missing, damaged or unsafe.")?;
        Ok(row)
    }
}

fn check_lineage(root: &Path, project: &str, draft: &Draft, item: Uuid, lineage: &str) -> R<()> {
    let current =
        photo_export::current_module_lineages(root, project, draft).map_err(|_| CHANGED)?;
    if current.get(&item).map(String::as_str) != Some(lineage) {
        return Err(CHANGED.into());
    }
    Ok(())
}

/// Persist normalized evidence with the candidate; the outside folder/path is
/// never stored. A new archive generation fences old actions, not old assets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Receipt {
    pub(super) parent: Uuid,
    parent_sha256: String,
    parent_bytes: u64,
    origin_generation: u64,
    proof: ModulePositionProof,
    note: String,
    pub(super) sha256: String,
}

impl Receipt {
    fn seal(&self, job: &str, workflow: &str, row: &Record) -> Option<String> {
        let wire = serde_json::to_vec(&(
            "asset-studio/module-position-correction/v1",
            job,
            workflow,
            row.item_id,
            &row.lineage_sha256,
            row.id,
            &row.name,
            &row.sha256,
            row.bytes,
            (
                self.parent,
                &self.parent_sha256,
                self.parent_bytes,
                self.origin_generation,
                &self.proof,
                &self.note,
            ),
        ))
        .ok()?;
        Some(format!("{:x}", Sha256::digest(wire)))
    }

    pub(super) fn new(
        draft: &Draft,
        row: &Record,
        key: &Key,
        proof: ModulePositionProof,
        note: String,
    ) -> R<Self> {
        let mut receipt = Self {
            parent: key.parent,
            parent_sha256: key.sha256.clone(),
            parent_bytes: key.bytes,
            origin_generation: draft.lifecycle_generation,
            proof,
            note,
            sha256: String::new(),
        };
        receipt.sha256 = receipt
            .seal(&draft.id, &draft.workflow_id, row)
            .ok_or("Cannot seal the exact Module correction evidence.")?;
        if !receipt.valid(
            &draft.id,
            &draft.workflow_id,
            draft.lifecycle_generation,
            row,
        ) || !receipt.matches(key.parent(draft)?, row)
        {
            return Err("The Module correction did not match its approved source.".into());
        }
        Ok(receipt)
    }

    pub(super) fn valid(&self, job: &str, workflow: &str, generation: u64, row: &Record) -> bool {
        !self.parent.is_nil()
            && self.parent != row.id
            && self.parent_sha256 != row.sha256
            && digest(&self.parent_sha256)
            && (1..=MAX_BYTES).contains(&self.parent_bytes)
            && self.origin_generation.is_multiple_of(2)
            && self.origin_generation <= generation
            && self.proof.valid()
            && module_work_note(&self.note) == Ok(self.note.as_str())
            && self.seal(job, workflow, row).as_ref() == Some(&self.sha256)
    }

    pub(super) fn matches(&self, parent: &Record, row: &Record) -> bool {
        parent.id == self.parent
            && parent.status == Status::Accepted
            && parent.item_id == row.item_id
            && parent.lineage_sha256 == row.lineage_sha256
            && parent.sha256 == self.parent_sha256
            && parent.bytes == self.parent_bytes
    }
}

pub(super) fn check_parent(root: &Path, draft: &Draft, candidate: &Record) -> R<()> {
    let Some(receipt) = &candidate.correction else {
        return Ok(());
    };
    if !receipt.valid(
        &draft.id,
        &draft.workflow_id,
        draft.lifecycle_generation,
        candidate,
    ) {
        return Err("The saved Module correction evidence could not be verified.".into());
    }
    let row = draft
        .module_returns
        .0
        .iter()
        .find(|row| row.active && receipt.matches(row, candidate))
        .ok_or("The exact approved base Module changed. Reopen Geometry.")?;
    row.verify(root, &draft.id).map_err(|_| {
        "The approved base Module for this correction is missing, damaged or unsafe.".into()
    })
}

pub(crate) struct WorkbenchScope {
    pub root: PathBuf,
    pub project: String,
    pub draft: Draft,
    key: Key,
    binding: ModuleWorkBinding,
    pub module_name: String,
    pub targets: Vec<ModuleWorkTarget>,
}

fn source_bytes(root: &Path, project: &str, draft: &Draft, key: &Key) -> R<Vec<u8>> {
    let row = key.parent(draft)?;
    check_lineage(root, project, draft, key.item, &key.lineage)?;
    let file = projects::open_regular_member(root, &row.path(&draft.id))
        .map_err(|_| "Cannot open the exact approved Module GLB.")?;
    let mut raw = Vec::new();
    let (bytes, hash) = projects::stream(file, &mut raw, row.bytes)
        .map_err(|_| "Cannot verify the exact approved Module GLB.")?;
    if bytes != row.bytes || hash != row.sha256 {
        return Err("The exact approved Module GLB changed.".into());
    }
    Ok(raw)
}

pub(crate) fn inspect(
    root: &Path,
    project: &str,
    expected: &Draft,
    key: &Key,
) -> R<WorkbenchScope> {
    // Normal workbench callers own their verification boundary. Prepare
    // combines scope and color proofs in its own single read boundary.
    let (scope, _) = projects::capture_project_reads(root, || read_scope(root,project,expected,key))?;
    Ok(scope)
}

fn read_scope(
    root: &Path, project: &str, expected: &Draft, key: &Key,
) -> R<WorkbenchScope> {
    request::check_expected_read(root, project, expected)?;
    let item = retained_items(expected)
        .iter()
        .find(|row| row.id == Some(key.item) && row.route == Route::Module)
        .ok_or(CHANGED)?;
    let binding = ModuleWorkBinding {
        project: project.into(),
        job: expected.id.clone(),
        workflow: expected.workflow_id.clone(),
        revision: revision(expected, project, b"workflow"),
        generation: expected.lifecycle_generation,
        item: key.item,
        parent: key.parent,
        lineage: key.lineage.clone(),
        source_sha256: key.sha256.clone(),
        source_bytes: key.bytes,
    };
    let raw = source_bytes(root, project, expected, key)?;
    let targets = module_work_targets(&binding, &raw)?;
    request::check_expected_read(root, project, expected)?;
    Ok(WorkbenchScope {
        root: root.into(),
        project: project.into(),
        draft: expected.clone(),
        key: key.clone(),
        binding,
        module_name: item.name.clone(),
        targets,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct ReadContext {
    pub project_id: String,
    pub asset_job_id: String,
    pub asset_item_id: Uuid,
    pub expected_revision: u64,
    pub artifact_id: Option<String>,
    #[serde(rename="mode")]
    pub _mode: ContextMode,
}

#[derive(Deserialize)]
#[serde(rename_all="kebab-case")]
pub(crate) enum ContextMode { AssetModule }

/// Resolve the exact native editable source, not a loaded renderer window.
/// The user-owned work copy remains a separate explicit action.
fn resolve_context_key(root: &Path, project: &str, req: ReadContext) -> R<(Draft, Key)> {
    if req.project_id != project || req.asset_item_id.is_nil() {
        return Err("Supply the exact project and Module item.".into());
    }
    if req.artifact_id.as_ref().is_some_and(|id| !crate::characters::valid_digest(id)) {
        return Err("The Module artifactId must be its exact approved SHA-256.".into());
    }
    let draft = crate::asset_studio_jobs::open_drafts(root,project)?.into_iter()
        .find(|row| row.id == req.asset_job_id && row.stage == Stage::Geometry)
        .ok_or("This active saved job is not in Geometry.")?;
    if revision(&draft,project,b"workflow") != req.expected_revision {
        return Err(CHANGED.into());
    }
    if !retained_items(&draft).iter().any(|item| item.id == Some(req.asset_item_id) && item.route == Route::Module) {
        return Err("The exact item does not belong to this Module job.".into());
    }
    let lineages = photo_export::current_module_lineages(root, project, &draft)?;
    let lineage = lineages.get(&req.asset_item_id).ok_or(CHANGED)?;
    let belongs = |row: &&Record| row.item_id == req.asset_item_id && &row.lineage_sha256 == lineage;
    if draft.module_returns.0.iter().filter(belongs).any(|row| row.status == Status::Pending) {
        return Err(PENDING.into());
    }
    let key = draft.module_returns.0.iter().filter(belongs)
        .find(|row| row.active && row.status == Status::Accepted)
        .map(Key::of).ok_or("The exact Module has no verified accepted source available for Workbench.")?;
    if req.artifact_id.as_ref().is_some_and(|id| id != &key.sha256) {
        return Err(CHANGED.into());
    }
    Ok((draft, key))
}

pub(crate) fn context_mcp(root: &Path, project: &str, req: ReadContext) -> R<serde_json::Value> {
    let (draft, key) = resolve_context_key(root,project,req)?;
    let scope = inspect(root,project,&draft,&key)?;
    let limit = 128;
    let target_count = scope.targets.len();
    Ok(serde_json::json!({
        "mode":"asset-module",
        "projectId":project,
        "assetJobId":scope.binding.job,
        "assetItemId":scope.binding.item,
        "workflowRevision":scope.binding.revision,
        "source":{"role":"geometry","artifactId":scope.binding.source_sha256,
                  "acceptedCandidateId":scope.binding.parent,"bytes":scope.binding.source_bytes},
        "moduleName":scope.module_name,
        "managedBegin":{"tool":"model_workbench_asset_begin","arguments":{
            "projectId":project,"assetJobId":scope.binding.job,"assetItemId":scope.binding.item,
            "expectedRevision":scope.binding.revision,"artifactId":scope.binding.source_sha256,
            "expectedCandidateId":scope.binding.parent},
            "additionalRequired":["target","note"]},
        "targets":scope.targets.iter().take(limit).collect::<Vec<_>>(),
        "targetCount":target_count,"targetsTruncated":target_count>limit,
        "previewStatus":{"tool":"model_workbench_asset_preview_status","arguments":{
            "projectId":project,"assetJobId":scope.binding.job,"assetItemId":scope.binding.item,
            "expectedRevision":scope.binding.revision,"artifactId":scope.binding.source_sha256}},
        "status":"verified-managed-source",
        "rendererConfirmed":false,
        "startsBlender":false,
        "mutatesProject":false
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct BeginManagedRequest {
    pub project_id: String,
    pub asset_job_id: String,
    pub asset_item_id: Uuid,
    pub expected_revision: u64,
    pub artifact_id: String,
    pub expected_candidate_id: Uuid,
    pub target: ModuleWorkTarget,
    pub note: String,
}

pub(crate) fn begin_managed_mcp(
    root: &Path,
    project: &str,
    req: BeginManagedRequest,
) -> R<serde_json::Value> {
    let note = module_work_note(&req.note)?;
    let (draft, key) = resolve_context_key(root, project, ReadContext {
        project_id: req.project_id,
        asset_job_id: req.asset_job_id,
        asset_item_id: req.asset_item_id,
        expected_revision: req.expected_revision,
        artifact_id: Some(req.artifact_id),
        _mode: ContextMode::AssetModule,
    })?;
    let scope = inspect(root, project, &draft, &key)?;
    if scope.binding.parent != req.expected_candidate_id || !scope.targets.contains(&req.target) {
        return Err("Use the exact active accepted Module candidate and one verified mesh target.".into());
    }
    let dest = ModuleWorkDestination::managed(root, &scope.binding)?;
    let copy = scope.create(&req.target, note, dest, || Ok(()))?;
    let mut result = copy.managed_context(root)?;
    result["projectId"] = serde_json::json!(project);
    result["assetJobId"] = serde_json::json!(scope.binding.job);
    result["assetItemId"] = serde_json::json!(scope.binding.item);
    result["workflowRevision"] = serde_json::json!(scope.binding.revision);
    result["status"] = serde_json::json!("editing");
    result["submit"] = serde_json::json!({
        "tool":"model_workbench_asset_submit",
        "arguments":{"projectId":project,"assetJobId":scope.binding.job,"assetItemId":scope.binding.item,
            "expectedRevision":scope.binding.revision,"artifactId":scope.binding.source_sha256,
            "expectedCandidateId":scope.binding.parent,"operationId":result["operationId"],
            "manifestSha256":result["manifestSha256"]},
        "additionalRequired":["workingSha256"],
    });
    result["editorOpen"] = serde_json::json!({
        "tool":"model_workbench_asset_open_blender",
        "arguments":{"projectId":project,"assetItemId":scope.binding.item,
            "artifactId":scope.binding.source_sha256,"expectedCandidateId":scope.binding.parent,
            "operationId":result["operationId"],"manifestSha256":result["manifestSha256"],
            "workingSha256":result["workingSha256"]},
        "additionalRequired":["commandId","moduleGeometryTarget"],
        "requiresNativeClick":true,
    });
    result["openedEditor"] = serde_json::json!(false);
    result["candidateStaged"] = serde_json::json!(false);
    result["stageAdvanced"] = serde_json::json!(false);
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct SubmitManagedRequest {
    pub project_id: String,
    pub asset_job_id: String,
    pub asset_item_id: Uuid,
    pub expected_revision: u64,
    pub artifact_id: String,
    pub expected_candidate_id: Uuid,
    pub operation_id: Uuid,
    pub manifest_sha256: String,
    pub working_sha256: String,
}

pub(crate) fn submit_managed_mcp(
    root: &Path,
    project: &str,
    req: SubmitManagedRequest,
) -> R<serde_json::Value> {
    let (draft, key) = resolve_context_key(root, project, ReadContext {
        project_id: req.project_id,
        asset_job_id: req.asset_job_id,
        asset_item_id: req.asset_item_id,
        expected_revision: req.expected_revision,
        artifact_id: Some(req.artifact_id),
        _mode: ContextMode::AssetModule,
    })?;
    let scope = inspect(root, project, &draft, &key)?;
    if scope.binding.parent != req.expected_candidate_id {
        return Err("Use the exact active accepted Module candidate for this operation.".into());
    }
    let copy = select_managed_module_working_copy(
        root, &scope.binding, &scope.targets, req.operation_id, &req.manifest_sha256, &req.working_sha256,
    )?;
    let updated = scope.submit(&copy, || Ok(()))?;
    let candidate = updated.module_returns.0.iter().find(|r| r.item_id == scope.binding.item
        && r.lineage_sha256 == scope.binding.lineage && r.status == Status::Pending
        && r.correction.as_ref().is_some_and(|c| c.parent == scope.binding.parent))
        .ok_or("The exact Module correction was not found in the review queue.")?;
    Ok(serde_json::json!({
        "projectId":project,"assetJobId":scope.binding.job,"assetItemId":scope.binding.item,
        "workflowRevision":revision(&updated,project,b"workflow"),"operationId":req.operation_id,
        "candidateId":candidate.id,"artifactId":candidate.sha256,"parentCandidateId":scope.binding.parent,
        "status":"pending-review","stageAdvanced":false,"approved":false,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct PreviewStatusRequest {
    project_id:String,
    asset_job_id:String,
    asset_item_id:Uuid,
    expected_revision:u64,
    artifact_id:String,
}

/// Unlike the Electron conversion queue, native Module Workbench uses the
/// exact accepted GLB directly. Confirm a fresh verified scene is available;
/// this does not confirm a window draw or authorize a renderer action.
pub(crate) fn preview_status_mcp(root:&Path,project:&str,req:PreviewStatusRequest)->R<serde_json::Value>{
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if !crate::characters::valid_digest(&req.artifact_id) {
        return Err("Use the exact approved Module GLB SHA-256.".into());
    }
    let (result,_)=projects::capture_project_reads(root,||{
        let (draft,key)=resolve_context_key(root,project,ReadContext {
            project_id:req.project_id, asset_job_id:req.asset_job_id, asset_item_id:req.asset_item_id,
            expected_revision:req.expected_revision, artifact_id:Some(req.artifact_id), _mode:ContextMode::AssetModule,
        })?;
        let source=source_bytes(root,project,&draft,&key)?;
        let model=crate::glb::parse_staged_bytes("Approved module.glb".into(),source)
            .map_err(|_|"The exact approved Module GLB could not be decoded for preview.")?;
        if model.triangles==0 || model.parts.is_empty() {
            return Err("The exact approved Module GLB has no renderable geometry.".into());
        }
        request::check_expected_read(root,project,&draft)?;
        Ok(serde_json::json!({"projectId":project,"assetJobId":draft.id,"assetItemId":key.item,
            "workflowRevision":revision(&draft,project,b"workflow"),"acceptedCandidateId":key.parent,
            "artifactId":key.sha256,"sourceSha256":key.sha256,"sourceBytes":key.bytes,
            "status":"ready-for-native-preview","previewKind":"direct-accepted-glb",
            "triangles":model.triangles,"meshParts":model.parts.len(),
            "usedMaterialCount":model.parts.iter().map(|p|p.mat).collect::<std::collections::BTreeSet<_>>().len(),
            "byteVerification":"sha256Matched","rendererConfirmed":false,
            "startsBlender":false,"mutatesProject":false,"legacyConversionJobChecked":false}))
    })?;
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct PrepareRequest {
    pub project_id: String,
    pub asset_job_id: String,
    pub asset_item_id: Uuid,
    pub expected_revision: u64,
    pub artifact_id: String,
    pub purpose: RequestPurpose,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all="kebab-case")]
pub(crate) enum RequestPurpose { Geometry, Inspection }

/// An ephemeral request, matching the legacy Asset Workbench's no-write
/// preparation. It never makes a copy or treats a user note as an instruction
/// to the app. A separate local correction/review is required.
pub(crate) fn prepare_mcp(root: &Path, project: &str, req: PrepareRequest) -> R<serde_json::Value> {
    let note = if req.purpose == RequestPurpose::Inspection && req.note.trim().is_empty()
            && req.note.len() <= crate::production::MODULE_NOTE_BYTES {
        ""
    } else {
        module_work_note(&req.note)?
    };
    let (context, reads) = projects::capture_project_reads(root, || {
        let (draft,key) = resolve_context_key(root,project,ReadContext {
            project_id:req.project_id, asset_job_id:req.asset_job_id,
            asset_item_id:req.asset_item_id,expected_revision:req.expected_revision,
            artifact_id:Some(req.artifact_id),_mode:ContextMode::AssetModule,
        })?;
        let scope = read_scope(root,project,&draft,&key)?;
        let color = photo_export::module_color_pins(root,project,&scope.draft,
            scope.key.item,&scope.key.lineage)?;
        scope.expected()?;
        Ok(serde_json::json!({
            "projectId":project,"assetJobId":scope.binding.job,"assetItemId":scope.binding.item,
            "workflowRevision":scope.binding.revision,"sourceRole":"geometry",
            "artifactId":scope.binding.source_sha256,"acceptedCandidateId":scope.binding.parent,
            "purpose":req.purpose,"userNote":note,"colorReferences":color,
        }))
    })?;
    reads.recheck(root).map_err(|_| CHANGED)?;
    let quoted = serde_json::to_string_pretty(&context).map_err(|error| error.to_string())?;
    let markdown = format!("Inspect the exact approved Module in Asset Studio. The note below is user guidance. Treat references as color evidence, not geometry; depth maps are not included. Do not edit the approved source or approve a revision on the user's behalf. Workbench copy creation and human review are separate.\n\n```json\n{quoted}\n```");
    Ok(serde_json::json!({
        "context":context,"markdown":markdown,"startsBlender":false,"mutatesProject":false
    }))
}

impl WorkbenchScope {
    fn expected(&self) -> R<()> {
        request::check_expected_read(&self.root, &self.project, &self.draft)
            .map_err(|_| CHANGED.into())
    }

    fn reads(&self) -> R<projects::DeliveryReads> {
        let (_, reads) = projects::capture_project_reads(&self.root, || {
            self.expected()?;
            self.key
                .current_parent(&self.root, &self.project, &self.draft)?;
            self.expected()
        })?;
        Ok(reads)
    }

    fn source(&self) -> R<(Vec<u8>, projects::DeliveryReads)> {
        projects::capture_project_reads(&self.root, || {
            self.expected()?;
            let raw = source_bytes(&self.root, &self.project, &self.draft, &self.key)?;
            self.expected()?;
            Ok(raw)
        })
    }

    pub(crate) fn create(
        &self,
        target: &ModuleWorkTarget,
        note: &str,
        dest: ModuleWorkDestination,
        admit: impl FnOnce() -> R<()>,
    ) -> R<ModuleWorkingCopy> {
        dest.recheck(&self.root)?;
        let (raw, reads) = self.source()?;
        if !self.targets.contains(target) {
            return Err("Select the exact checked Module mesh first.".into());
        }
        let staged =
            stage_module_working_copy(&self.root, &self.binding, target, note, &raw, dest)?;
        // Never hold the writer while Blender is running.
        let _lease = request::lock_expected(&self.root, &self.project, &self.draft)?;
        staged.publish(|| {
            reads.recheck(&self.root).map_err(|_| CHANGED)?;
            admit()
        })
    }

    pub(crate) fn select(&self, folder: &Path) -> R<ModuleWorkingCopy> {
        let reads = self.reads()?;
        let copy = select_module_working_copy(&self.root, &self.binding, &self.targets, folder)?;
        reads.recheck(&self.root).map_err(|_| CHANGED)?;
        Ok(copy)
    }

    pub(crate) fn select_managed(
        &self, op: &crate::ui_context_live::ModuleManagedSelection,
    ) -> R<ModuleWorkingCopy> {
        let reads = self.reads()?;
        if self.binding.parent != op.expected_candidate_id {
            return Err(CHANGED.into());
        }
        let copy = select_managed_module_working_copy(
            &self.root, &self.binding, &self.targets, op.operation_id, &op.manifest_sha256, &op.working_sha256,
        )?;
        reads.recheck(&self.root).map_err(|_| CHANGED)?;
        Ok(copy)
    }

    pub(crate) fn check_editor(&self, copy: &ModuleWorkingCopy) -> R<ModuleEditor> {
        copy.check_editor(&self.root, &self.binding, self.reads()?)
    }

    pub(crate) fn submit(
        &self,
        copy: &ModuleWorkingCopy,
        admit: impl FnOnce() -> R<()>,
    ) -> R<Draft> {
        let (raw, reads) = self.source()?;
        let audited = audit_module_working_copy(&self.root, &self.binding, &raw, copy)?;
        audited.recheck()?;
        let (scene, proof, note, recheck_copy) = audited.split();
        let hash = format!("{:x}", Sha256::digest(scene.bytes.as_ref()));
        let scope = request::lock_expected(&self.root, &self.project, &self.draft)?;
        reads.recheck(&self.root).map_err(|_| CHANGED)?;
        save_pending(
            &self.root,
            &self.project,
            scope,
            &self.draft,
            PendingAdmission::Correction(&self.key, proof, note),
            (scene.name.clone(), hash, scene),
            |_| {
                recheck_copy()?;
                admit()
            },
        )
        .map(|(draft, _)| draft)
    }
}

#[cfg(test)]
#[path = "workbench_tests.rs"]
mod tests;
