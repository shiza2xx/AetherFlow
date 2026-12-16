//! Native Asset Studio Assembly, separate from manual Prop jobs and the frozen
//! Asset Sets layout. Builds stay Pending until exact local human review.
#[path = "assembly_delivery.rs"]
pub(crate) mod delivery;
use super::*;
use crate::{
    characters::valid_digest,
    production::{
        AssemblyEvidence, AssemblyInput, AssemblyPlacement, SCENE_BLEND, SCENE_GLB,
        assembly_input_budget, exact_partition_files, publish_reference_folder, run_asset_assembly,
    },
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(crate) const STORE: &str = "asset-studio-scenes";
const RECEIPT: &str = "receipt.json";
const MAX_RECEIPT: u64 = 8 * 1024 * 1024;
const MAX_SCENES: usize = 128;
const CHANGED: &str = "The Assembly job or its exact accepted inputs changed. Reopen Assembly.";
const UNSAFE: &str = "Unsafe Assembly project storage.";
const OCCUPIED: &str = "A scene is already pending for these exact inputs.";
const NO_PROP_SCENE: &str = "Prop Sets export as independent models; they do not build a scene.";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) relative: PathBuf,
    pub(super) candidate: Uuid,
    pub(super) artifact: Uuid,
    pub(super) lineage: String,
    pub(super) sha256: String,
    pub(super) bytes: u64,
    pub(super) foliage: Option<FoliageSource>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FoliageSource {
    pub(super) pin: FoliagePin,
    pub(super) atlas_relative: PathBuf,
    pub(super) media: crate::production::asset_foliage::FoliageMedia,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct FoliagePin {
    pub(super) atlas_candidate_id: Uuid,
    pub(super) receipt_sha256: String,
    pub(super) atlas_bytes: u64,
    pub(super) atlas_sha256: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Master {
    #[serde(rename = "itemId")]
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) route: String,
    pub(crate) issues: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct Inputs {
    pub(super) masters: Vec<Master>,
    pub(super) placements: Vec<AssemblyPlacement>,
    pub(super) sources: BTreeMap<Uuid, Source>,
    pub(super) issues: Vec<String>,
    pub(super) warnings: Vec<String>,
}

impl Inputs {
    fn ready(&self) -> bool {
        self.issues.is_empty()
            && !self.masters.is_empty()
            && self
                .masters
                .iter()
                .all(|m| m.issues.is_empty() && self.sources.contains_key(&m.id))
    }

    fn first_issue(&self) -> String {
        if let Some(why) = self.issues.first() {
            return why.clone();
        }
        self.masters
            .iter()
            .find_map(|m| m.issues.first().map(|why| format!("{}: {why}", m.name)))
            .unwrap_or_else(|| {
                "Check all accepted catalog masters in Geometry before building.".into()
            })
    }

    fn authority(&self, draft: &Draft) -> Option<Authority> {
        if draft.mode != Mode::Composite || !self.ready() {
            return None;
        }
        let masters = self
            .masters
            .iter()
            .map(|m| MasterPin::from_source(m, &self.sources[&m.id]))
            .collect();
        let authority = Authority {
            job_id: draft.id.clone(),
            workflow_id: draft.workflow_id.clone(),
            mode: draft.mode,
            masters,
            placements: self.placements.clone(),
        };
        authority.valid(draft).then_some(authority)
    }
}

pub(super) fn placement_authority(inputs: &Inputs, draft: &Draft) -> R<String> {
    inputs.authority(draft).ok_or_else(|| inputs.first_issue())?.fingerprint()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MasterPin {
    item_id: Uuid,
    route: String,
    candidate_id: Uuid,
    artifact_id: Uuid,
    lineage_sha256: String,
    sha256: String,
    bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    foliage: Option<FoliagePin>,
}

impl MasterPin {
    fn from_source(master: &Master, source: &Source) -> Self {
        Self {
            item_id: master.id,
            route: master.route.clone(),
            candidate_id: source.candidate,
            artifact_id: source.artifact,
            lineage_sha256: source.lineage.clone(),
            sha256: source.sha256.clone(),
            bytes: source.bytes,
            foliage: source.foliage.as_ref().map(|f| f.pin.clone()),
        }
    }

    fn valid(&self) -> bool {
        !self.item_id.is_nil()
            && !self.candidate_id.is_nil()
            && !self.artifact_id.is_nil()
            && (1..=crate::glb::MAX_FILE).contains(&self.bytes)
            && valid_digest(&self.lineage_sha256)
            && valid_digest(&self.sha256)
            && match (self.route.as_str(), &self.foliage) {
                ("module" | "shared-prop", None) => true,
                ("foliage", Some(pin)) => {
                    self.candidate_id != self.artifact_id
                        && self.candidate_id != self.item_id
                        && self.artifact_id != self.item_id
                        && !pin.atlas_candidate_id.is_nil()
                        && ![self.item_id, self.candidate_id, self.artifact_id]
                            .contains(&pin.atlas_candidate_id)
                        && valid_digest(&pin.receipt_sha256)
                        && valid_digest(&pin.atlas_sha256)
                        && (1..=crate::production::asset_foliage::ATLAS_BYTES)
                            .contains(&pin.atlas_bytes)
                }
                _ => false,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Authority {
    job_id: String,
    workflow_id: String,
    mode: Mode,
    masters: Vec<MasterPin>,
    placements: Vec<AssemblyPlacement>,
}

impl Authority {
    fn valid(&self, draft: &Draft) -> bool {
        if self.job_id != draft.id
            || self.workflow_id != draft.workflow_id
            || self.mode != Mode::Composite
            || self.mode != draft.mode
            || !(1..=1000).contains(&self.masters.len())
            || !self.masters.windows(2).all(|p| p[0].item_id < p[1].item_id)
            || !self.placements.windows(2).all(|p| p[0].id < p[1].id)
        {
            return false;
        }
        let all: BTreeSet<_> = self.masters.iter().map(|m| m.item_id).collect();
        let placed: BTreeSet<_> = self.placements.iter().map(|p| p.master_item_id).collect();
        placed.is_subset(&all)
            && self
                .placements
                .iter()
                .all(|p| p.valid() && !all.contains(&p.id))
            && self.masters.iter().all(MasterPin::valid)
            && assembly_input_budget(
                placed.len(),
                self.placements.len(),
                self.masters
                    .iter()
                    .filter(|m| placed.contains(&m.item_id))
                    .map(|m| m.bytes),
            )
    }

    fn fingerprint(&self) -> R<String> {
        let encoded =
            serde_json::to_vec(self).map_err(|_| "Cannot pin the current scene inputs.")?;
        let mut hash = Sha256::new();
        hash.update(b"asset-studio/assembly-composite/v1\0");
        hash.update(encoded);
        Ok(format!("{:x}", hash.finalize()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReviewState {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HumanReview {
    reviewed_by: Reviewer,
    reviewed_at_unix_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reviewer {
    Human,
}

fn inactive(active: &bool) -> bool {
    !active
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: Uuid,
    operation_id: Uuid,
    dependency_fingerprint: String,
    status: ReviewState,
    // V1 records from the native Assemble-only build have neither field;
    // their immutable three-file receipts remain exactly the same.
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
    evidence: AssemblyEvidence,
    receipt_bytes: u64,
    receipt_sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Scenes(Vec<Record>);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SceneReceipt {
    schema_version: u8,
    candidate_id: Uuid,
    operation_id: Uuid,
    dependency_fingerprint: String,
    authority: Authority,
    evidence: AssemblyEvidence,
}

impl Record {
    fn valid(&self) -> bool {
        !self.id.is_nil()
            && !self.operation_id.is_nil()
            && self.id != self.operation_id
            && valid_digest(&self.dependency_fingerprint)
            && self.evidence.valid()
            && (1..=MAX_RECEIPT).contains(&self.receipt_bytes)
            && valid_digest(&self.receipt_sha256)
            && match self.status {
                ReviewState::Pending => !self.active && self.review.is_none(),
                ReviewState::Rejected => !self.active && self.has_human_review(),
                ReviewState::Accepted => self.has_human_review(),
            }
    }

    fn has_human_review(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|r| r.reviewed_at_unix_ms > 0)
    }

    fn folder(&self, draft: &Draft) -> PathBuf {
        Path::new(STORE).join(&draft.id).join(self.id.to_string())
    }

    fn read(&self, root: &Path, folder: &Path, draft: &Draft) -> R<SceneReceipt> {
        if !self.valid() {
            return Err("Malformed saved Assembly scene candidate.".into());
        }
        let names = [SCENE_BLEND, SCENE_GLB, RECEIPT];
        exact_partition_files(&root.join(folder), names.into_iter().map(str::to_owned))
            .map_err(|_| "The saved scene folder is incomplete, damaged or unsafe.")?;
        let mut raw = Vec::new();
        checked_copy(
            root,
            &folder.join(RECEIPT),
            self.receipt_bytes,
            &self.receipt_sha256,
            &mut raw,
        )?;
        let receipt: SceneReceipt =
            serde_json::from_slice(&raw).map_err(|_| "Malformed saved Assembly scene receipt.")?;
        if receipt.schema_version != 1
            || receipt.candidate_id != self.id
            || receipt.operation_id != self.operation_id
            || receipt.evidence != self.evidence
            || receipt.dependency_fingerprint != self.dependency_fingerprint
            || !receipt.authority.valid(draft)
            || receipt.authority.fingerprint()? != self.dependency_fingerprint
            || receipt.authority.placements.len() != self.evidence.instance_count
        {
            return Err(
                "The saved scene receipt does not match its exact job and placement evidence."
                    .into(),
            );
        }
        for (name, evidence) in [
            (SCENE_BLEND, &self.evidence.blend),
            (SCENE_GLB, &self.evidence.glb),
        ] {
            checked_copy(
                root,
                &folder.join(name),
                evidence.bytes,
                &evidence.sha256,
                std::io::sink(),
            )?;
        }
        Ok(receipt)
    }
}

impl Scenes {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn valid(&self) -> bool {
        let (mut ids, mut operations, mut pending_bindings) =
            (HashSet::new(), HashSet::new(), HashSet::new());
        let accepted = self.0.iter().any(|r| r.status == ReviewState::Accepted);
        self.0.len() <= MAX_SCENES
            && self.0.iter().filter(|r| r.active).count() == usize::from(accepted)
            && self.0.iter().all(|r| {
                r.valid()
                    && ids.insert(r.id)
                    && operations.insert(r.operation_id)
                    && (r.status != ReviewState::Pending
                        || pending_bindings.insert(&r.dependency_fingerprint))
            })
    }

    fn pending(&self, fingerprint: &str) -> Option<&Record> {
        self.0
            .iter()
            .find(|r| r.status == ReviewState::Pending && r.dependency_fingerprint == fingerprint)
    }

    fn active(&self) -> Option<&Record> {
        self.0
            .iter()
            .find(|r| r.active && r.status == ReviewState::Accepted)
    }

    pub(super) fn accepted_id(&self) -> Option<Uuid> {
        self.active().map(|r| r.id)
    }
    pub(super) fn summary(&self) -> Value {
        json!(self.0)
    }
    pub(super) fn backup_files(&self, root: &Path, draft: &Draft) -> R<Vec<(PathBuf, String)>> {
        let mut entries = Vec::new();
        for row in &self.0 {
            let dir = row.folder(draft);
            row.read(root, &dir, draft)?;
            entries.extend([
                (dir.join(SCENE_BLEND), row.evidence.blend.sha256.clone()),
                (dir.join(SCENE_GLB), row.evidence.glb.sha256.clone()),
                (dir.join(RECEIPT), row.receipt_sha256.clone()),
            ]);
        }
        Ok(entries)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Readiness {
    pub(crate) id: String,
    workflow_revision: u64,
    pub(crate) mode: Mode,
    pub(crate) stage: Stage,
    pub(crate) ready: bool,
    pub(crate) can_build_scene: bool,
    pub(crate) can_export: bool,
    pub(crate) export_blocker: Option<String>,
    pub(crate) placement_count: usize,
    pub(crate) masters: Vec<MasterReadiness>,
    pub(crate) issues: Vec<String>,
    pub(crate) warnings: Vec<String>,
    pub(crate) scene_status: &'static str,
    pub(crate) scene_candidate: Option<Uuid>,
    pub(crate) pending_scene: Option<SceneSlot>,
    pub(crate) accepted_scene: Option<SceneSlot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) placement_proposal: Option<catalog::placement::Review>,
    dependency_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SceneSlot {
    pub(crate) candidate_id: Uuid,
    pub(crate) status: &'static str,
    #[serde(skip)]
    pub(crate) key: Option<SceneReviewKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SceneReviewKey {
    pub(crate) id: Uuid,
    pub(crate) instance_count: usize,
    pub(crate) triangle_count: usize,
    project_id: String,
    job_id: String,
    workflow_id: String,
    workflow_revision: u64,
    operation_id: Uuid,
    state: ReviewState,
    active: bool,
    decision_paused: bool,
    dependency_fingerprint: String,
    receipt_sha256: String,
    blend_sha256: String,
    glb_sha256: String,
}

impl SceneReviewKey {
    pub(crate) fn pending(&self) -> bool {
        self.state == ReviewState::Pending
    }

    pub(crate) fn can_decide(&self) -> bool {
        self.pending() && !self.decision_paused
    }
}

impl Record {
    fn review_key(&self, project: &str, draft: &Draft, revision: u64) -> SceneReviewKey {
        SceneReviewKey {
            id: self.id,
            instance_count: self.evidence.instance_count,
            triangle_count: self.evidence.triangle_count,
            project_id: project.into(),
            job_id: draft.id.clone(),
            workflow_id: draft.workflow_id.clone(),
            workflow_revision: revision,
            operation_id: self.operation_id,
            state: self.status,
            active: self.active,
            decision_paused: catalog::placement::pending_id(draft).is_some(),
            dependency_fingerprint: self.dependency_fingerprint.clone(),
            receipt_sha256: self.receipt_sha256.clone(),
            blend_sha256: self.evidence.blend.sha256.clone(),
            glb_sha256: self.evidence.glb.sha256.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MasterReadiness {
    #[serde(flatten)]
    pub(crate) master: Master,
    pub(crate) ready: bool,
    candidate_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    sha256: Option<String>,
}

fn current_job<'a>(book: &'a Book, id: &str) -> R<&'a Draft> {
    book.drafts
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| "Asset Studio draft not found in this project.".into())
}

pub(crate) fn validate(root: &Path, project: &str, id: &str) -> R<Readiness> {
    validate_scoped(root, project, id, None)
}

pub(crate) fn validate_shown(root: &Path, project: &str, shown: &Draft) -> R<Readiness> {
    validate_scoped(root, project, &shown.id, Some(shown))
}

fn validate_scoped(root: &Path, project: &str, id: &str, shown: Option<&Draft>) -> R<Readiness> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = current_job(&book, id)?;
    if shown.is_some_and(|expected| expected != draft) {
        return Err(CHANGED.into());
    }
    let state = inspect(root, project, &book, draft)?;
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(CHANGED.into());
    }
    Ok(state)
}

fn inspect(root: &Path, project: &str, book: &Book, draft: &Draft) -> R<Readiness> {
    let inputs = catalog::assembly::resolve(root, project, book, draft)?;
    let ready = inputs.ready();
    let authority = inputs.authority(draft);
    let fingerprint = authority.as_ref().map(Authority::fingerprint).transpose()?;
    let placement_proposal = catalog::placement::inspection(draft, fingerprint.as_deref());
    let workflow_revision = catalog::revision(draft, project, b"workflow");
    let pending = fingerprint
        .as_deref()
        .and_then(|sha| draft.scenes.pending(sha));
    let check = |row: &Record, state| {
        if Some(&row.dependency_fingerprint) != fingerprint.as_ref() {
            return SceneSlot {
                candidate_id: row.id,
                status: "stale",
                key: None,
            };
        }
        let ok = row
            .read(root, &row.folder(draft), draft)
            .ok()
            .is_some_and(|receipt| Some(&receipt.authority) == authority.as_ref());
        SceneSlot {
            candidate_id: row.id,
            status: if ok { state } else { "unverified" },
            key: (ok && draft.stage == Stage::Assembly)
                .then(|| row.review_key(project, draft, workflow_revision)),
        }
    };
    let pending_scene = pending
        .or_else(|| {
            draft
                .scenes
                .0
                .iter()
                .rev()
                .find(|r| r.status == ReviewState::Pending)
        })
        .map(|row| check(row, "pending"));
    let accepted_scene = draft.scenes.active().map(|row| check(row, "accepted"));
    // Legacy primary fields describe the exact current Pending first. In
    // particular, a broken replacement cannot masquerade as its accepted A.
    let current = pending_scene
        .iter()
        .chain(&accepted_scene)
        .find(|r| r.status != "stale");
    let scene_status = if let Some(current) = current {
        current.status
    } else if draft.scenes.is_empty() {
        "missing"
    } else if fingerprint.as_ref().is_some_and(|sha| {
        draft
            .scenes
            .0
            .iter()
            .any(|r| r.status == ReviewState::Rejected && &r.dependency_fingerprint == sha)
    }) {
        "rejected"
    } else {
        "stale"
    };
    let scene_candidate = current.map(|r| r.candidate_id);
    let export_blocker =
        delivery::blocker(draft, &inputs, accepted_scene.as_ref().map(|a| a.status)).or_else(
            || {
                book.assembly_exports
                    .at_capacity()
                    .then(|| "The Asset Studio export history limit has been reached.".into())
            },
        );
    let mut issues = inputs.issues;
    let can_build_scene = draft.stage == Stage::Assembly
        && fingerprint.is_some()
        && placement_proposal.is_none()
        && pending.is_none()
        && draft.scenes.0.len() < MAX_SCENES;
    if draft.stage == Stage::Assembly && fingerprint.is_some() && draft.scenes.0.len() >= MAX_SCENES
    {
        issues.push("The Assembly scene history limit has been reached.".into());
    }
    Ok(Readiness {
        id: draft.id.clone(),
        workflow_revision,
        mode: draft.mode,
        stage: draft.stage,
        ready,
        can_build_scene,
        can_export: export_blocker.is_none(),
        export_blocker,
        placement_count: inputs.placements.len(),
        scene_status,
        scene_candidate,
        pending_scene,
        accepted_scene,
        placement_proposal,
        dependency_fingerprint: fingerprint,
        issues,
        warnings: inputs.warnings,
        masters: inputs
            .masters
            .into_iter()
            .map(|master| {
                let source = inputs.sources.get(&master.id);
                MasterReadiness {
                    master,
                    ready: source.is_some(),
                    candidate_id: source.map(|s| s.candidate),
                    artifact_id: source.map(|s| s.artifact),
                    sha256: source.map(|s| s.sha256.clone()),
                }
            })
            .collect(),
    })
}

fn review_target<'a>(
    book: &'a Book,
    project: &str,
    shown: &Draft,
    key: &SceneReviewKey,
) -> R<(&'a Draft, usize)> {
    let draft = current_job(book, &shown.id)?;
    if draft != shown
        || draft.stage != Stage::Assembly
        || draft.mode != Mode::Composite
        || catalog::revision(draft, project, b"workflow") != key.workflow_revision
    {
        return Err(CHANGED.into());
    }
    let index = draft
        .scenes
        .0
        .iter()
        .position(|r| {
            (r.status == ReviewState::Pending || (r.status == ReviewState::Accepted && r.active))
                && r.id == key.id
                && r.review_key(project, draft, key.workflow_revision) == *key
        })
        .ok_or(CHANGED)?;
    Ok((draft, index))
}

fn verify_review_authority(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
    row: &Record,
) -> R<Option<projects::DeliveryReads>> {
    let prove = || -> R<()> {
        let now = catalog::assembly::resolve(root, project, book, draft)?
            .authority(draft)
            .ok_or(CHANGED)?;
        if now.fingerprint()? != row.dependency_fingerprint {
            return Err(CHANGED.into());
        }
        // The exact output bytes must still agree after resolving masters.
        let receipt = row.read(root, &row.folder(draft), draft)?;
        if now != receipt.authority {
            return Err(CHANGED.into());
        }
        Ok(())
    };
    let custody = if catalog::assembly::has_foliage(draft) {
        Some(projects::capture_delivery_reads(root, prove)?.1)
    } else {
        prove()?;
        None
    };
    check_project(root, project)?;
    if Book::load(root)? != *book {
        return Err(CHANGED.into());
    }
    if let Some(proof) = &custody {
        proof.recheck(root).map_err(|_| CHANGED)?;
    }
    Ok(custody)
}

pub(crate) fn preview_scene(
    root: &Path,
    project: &str,
    shown: &Draft,
    key: &SceneReviewKey,
) -> R<(String, crate::glb::Scene)> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let (draft, index) = review_target(&book, project, shown, key)?;
    let row = &draft.scenes.0[index];
    let file = projects::open_regular_member(root, &row.folder(draft).join(SCENE_GLB))
        .map_err(|_| "The exact assembled GLB could not be opened.")?;
    let scene = crate::glb::load_sized_verified_stream(
        SCENE_GLB.into(),
        file,
        row.evidence.glb.bytes,
        &key.glb_sha256,
    )
    .map_err(|_| "The exact assembled GLB failed preview verification.")?;
    let _ = verify_review_authority(root, project, &book, draft, row)?;
    if scene.nodes.len() != row.evidence.mesh_count
        || scene.triangles != row.evidence.triangle_count
    {
        return Err("The saved scene preview does not match the assembled mesh evidence.".into());
    }
    Ok((draft.name.clone(), scene))
}

/// The only writer for a scene decision. This is a native UI action, never
/// exposed through project MCP. The UI separately validates the actual paint
/// of its exact selected surface before it can dispatch Accept.
pub(crate) fn review_scene(
    root: &Path,
    project: &str,
    shown: &Draft,
    key: &SceneReviewKey,
    decision: catalog::Decision,
) -> R<Draft> {
    check_project(root, project)?;
    if !key.can_decide() {
        return Err("Only a current Pending scene can be reviewed.".into());
    }
    {
        let before = Book::load(root)?;
        review_target(&before, project, shown, key)?;
    }
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let (saved, index) = review_target(&book, project, shown, key)?;
    if catalog::placement::pending_id(saved).is_some() {
        return Err(catalog::placement::REVIEW_FIRST.into());
    }
    let row = &saved.scenes.0[index];
    if row.status != ReviewState::Pending {
        return Err(CHANGED.into());
    }
    let custody = verify_review_authority(root, project, &book, saved, row)?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "Cannot record the local scene review time.")?;
    let reviewed_at_unix_ms = u64::try_from(at.as_millis())
        .ok()
        .filter(|ms| *ms > 0)
        .ok_or("Cannot record the local scene review time.")?;
    let draft = book
        .drafts
        .iter_mut()
        .find(|d| *d == shown)
        .ok_or(CHANGED)?;
    let accepted = matches!(decision, catalog::Decision::Accept);
    if accepted {
        // A decision on another scene can never be inferred from its file
        // name, bytes or previous status. Exactly this old active pointer
        // moves, while both versions' recorded human decisions are retained.
        for old in &mut draft.scenes.0 {
            old.active = false;
        }
    }
    let row = &mut draft.scenes.0[index];
    row.status = if accepted {
        ReviewState::Accepted
    } else {
        ReviewState::Rejected
    };
    row.active = accepted;
    row.review = Some(HumanReview {
        reviewed_by: Reviewer::Human,
        reviewed_at_unix_ms,
    });
    if !draft.scenes.valid() {
        return Err("Invalid human scene review history.".into());
    }
    let result = draft.clone();
    check_project(root, project)?;
    if let Some(proof) = &custody {
        proof.recheck(root).map_err(|_| CHANGED)?;
    }
    book.save(root)?;
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AssembleRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: AssembleMode,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum AssembleMode {
    Assemble,
}

struct Built {
    draft: Draft,
    row: Record,
}

pub(crate) fn assemble_for_mcp(root: &Path, project: &str, req: AssembleRequest) -> R<Value> {
    let AssembleMode::Assemble = req.mode;
    if project != req.project_id {
        return Err("The requested project does not match this session.".into());
    }
    let Built { draft, row } = assemble(root, project, &req.id, req.expected_revision)?;
    let folder = row.folder(&draft);
    let rel = |name| folder.join(name).to_string_lossy().replace('\\', "/");
    Ok(json!({
        "operationId":row.operation_id, "candidateId":row.id, "status":"pending",
        "workflowRevision":catalog::revision(&draft,project,b"workflow"),
        "dependencyFingerprint":row.dependency_fingerprint,
        "instanceCount":row.evidence.instance_count,"meshCount":row.evidence.mesh_count,
        "triangleCount":row.evidence.triangle_count,
        "outputs":[
            {"format":"blend","relativePath":rel(SCENE_BLEND),"bytes":row.evidence.blend.bytes,"sha256":row.evidence.blend.sha256},
            {"format":"glb","relativePath":rel(SCENE_GLB),"bytes":row.evidence.glb.bytes,"sha256":row.evidence.glb.sha256},
        ],
        "receipt":{"relativePath":rel(RECEIPT),"bytes":row.receipt_bytes,"sha256":row.receipt_sha256}
    }))
}

pub(crate) fn desktop_build(root: &Path, project: &str, expected: &Draft) -> R<Draft> {
    assemble(
        root,
        project,
        &expected.id,
        catalog::revision(expected, project, b"workflow"),
    )
    .map(|b| b.draft)
}

fn require_build(draft: &Draft, project: &str, revision: u64) -> R<()> {
    if catalog::revision(draft, project, b"workflow") != revision {
        return Err(CHANGED.into());
    }
    if draft.stage != Stage::Assembly {
        return Err("Open Assembly before building a scene.".into());
    }
    if draft.mode != Mode::Composite {
        return Err(NO_PROP_SCENE.into());
    }
    if catalog::placement::pending_id(draft).is_some() {
        return Err(catalog::placement::REVIEW_FIRST.into());
    }
    if draft.scenes.0.len() >= MAX_SCENES {
        return Err("The Assembly scene history limit has been reached.".into());
    }
    Ok(())
}

fn assemble(root: &Path, project: &str, job: &str, revision: u64) -> R<Built> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = current_job(&book, job)?;
    require_build(draft, project, revision)?;
    let inputs = catalog::assembly::resolve(root, project, &book, draft)?;
    let authority = inputs
        .authority(draft)
        .ok_or_else(|| inputs.first_issue())?;
    let fingerprint = authority.fingerprint()?;
    if draft.scenes.pending(&fingerprint).is_some() {
        return Err(OCCUPIED.into());
    }
    let needed: BTreeSet<_> = authority
        .placements
        .iter()
        .map(|p| p.master_item_id)
        .collect();
    let sources = authority
        .masters
        .iter()
        .filter(|m| needed.contains(&m.item_id))
        .map(|m| {
            let source = &inputs.sources[&m.item_id];
            let file = projects::open_regular_member(root, &source.relative)
                .map_err(|_| "A placed accepted master could not be opened.")?;
            Ok(AssemblyInput {
                item_id: m.item_id,
                route: &m.route,
                bytes: source.bytes,
                sha256: &source.sha256,
                file,
                foliage: source.foliage.as_ref().map(|f| f.media),
            })
        })
        .collect::<R<Vec<_>>>()?;
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(CHANGED.into());
    }
    run_asset_assembly(
        sources,
        &authority.placements,
        &fingerprint,
        |evidence, output| {
            publish(
                root,
                project,
                draft,
                revision,
                &authority,
                &fingerprint,
                output,
                evidence,
            )
        },
    )
}

fn checked_copy(root: &Path, path: &Path, bytes: u64, sha: &str, sink: impl Write) -> R<()> {
    let unsuitable = "An exact Assembly file is missing, unsafe or failed SHA-256 verification.";
    let file = projects::open_regular_member(root, path).map_err(|_| unsuitable)?;
    if projects::stream(file, sink, bytes)
        .map_err(|_| unsuitable)?
        .1
        != sha
    {
        return Err(unsuitable.into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn publish(
    root: &Path,
    project: &str,
    draft: &Draft,
    revision: u64,
    authority: &Authority,
    fingerprint: &str,
    output: &Path,
    evidence: AssemblyEvidence,
) -> R<Built> {
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let before = Book::load(root)?;
    let index = before
        .drafts
        .iter()
        .position(|d| d == draft)
        .ok_or(CHANGED)?;
    require_build(&before.drafts[index], project, revision)?;
    let receipt = SceneReceipt {
        schema_version: 1,
        candidate_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        dependency_fingerprint: fingerprint.into(),
        authority: authority.clone(),
        evidence: evidence.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&receipt)
        .map_err(|_| "Cannot encode the verified scene receipt.")?;
    let row = Record {
        id: receipt.candidate_id,
        operation_id: receipt.operation_id,
        status: ReviewState::Pending,
        active: false,
        review: None,
        dependency_fingerprint: fingerprint.into(),
        evidence,
        receipt_bytes: bytes.len() as u64,
        receipt_sha256: format!("{:x}", Sha256::digest(&bytes)),
    };
    let mut after = Book::load(root)?;
    if after != before {
        return Err(CHANGED.into());
    }
    let current = catalog::assembly::resolve(root, project, &before, draft)?;
    if current.authority(draft).as_ref() != Some(authority) {
        return Err(CHANGED.into());
    }
    after.drafts[index].scenes.0.push(row.clone());
    if !after.drafts[index].scenes.valid() {
        return Err(OCCUPIED.into());
    }
    after.check_size()?;
    let parent = Path::new(STORE).join(&draft.id);
    let folder = root.join(&parent);
    let destination = root.join(row.folder(draft));
    let mut created_home = false;
    let mut created_parent = false;
    let check_dir = |member: &Path, created: &mut bool| -> R<()> {
        if projects::checked(root, member)
            .map_err(|_| UNSAFE)?
            .is_none()
        {
            fs::create_dir(root.join(member)).map_err(|_| UNSAFE)?;
            *created = true;
            projects::sync_dir(&root.join(member.parent().unwrap_or(Path::new(""))));
        }
        if !projects::checked(root, member)
            .map_err(|_| UNSAFE)?
            .is_some_and(|m| m.is_dir())
            || projects::directory(&root.join(member)).map_err(|_| UNSAFE)? != root.join(member)
        {
            return Err(UNSAFE.into());
        }
        Ok(())
    };
    let write = (|| -> R<()> {
        check_dir(Path::new(STORE), &mut created_home)?;
        check_dir(&parent, &mut created_parent)?;
        let stage = tempfile::Builder::new()
            .prefix(".assembly-")
            .tempdir_in(&folder)
            .map_err(|_| "Cannot stage the checked local scene.")?;
        let create = |name| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(stage.path().join(name))
                .map_err(|_| "Cannot stage an exact Assembly file.")
        };
        for (name, info) in [
            (SCENE_BLEND, &row.evidence.blend),
            (SCENE_GLB, &row.evidence.glb),
        ] {
            let mut dst = create(name)?;
            checked_copy(output, Path::new(name), info.bytes, &info.sha256, &mut dst)?;
            dst.sync_all()
                .map_err(|_| "Cannot sync an Assembly file.")?;
        }
        let mut manifest = create(RECEIPT)?;
        manifest
            .write_all(&bytes)
            .and_then(|()| manifest.sync_all())
            .map_err(|_| "Cannot sync the Assembly receipt.")?;
        projects::sync_dir(stage.path());
        // The retained master roster and all live authority are rechecked after
        // Blender and after copying the output, before the single publication.
        let latest = Book::load(root)?;
        if latest != before {
            return Err(CHANGED.into());
        }
        let prove = || -> R<()> {
            if catalog::assembly::resolve(root, project, &latest, draft)?
                .authority(draft).as_ref() != Some(authority)
            {
                return Err(CHANGED.into());
            }
            row.read(root, stage.path().strip_prefix(root).map_err(|_| UNSAFE)?, draft)?;
            Ok(())
        };
        let custody = if authority.masters.iter().any(|m| m.foliage.is_some()) {
            Some(projects::capture_delivery_reads(root, prove)?.1)
        } else {
            prove()?;
            None
        };
        if Book::load(root)? != before { return Err(CHANGED.into()); }
        check_project(root, project)?;
        if projects::directory(&folder).map_err(|_| UNSAFE)? != folder {
            return Err(UNSAFE.into());
        }
        if let Some(proof) = &custody {
            proof.recheck(root).map_err(|_| CHANGED)?;
        }
        publish_reference_folder(stage.path(), &destination)
            .map_err(|_| "Cannot publish the exact Assembly scene folder.")?;
        projects::sync_dir(&folder);
        if let Err(why) = after.save(root) {
            for name in [RECEIPT, SCENE_BLEND, SCENE_GLB] {
                let _ = fs::remove_file(destination.join(name));
            }
            let _ = fs::remove_dir(&destination);
            projects::sync_dir(&folder);
            return Err(why);
        }
        Ok(())
    })();
    if let Err(why) = write {
        if created_parent && fs::remove_dir(&folder).is_ok() {
            projects::sync_dir(&root.join(STORE));
        }
        if created_home && fs::remove_dir(root.join(STORE)).is_ok() {
            projects::sync_dir(root);
        }
        return Err(why);
    }
    Ok(Built {
        draft: after.drafts.remove(index),
        row,
    })
}

#[cfg(test)]
mod review_records {
    use super::*;

    fn v1(id: u128, source: &str) -> Value {
        json!({
            "id":Uuid::from_u128(id), "operationId":Uuid::from_u128(id + 100),
            "dependencyFingerprint":source.repeat(64), "status":"pending",
            "evidence":{
                "blend":{"bytes":42,"sha256":"b".repeat(64)},
                "glb":{"bytes":43,"sha256":"c".repeat(64)},
                "reportSha256":"d".repeat(64),"instanceCount":3,"meshCount":5,"triangleCount":52
            },
            "receiptBytes":128, "receiptSha256":"e".repeat(64)
        })
    }

    fn check(values: Vec<Value>) -> bool {
        serde_json::from_value::<Scenes>(json!(values)).is_ok_and(|scenes| scenes.valid())
    }

    fn reviewed(row: &Value, status: &str, active: bool) -> Value {
        let mut next = row.clone();
        next["status"] = json!(status);
        next["active"] = json!(active);
        next["review"] = json!({"reviewedBy":"human","reviewedAtUnixMs":100});
        next
    }

    #[test]
    fn native_assembly_review_reads_v1_pending_and_refuses_invalid_human_state() {
        let (a, b, c) = (v1(1, "a"), v1(2, "a"), v1(3, "f"));
        let saved = serde_json::from_value::<Record>(a.clone()).unwrap();
        assert!(saved.valid());
        assert_eq!(serde_json::to_value(saved).unwrap(), a);
        assert!(!check(vec![a.clone(), b.clone()]));
        assert!(check(vec![a.clone(), c.clone()]));

        let accepted = reviewed(&a, "accepted", true);
        let rejected = reviewed(&b, "rejected", false);
        assert!(check(vec![accepted.clone(), rejected, v1(4, "a")]));
        assert!(check(vec![accepted.clone(), b.clone()]));
        assert!(check(vec![
            reviewed(&a, "accepted", false),
            reviewed(&b, "accepted", true),
            c.clone()
        ]));
        assert!(!check(vec![reviewed(&a, "accepted", false)]));
        assert!(!check(vec![
            accepted.clone(),
            reviewed(&c, "accepted", true)
        ]));
        assert!(!check(vec![reviewed(&a, "pending", false)]));
        assert!(!check(vec![reviewed(&a, "rejected", true)]));
        for invalid in [
            json!({"reviewedBy":"human","reviewedAtUnixMs":0}),
            json!({"reviewedBy":"mcp","reviewedAtUnixMs":100}),
            json!(null),
        ] {
            let mut row = accepted.clone();
            row["review"] = invalid;
            assert!(!check(vec![row]));
        }
    }
}
