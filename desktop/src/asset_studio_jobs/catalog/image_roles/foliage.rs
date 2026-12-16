//! Exact one-master foliage generation and portable paired human review.
//! No provider or MCP decisions. Assembly can only read the exact active pair.
use super::{candidate::AcceptedColor, request, *};
use crate::{
    glb,
    production::{asset_foliage as cards, exact_partition_files, publish_reference_folder},
};

pub(crate) const STORE: &str = "asset-studio-foliage";
const RECEIPT: &str = "receipt.json";
const MAX_ROWS: usize = 128;
const MAX_PIXELS: u64 = 32_000_000;
const MAX_RECEIPT: u64 = 32 * 1024;
const DAMAGED: &str = "The exact saved foliage atlas and cards are incomplete, damaged or unsafe.";
const CHANGED: &str = "The foliage job or its exact accepted views changed. Reopen Geometry.";
const CLOSED: &str = "This exact foliage role is no longer awaiting review. Reopen Geometry.";
const UNSAFE: &str = "Unsafe local foliage storage.";
const FILES: [&str; 6] = [
    cards::ATLAS,
    cards::MAP,
    cards::MODELS[0],
    cards::MODELS[1],
    cards::MODELS[2],
    RECEIPT,
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(Vec<Record>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ViewPin {
    role: cards::Role,
    pub(super) candidate_id: Uuid,
    pub(super) sha256: String,
    pub(super) context_sha256: String,
    pub(super) bytes: u64,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl ViewPin {
    fn valid(&self) -> bool {
        !self.candidate_id.is_nil()
            && digest(&self.sha256)
            && digest(&self.context_sha256)
            && (1..=128 * 1024 * 1024).contains(&self.bytes)
            && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
            && u64::from(self.width) * u64::from(self.height) <= 16_000_000
    }
}

fn digest(value: &str) -> bool {
    crate::characters::valid_digest(value)
}
fn sha(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Binding {
    job_id: String,
    workflow_id: String,
    item_id: Uuid,
    views: [ViewPin; 4],
}

impl Binding {
    fn valid(&self, draft: &Draft) -> bool {
        let mut ids = HashSet::new();
        self.job_id == draft.id
            && self.workflow_id == draft.workflow_id
            && !self.item_id.is_nil()
            && self.views.iter().zip(cards::Role::ORDER).all(|(v, role)| {
                v.valid()
                    && v.role == role
                    && ids.insert(v.candidate_id)
                    && draft.color_candidates.owns_foliage_color(
                        &request::Target {
                            item_id: self.item_id,
                            role: role.slot().into(),
                        },
                        v,
                    )
            })
            && self
                .views
                .iter()
                .map(|v| u64::from(v.width) * u64::from(v.height))
                .sum::<u64>()
                <= MAX_PIXELS
    }
    fn fingerprint(&self) -> R<String> {
        let mut bytes = b"asset-studio/foliage-cards/v1\0".to_vec();
        serde_json::to_writer(&mut bytes, self).map_err(|_| DAMAGED)?;
        Ok(sha(&bytes))
    }
    fn map_views(&self) -> [(cards::Role, &str, u32, u32); 4] {
        std::array::from_fn(|i| {
            let v = &self.views[i];
            (v.role, v.sha256.as_str(), v.width, v.height)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    operation_id: Uuid,
    atlas_candidate_id: Uuid,
    card_candidate_id: Uuid,
    binding: Binding,
    dependency_fingerprint: String,
    receipt_bytes: u64,
    receipt_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    atlas_review: Option<HumanReview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    geometry_review: Option<HumanReview>,
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
}

fn inactive(value: &bool) -> bool {
    !value
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DecisionTag {
    Accepted,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reviewer {
    Human,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HumanReview {
    decision: DecisionTag,
    reviewed_by: Reviewer,
    reviewed_at_unix_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReviewRole {
    Atlas,
    Cards,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Pending,
    Accepted,
    Rejected,
}

impl Status {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Accepted => "Accepted",
            Self::Rejected => "Rejected",
        }
    }
}

impl Record {
    fn status(&self, role: ReviewRole) -> Status {
        match match role {
            ReviewRole::Atlas => &self.atlas_review,
            ReviewRole::Cards => &self.geometry_review,
        }
        .as_ref()
        .map(|r| r.decision)
        {
            None => Status::Pending,
            Some(DecisionTag::Accepted) => Status::Accepted,
            Some(DecisionTag::Rejected) => Status::Rejected,
        }
    }
    fn pair_accepted(&self) -> bool {
        self.status(ReviewRole::Atlas) == Status::Accepted
            && self.status(ReviewRole::Cards) == Status::Accepted
    }
    fn review_open(&self) -> bool {
        self.status(ReviewRole::Atlas) != Status::Rejected
            && self.status(ReviewRole::Cards) != Status::Rejected
            && !self.pair_accepted()
    }
    fn valid_reviews(&self) -> bool {
        (!self.active || self.pair_accepted())
            && !(self.status(ReviewRole::Atlas) == Status::Rejected
                && self.status(ReviewRole::Cards) == Status::Rejected)
            && [&self.atlas_review, &self.geometry_review]
                .into_iter()
                .flatten()
                .all(|r| r.reviewed_at_unix_ms != 0)
    }
    fn key(&self) -> Key {
        Key {
            operation_id: self.operation_id,
            item: self.binding.item_id,
            receipt_sha: self.receipt_sha256.clone(),
            atlas_candidate_id: self.atlas_candidate_id,
            card_candidate_id: self.card_candidate_id,
            atlas: self.status(ReviewRole::Atlas),
            geometry: self.status(ReviewRole::Cards),
            review_open: self.review_open(),
            active: self.active,
        }
    }
    fn review_summary(&self) -> Value {
        let mut data = json!({
            "atlasStatus":self.status(ReviewRole::Atlas),"geometryStatus":self.status(ReviewRole::Cards),
            "active":self.active,"reviewOpen":self.review_open(),
        });
        if let Some(review) = &self.atlas_review {
            data["atlasReview"] = json!(review);
        }
        if let Some(review) = &self.geometry_review {
            data["geometryReview"] = json!(review);
        }
        data
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PayloadFile {
    name: String,
    bytes: u64,
    sha256: String,
}

impl PayloadFile {
    fn valid(&self, name: &str, cap: u64) -> bool {
        self.name == name && (1..=cap).contains(&self.bytes) && digest(&self.sha256)
    }
    fn from_model(name: &str, value: cards::ModelFile) -> Self {
        Self {
            name: name.into(),
            bytes: value.bytes,
            sha256: value.sha256,
        }
    }
    fn model(&self) -> cards::ModelFile {
        cards::ModelFile {
            bytes: self.bytes,
            sha256: self.sha256.clone(),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    schema_version: u8,
    operation_id: Uuid,
    atlas_candidate_id: Uuid,
    card_candidate_id: Uuid,
    binding: Binding,
    dependency_fingerprint: String,
    blender_report_sha256: String,
    plane_count: u8,
    directed_faces: u8,
    triangle_count: u8,
    files: [PayloadFile; 5],
}

impl Receipt {
    fn valid(&self, row: &Record) -> bool {
        self.schema_version == 1
            && self.operation_id == row.operation_id
            && self.atlas_candidate_id == row.atlas_candidate_id
            && self.card_candidate_id == row.card_candidate_id
            && self.binding == row.binding
            && self.dependency_fingerprint == row.dependency_fingerprint
            && digest(&self.blender_report_sha256)
            && self.plane_count == 3
            && self.directed_faces == 6
            && self.triangle_count == 12
            && self
                .files
                .iter()
                .zip(FILES)
                .zip([
                    cards::ATLAS_BYTES,
                    cards::MAP_BYTES,
                    cards::MODEL_BYTES,
                    cards::MODEL_BYTES,
                    cards::MODEL_BYTES,
                ])
                .all(|((item, name), cap)| item.valid(name, cap))
    }
}

impl Records {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::asset_studio_jobs) fn valid(&self, draft: &Draft) -> bool {
        let mut ids = HashSet::new();
        let mut open_lineage = HashSet::new();
        let mut active_items = HashSet::new();
        let mut accepted_items = HashSet::new();
        self.0.len() <= MAX_ROWS
            && self.0.iter().all(|r| {
                [r.operation_id, r.atlas_candidate_id, r.card_candidate_id]
                    .into_iter()
                    .all(|id| {
                        !id.is_nil()
                            && !r.binding.views.iter().any(|v| v.candidate_id == id)
                            && id != r.binding.item_id
                            && ids.insert(id)
                    })
                    && r.binding.valid(draft)
                    && r.binding
                        .fingerprint()
                        .is_ok_and(|fp| fp == r.dependency_fingerprint)
                    && r.valid_reviews()
                    && {
                        let lineage = (r.binding.item_id, &r.dependency_fingerprint);
                        !open_lineage.contains(&lineage)
                            && (!r.review_open() || open_lineage.insert(lineage))
                    }
                    && (!r.active || active_items.insert(r.binding.item_id))
                    && {
                        if r.pair_accepted() {
                            accepted_items.insert(r.binding.item_id);
                        }
                        true
                    }
                    && (1..=MAX_RECEIPT).contains(&r.receipt_bytes)
                    && digest(&r.receipt_sha256)
            })
            && active_items == accepted_items
    }

    pub(in crate::asset_studio_jobs) fn backup_files(
        &self,
        root: &Path,
    ) -> R<Vec<(PathBuf, String)>> {
        let mut out = Vec::new();
        for row in &self.0 {
            let rel = row.folder();
            let sealed = row.open(root, &rel)?;
            out.push((rel.join(RECEIPT), row.receipt_sha256.clone()));
            out.extend(
                sealed
                    .receipt
                    .files
                    .into_iter()
                    .map(|f| (rel.join(f.name), f.sha256)),
            );
        }
        Ok(out)
    }

    pub(in crate::asset_studio_jobs) fn summary(&self) -> Value {
        json!(
            self.0
                .iter()
                .map(|row| {
                    let mut summary = row.review_summary();
                    summary["itemId"] = json!(row.binding.item_id);
                    summary["operationId"] = json!(row.operation_id);
                    summary["atlasCandidateId"] = json!(row.atlas_candidate_id);
                    summary["cardCandidateId"] = json!(row.card_candidate_id);
                    summary["verification"] = json!("notChecked");
                    summary["dependencyFingerprint"] = json!(row.dependency_fingerprint);
                    summary
                })
                .collect::<Vec<_>>()
        )
    }
}

pub(crate) fn allowed_backup(job: &str, item: &str, operation: &str, name: &str) -> bool {
    let exact_uuid =
        |s: &str| Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s);
    valid_id(job)
        && exact_uuid(item)
        && exact_uuid(operation)
        && item != operation
        && FILES.contains(&name)
}

struct Sealed {
    receipt: Receipt,
    map: cards::AtlasMap,
    atlas: image::RgbaImage,
    stamps: Vec<(PathBuf, fs::Metadata)>,
}

impl Sealed {
    fn recheck(&self, root: &Path, folder: &Path) -> R<()> {
        checked_folder(root, folder)?;
        for (path, previous) in &self.stamps {
            let now = projects::open_regular_member(root, path)
                .and_then(|f| f.metadata().map_err(|_| DAMAGED.into()))
                .map_err(|_| DAMAGED)?;
            if !crate::viewer_inspect::same_object(previous, &now) {
                return Err(DAMAGED.into());
            }
        }
        Ok(())
    }
}

fn checked_folder(root: &Path, folder: &Path) -> R<()> {
    if projects::checked(root, folder)
        .map_err(|_| DAMAGED)?
        .is_none_or(|f| !f.is_dir())
    {
        return Err(DAMAGED.into());
    }
    let absolute = root.join(folder);
    if projects::directory(&absolute).map_err(|_| DAMAGED)? != absolute {
        return Err(DAMAGED.into());
    }
    exact_partition_files(&absolute, FILES.into_iter().map(str::to_owned))
        .map_err(|_| DAMAGED.into())
}

fn read_member(
    root: &Path,
    path: &Path,
    bytes: u64,
    expected: &str,
    sink: impl Write,
) -> R<fs::Metadata> {
    let file = projects::open_regular_member(root, path).map_err(|_| DAMAGED)?;
    let meta = file.metadata().map_err(|_| DAMAGED)?;
    if meta.len() != bytes
        || projects::stream(file, sink, bytes).map_err(|_| DAMAGED)?.1 != expected
    {
        return Err(DAMAGED.into());
    }
    Ok(meta)
}

impl Record {
    fn parent(&self) -> PathBuf {
        Path::new(STORE)
            .join(&self.binding.job_id)
            .join(self.binding.item_id.to_string())
    }
    fn folder(&self) -> PathBuf {
        self.parent().join(self.operation_id.to_string())
    }

    fn open(&self, root: &Path, folder: &Path) -> R<Sealed> {
        checked_folder(root, folder)?;
        let mut data = Vec::new();
        let relative = folder.join(RECEIPT);
        let stamp = read_member(
            root,
            &relative,
            self.receipt_bytes,
            &self.receipt_sha256,
            &mut data,
        )?;
        let mut stamps = vec![(relative, stamp)];
        let receipt: Receipt = serde_json::from_slice(&data).map_err(|_| DAMAGED)?;
        if !receipt.valid(self) {
            return Err(DAMAGED.into());
        }
        let mut read_blob = |idx: usize, sink: &mut Vec<u8>| -> R<()> {
            sink.clear();
            let spec = &receipt.files[idx];
            let relative = folder.join(&spec.name);
            let stamp = read_member(root, &relative, spec.bytes, &spec.sha256, sink)?;
            stamps.push((relative, stamp));
            Ok(())
        };
        read_blob(1, &mut data)?;
        let map: cards::AtlasMap = serde_json::from_slice(&data).map_err(|_| DAMAGED)?;
        if !map.bound(&receipt.files[0].sha256, self.binding.map_views()) {
            return Err(DAMAGED.into());
        }
        read_blob(0, &mut data)?;
        let atlas = cards::decode_atlas(&data, &map).map_err(|_| DAMAGED)?;
        for spec in &receipt.files[2..] {
            let relative = folder.join(&spec.name);
            let stamp = read_member(root, &relative, spec.bytes, &spec.sha256, std::io::sink())?;
            stamps.push((relative, stamp));
        }
        let sealed = Sealed {
            receipt,
            map,
            atlas,
            stamps,
        };
        sealed.recheck(root, folder)?;
        Ok(sealed)
    }
}

fn current_draft<'a>(book: &'a Book, job: &str) -> R<&'a Draft> {
    if !valid_id(job) {
        return Err("Use the exact native Asset Studio job ID.".into());
    }
    book.drafts
        .iter()
        .find(|row| row.id == job)
        .ok_or_else(|| "Asset Studio draft not found in this project.".into())
}

struct OriginalStamps([(PathBuf, fs::Metadata); 4]);

impl OriginalStamps {
    fn read(root: &Path, colors: &[AcceptedColor; 4]) -> R<Self> {
        let mut files = Vec::with_capacity(4);
        for (role, color) in cards::Role::ORDER.into_iter().zip(colors) {
            let relative = color
                .path
                .strip_prefix(root)
                .map_err(|_| CHANGED)?
                .to_path_buf();
            let stamp = color.verify_original_bytes(root).map_err(|_| {
                format!(
                    "Foliage {} no longer matches the accepted original image.",
                    role.label()
                )
            })?;
            files.push((relative, stamp));
        }
        let proof = Self(files.try_into().map_err(|_| CHANGED)?);
        proof.recheck(root)?;
        Ok(proof)
    }
    fn recheck(&self, root: &Path) -> R<()> {
        for (role, (path, earlier)) in cards::Role::ORDER.into_iter().zip(&self.0) {
            let current = projects::open_regular_member(root, path)
                .ok()
                .and_then(|file| file.metadata().ok());
            if !current.is_some_and(|found| crate::viewer_inspect::same_object(earlier, &found)) {
                return Err(format!(
                    "Foliage {} changed during verification. Reopen Geometry.",
                    role.label()
                ));
            }
        }
        Ok(())
    }
}

fn resolve(
    root: &Path,
    project: &str,
    draft: &Draft,
    item_id: Uuid,
) -> R<(Binding, [AcceptedColor; 4], OriginalStamps)> {
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before building foliage cards.".into());
    }
    require_images_catalog(draft)?;
    let plan = request::verified_inputs(root, draft)?;
    let (binding, colors) = bind(root, project, draft, item_id, plan.as_deref())?;
    let stamps = OriginalStamps::read(root, &colors)?;
    Ok((binding, colors, stamps))
}

/// Assembly readiness and delivery share this strictly read-only gate. Keep
/// the Geometry-only `resolve` for generation, preview and human decisions.
pub(in crate::asset_studio_jobs) fn assembly_source(
    root: &Path,
    project: &str,
    draft: &Draft,
    item_id: Uuid,
) -> R<crate::asset_studio_jobs::assembly::Source> {
    use crate::asset_studio_jobs::assembly::{FoliagePin, FoliageSource, Source};
    if !draft.stage.shows_geometry_results() {
        return Err("Open Assembly after accepting foliage in Geometry.".into());
    }
    require_images_catalog(draft)?;
    let row = draft
        .foliage_cards
        .0
        .iter()
        .find(|r| r.binding.item_id == item_id && r.active && r.pair_accepted() && r.valid_reviews())
        .ok_or("Accept both the current foliage atlas and its cards in Geometry.")?;
    let plan = request::verified_inputs(root, draft)?;
    let (binding, colors) = bind(root, project, draft, item_id, plan.as_deref())?;
    if row.binding != binding || binding.fingerprint()? != row.dependency_fingerprint {
        return Err("The approved foliage pair belongs to older views. Review the current pair in Geometry.".into());
    }
    let originals = OriginalStamps::read(root, &colors)?;
    let folder = row.folder();
    let sealed = row.open(root, &folder)?;
    let atlas = &sealed.receipt.files[0];
    let glb = &sealed.receipt.files[4];
    let media = sealed.map.media(&sealed.atlas);
    sealed.recheck(root, &folder)?;
    originals.recheck(root)?;
    Ok(Source {
        relative: folder.join(&glb.name),
        candidate: row.card_candidate_id,
        artifact: row.operation_id,
        lineage: row.dependency_fingerprint.clone(),
        sha256: glb.sha256.clone(),
        bytes: glb.bytes,
        foliage: Some(FoliageSource {
            pin: FoliagePin {
                atlas_candidate_id: row.atlas_candidate_id,
                receipt_sha256: row.receipt_sha256.clone(),
                atlas_bytes: atlas.bytes,
                atlas_sha256: atlas.sha256.clone(),
            },
            atlas_relative: folder.join(&atlas.name),
            media,
        }),
    })
}

fn bind(
    root: &Path,
    project: &str,
    draft: &Draft,
    item_id: Uuid,
    plan: Option<&str>,
) -> R<(Binding, [AcceptedColor; 4])> {
    let item = retained_items(draft)
        .iter()
        .find(|row| row.id == Some(item_id) && row.route == Route::Foliage)
        .ok_or("Choose the exact current Foliage master in this job.")?;
    let inputs = cards::Role::ORDER
        .into_iter()
        .map(|role| {
            let preview = request::render_with_plan(
                root,
                project,
                draft,
                request::Target {
                    item_id,
                    role: role.slot().into(),
                },
                plan,
            )?;
            draft
                .color_candidates
                .settled_foliage_color(root, &draft.id, &preview)
                .map_err(|why| format!("{} / {}: {why}", item.name, role.label()))
        })
        .collect::<R<Vec<_>>>()?;
    let colors: [AcceptedColor; 4] = inputs.try_into().map_err(|_| CHANGED)?;
    let views = std::array::from_fn(|i| {
        let color = &colors[i];
        ViewPin {
            role: cards::Role::ORDER[i],
            candidate_id: color.id,
            sha256: color.sha256.clone(),
            context_sha256: color.context_sha256.clone(),
            bytes: color.bytes,
            width: color.width,
            height: color.height,
        }
    });
    let binding = Binding {
        job_id: draft.id.clone(),
        workflow_id: draft.workflow_id.clone(),
        item_id,
        views,
    };
    if colors
        .iter()
        .map(|v| u64::from(v.width) * u64::from(v.height))
        .sum::<u64>()
        > MAX_PIXELS
    {
        return Err("The four foliage inputs exceed the 32 million pixel limit.".into());
    }
    if !binding.valid(draft) {
        return Err(CHANGED.into());
    }
    Ok((binding, colors))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: Mode,
    item_id: Uuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Foliage,
}

struct Built {
    draft: Draft,
    row: Record,
    receipt: Receipt,
    created: bool,
}

pub(crate) fn run_mcp(
    root: &Path,
    project: &str,
    Request {
        project_id,
        id,
        expected_revision,
        mode: Mode::Foliage,
        item_id,
    }: Request,
) -> R<Value> {
    if project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let result = build(root, project, &id, expected_revision, item_id)?;
    let relative = result.row.folder();
    let rel = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let mut result_value = json!({
        "operationId":result.row.operation_id,"itemId":item_id,"created":result.created,
        "atlasCandidateId":result.row.atlas_candidate_id,"cardCandidateId":result.row.card_candidate_id,
        "workflowRevision":revision(&result.draft,project,b"workflow"),
        "dependencyFingerprint":result.row.dependency_fingerprint,"directory":rel(&relative),
        "receiptSha256":result.row.receipt_sha256,"receiptBytes":result.row.receipt_bytes,
        "receiptPath":rel(&relative.join(RECEIPT)),"receipt":result.receipt,
    });
    for (key, value) in result
        .row
        .review_summary()
        .as_object()
        .expect("review object")
    {
        result_value[key.as_str()] = value.clone();
    }
    Ok(result_value)
}

pub(crate) fn desktop_build(
    root: &Path,
    project: &str,
    shown: &Draft,
    item: Uuid,
) -> R<(Draft, bool)> {
    let result = build(
        root,
        project,
        &shown.id,
        revision(shown, project, b"workflow"),
        item,
    )?;
    Ok((result.draft, result.created))
}

fn build(root: &Path, project: &str, id: &str, expected: u64, item: Uuid) -> R<Built> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = current_draft(&book, id)?;
    if revision(draft, project, b"workflow") != expected {
        return Err(CHANGED.into());
    }
    let (binding, colors, _) = resolve(root, project, draft, item)?;
    let fingerprint = binding.fingerprint()?;
    if let Some(row) = draft
        .foliage_cards
        .0
        .iter()
        .rev()
        .find(|r| r.binding == binding)
    {
        let sealed = row.open(root, &row.folder())?;
        check_project(root, project)?;
        let latest = Book::load(root)?;
        let (now, _, originals) = resolve(root, project, draft, item)?;
        if current_draft(&latest, id)? != draft || now != binding {
            return Err(CHANGED.into());
        }
        sealed.recheck(root, &row.folder())?;
        originals.recheck(root)?;
        if row.review_open() {
            return Ok(Built {
                draft: draft.clone(),
                row: row.clone(),
                receipt: sealed.receipt,
                created: false,
            });
        }
        // This explicit, fresh revision request may replace a resolved pair.
        // It never silently repairs a corrupt current package or changes a
        // prior accepted pointer while Blender is building its replacement.
    }
    if draft.foliage_cards.0.len() >= MAX_ROWS {
        return Err("This job reached the local foliage version limit.".into());
    }
    let scratch = tempfile::Builder::new()
        .prefix("aetherflow-foliage-")
        .tempdir()
        .map_err(|_| "Cannot allocate a private folder for foliage generation.")?;
    let work = scratch.path().canonicalize().map_err(|_| UNSAFE)?;
    let mut builder = cards::AtlasBuilder::new();
    for (role, source) in cards::Role::ORDER.into_iter().zip(&colors) {
        let pixels = source
            .verified_pixels(root)
            .map_err(|_| format!("Cannot verify the original Foliage {} image.", role.label()))?;
        builder.add(role, &source.sha256, &pixels.into_rgba8())?;
    }
    let (map, atlas) = builder.finish(&work)?;
    let map_raw = serde_json::to_vec(&map).map_err(|_| DAMAGED)?;
    let atlas_file = cards::hash_member(&work, cards::ATLAS, cards::ATLAS_BYTES)?;
    if !map.bound(&atlas_file.1, binding.map_views()) || map_raw.len() as u64 > cards::MAP_BYTES {
        return Err(DAMAGED.into());
    }
    let (models, report) = cards::run_cards(&work, &map, &atlas)?;
    let [blend, fbx, glb] = models;
    let mut row = Record {
        operation_id: Uuid::new_v4(),
        atlas_candidate_id: Uuid::new_v4(),
        card_candidate_id: Uuid::new_v4(),
        binding,
        dependency_fingerprint: fingerprint,
        receipt_bytes: 0,
        receipt_sha256: String::new(),
        atlas_review: None,
        geometry_review: None,
        active: false,
    };
    let receipt = Receipt {
        schema_version: 1,
        operation_id: row.operation_id,
        atlas_candidate_id: row.atlas_candidate_id,
        card_candidate_id: row.card_candidate_id,
        binding: row.binding.clone(),
        dependency_fingerprint: row.dependency_fingerprint.clone(),
        blender_report_sha256: report,
        plane_count: 3,
        directed_faces: 6,
        triangle_count: 12,
        files: [
            PayloadFile {
                name: cards::ATLAS.into(),
                bytes: atlas_file.0,
                sha256: atlas_file.1,
            },
            PayloadFile {
                name: cards::MAP.into(),
                bytes: map_raw.len() as u64,
                sha256: sha(&map_raw),
            },
            PayloadFile::from_model(cards::MODELS[0], blend),
            PayloadFile::from_model(cards::MODELS[1], fbx),
            PayloadFile::from_model(cards::MODELS[2], glb),
        ],
    };
    let raw = serde_json::to_vec(&receipt).map_err(|_| DAMAGED)?;
    row.receipt_bytes = raw.len() as u64;
    row.receipt_sha256 = sha(&raw);
    if row.receipt_bytes > MAX_RECEIPT || !receipt.valid(&row) {
        return Err(DAMAGED.into());
    }
    drop(atlas);
    let saved = publish(root, project, draft, &row, &receipt, &raw, &map_raw, &work)?;
    Ok(Built {
        draft: saved,
        row,
        receipt,
        created: true,
    })
}

fn create(path: &Path) -> R<fs::File> {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| UNSAFE.into())
}

fn write_exact(path: &Path, bytes: &[u8]) -> R<()> {
    let mut file = create(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| UNSAFE.into())
}

fn publish(
    root: &Path,
    project: &str,
    shown: &Draft,
    row: &Record,
    receipt: &Receipt,
    raw: &[u8],
    map_raw: &[u8],
    work: &Path,
) -> R<Draft> {
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    let original = Book::load(root)?;
    if current_draft(&original, &shown.id)? != shown
        || resolve(root, project, shown, row.binding.item_id)?.0 != row.binding
    {
        return Err(CHANGED.into());
    }
    let previous = if let Some(old) = shown
        .foliage_cards
        .0
        .iter()
        .rev()
        .find(|r| r.binding == row.binding)
    {
        if old.review_open() {
            return Err(CHANGED.into());
        }
        let relative = old.folder();
        Some((relative.clone(), old.open(root, &relative)?))
    } else {
        None
    };
    let mut next = Book::load(root)?;
    if next != original {
        return Err(CHANGED.into());
    }
    let draft = next
        .drafts
        .iter_mut()
        .find(|d| d.id == shown.id)
        .ok_or(CHANGED)?;
    draft.foliage_cards.0.push(row.clone());
    if !draft.valid() {
        return Err(DAMAGED.into());
    }
    let result = draft.clone();
    next.check_size()?;
    let parent = row.parent();
    let destination = root.join(row.folder());
    let mut made = Vec::new();
    let publishing = (|| -> R<()> {
        for dir in [
            PathBuf::from(STORE),
            Path::new(STORE).join(&shown.id),
            parent.clone(),
        ] {
            let full = root.join(&dir);
            match projects::checked(root, &dir).map_err(|_| UNSAFE)? {
                None => {
                    fs::create_dir(&full).map_err(|_| UNSAFE)?;
                    made.push(full.clone());
                }
                Some(metadata) if metadata.is_dir() => (),
                _ => return Err(UNSAFE.into()),
            }
            if projects::directory(&full).map_err(|_| UNSAFE)? != full {
                return Err(UNSAFE.into());
            }
        }
        let staging = tempfile::Builder::new()
            .prefix(".foliage-")
            .tempdir_in(root.join(&parent))
            .map_err(|_| UNSAFE)?;
        let stage = staging.path();
        for (i, spec) in receipt.files.iter().enumerate() {
            if i == 1 {
                write_exact(&stage.join(cards::MAP), map_raw)?;
                continue;
            }
            let relative = if i == 0 {
                PathBuf::from(&spec.name)
            } else {
                Path::new("outputs").join(&spec.name)
            };
            let mut output = create(&stage.join(&spec.name))?;
            read_member(work, &relative, spec.bytes, &spec.sha256, &mut output)?;
            output.sync_all().map_err(|_| UNSAFE)?;
        }
        write_exact(&stage.join(RECEIPT), raw)?;
        let relative = stage.strip_prefix(root).map_err(|_| UNSAFE)?;
        let sealed = row.open(root, relative)?;
        let (now, _, originals) = resolve(root, project, shown, row.binding.item_id)?;
        if sealed.receipt != *receipt || now != row.binding || Book::load(root)? != original {
            return Err(CHANGED.into());
        }
        check_project(root, project)?;
        if let Some((previous, proof)) = &previous {
            proof.recheck(root, previous)?;
        }
        sealed.recheck(root, relative)?;
        originals.recheck(root)?;
        projects::sync_dir(stage);
        publish_reference_folder(stage, &destination)
            .map_err(|_| "Cannot publish the exact new foliage package.")?;
        projects::sync_dir(&root.join(&parent));
        if let Err(why) = next.save(root) {
            for name in FILES {
                let _ = fs::remove_file(destination.join(name));
            }
            let _ = fs::remove_dir(&destination);
            projects::sync_dir(&root.join(&parent));
            return Err(why);
        }
        Ok(())
    })();
    if publishing.is_err() {
        for dir in made.into_iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
    publishing?;
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub(crate) operation_id: Uuid,
    item: Uuid,
    receipt_sha: String,
    atlas_candidate_id: Uuid,
    card_candidate_id: Uuid,
    atlas: Status,
    geometry: Status,
    review_open: bool,
    pub(crate) active: bool,
}

impl Key {
    pub(crate) fn status(&self, role: ReviewRole) -> Status {
        match role {
            ReviewRole::Atlas => self.atlas,
            ReviewRole::Cards => self.geometry,
        }
    }
    pub(crate) fn can_decide(&self, role: ReviewRole) -> bool {
        self.review_open && self.status(role) == Status::Pending
    }
}

pub(crate) struct View {
    pub(crate) item_id: Uuid,
    pub(crate) name: String,
    pub(crate) current: Option<Key>,
    pub(crate) accepted: Option<Key>,
    pub(crate) closed: Option<Key>,
    pub(crate) active_issue: Option<String>,
    pub(crate) earlier: usize,
    pub(crate) issue: Option<String>,
}

pub(crate) fn views(root: &Path, project: &str, shown: &Draft) -> R<Vec<View>> {
    let mut foliage = retained_items(shown)
        .iter()
        .filter(|r| r.route == Route::Foliage)
        .peekable();
    if foliage.peek().is_none() {
        return Ok(Vec::new());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    if shown.stage != Stage::Geometry || current_draft(&book, &shown.id)? != shown {
        return Err(CHANGED.into());
    }
    require_images_catalog(shown)?;
    let plan = request::verified_inputs(root, shown)?;
    let mut views = Vec::new();
    for item in foliage {
        let Some(item_id) = item.id else {
            continue;
        };
        let saved = shown
            .foliage_cards
            .0
            .iter()
            .filter(|r| r.binding.item_id == item_id);
        let old = saved.clone().count();
        let (mut current, mut accepted, mut closed, mut issue, mut active_issue) =
            (None, None, None, None, None);
        let active = saved.clone().find(|r| r.active);
        match bind(root, project, shown, item_id, plan.as_deref()) {
            Ok((binding, colors)) => {
                let latest = saved.clone().rfind(|r| r.binding == binding);
                if let Some(r) = latest {
                    if r.review_open() {
                        current = Some(r.key());
                    } else if !r.active {
                        closed = Some(r.key());
                    }
                }
                if let Some(r) = active {
                    if r.binding != binding {
                        active_issue = Some(
                            "Earlier approved pair kept. Its source views are no longer current."
                                .into(),
                        );
                    } else {
                        let checked = (|| -> R<()> {
                            let path = r.folder();
                            let sealed = r.open(root, &path)?;
                            let originals = OriginalStamps::read(root, &colors)?;
                            sealed.recheck(root, &path)?;
                            originals.recheck(root)
                        })();
                        match checked {
                            Ok(()) => accepted = Some(r.key()),
                            Err(why) => {
                                active_issue = Some(format!(
                                    "Earlier approved pair could not be verified: {why}"
                                ));
                                if latest.is_some_and(|row| row.operation_id == r.operation_id) {
                                    issue=Some("Restore the exact approved package before building another pair for these views.".into());
                                }
                            }
                        }
                    }
                }
            }
            Err(why) => {
                issue = Some(why);
                if active.is_some() {
                    active_issue = Some(
                        "Earlier approved pair kept. Current source views need review.".into(),
                    );
                }
            }
        }
        let visible = usize::from(current.is_some())
            + usize::from(accepted.is_some())
            + usize::from(closed.is_some());
        views.push(View {
            item_id,
            name: item.name.clone(),
            earlier: old - visible,
            current,
            accepted,
            closed,
            active_issue,
            issue,
        });
    }
    check_project(root, project)?;
    if current_draft(&Book::load(root)?, &shown.id)? != shown {
        return Err(CHANGED.into());
    }
    Ok(views)
}

fn sealed_for_view(
    root: &Path,
    project: &str,
    shown: &Draft,
    key: &Key,
) -> R<(Record, Sealed, String)> {
    check_project(root, project)?;
    if current_draft(&Book::load(root)?, &shown.id)? != shown {
        return Err(CHANGED.into());
    }
    let (binding, _, _) = resolve(root, project, shown, key.item)?;
    let row = shown
        .foliage_cards
        .0
        .iter()
        .find(|r| r.binding == binding && r.key() == *key)
        .ok_or(CHANGED)?;
    let sealed = row.open(root, &row.folder())?;
    let name = retained_items(shown)
        .iter()
        .find(|r| r.id == Some(key.item))
        .ok_or(CHANGED)?
        .name
        .clone();
    Ok((row.clone(), sealed, name))
}

fn verify_view(root: &Path, project: &str, shown: &Draft, row: &Record, sealed: &Sealed) -> R<()> {
    let (now, _, originals) = resolve(root, project, shown, row.binding.item_id)?;
    if now != row.binding || current_draft(&Book::load(root)?, &shown.id)? != shown {
        return Err(CHANGED.into());
    }
    check_project(root, project)?;
    sealed.recheck(root, &row.folder())?;
    originals.recheck(root)
}

/// Called only by the native Atlas or Cards decision control after its own
/// exact visible paint gate (Reject need not paint). Never an MCP handler.
pub(crate) fn review(
    root: &Path,
    project: &str,
    shown: &Draft,
    key: &Key,
    role: ReviewRole,
    decision: Decision,
) -> R<Draft> {
    fn target(draft: &Draft, key: &Key, role: ReviewRole) -> R<usize> {
        if draft.stage != Stage::Geometry {
            return Err(CHANGED.into());
        }
        let index = draft
            .foliage_cards
            .0
            .iter()
            .position(|r| r.key() == *key)
            .ok_or(CHANGED)?;
        if !draft.foliage_cards.0[index].key().can_decide(role) {
            return Err(CLOSED.into());
        }
        Ok(index)
    }
    check_project(root, project)?;
    let before = Book::load(root)?;
    let pending = current_draft(&before, &shown.id)?;
    if pending != shown {
        return Err(CHANGED.into());
    }
    target(pending, key, role)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let proof_book = Book::load(root)?;
    let pending = current_draft(&proof_book, &shown.id)?;
    if pending != shown {
        return Err(CHANGED.into());
    }
    let index = target(pending, key, role)?;
    let record = &pending.foliage_cards.0[index];
    let folder = record.folder();
    let sealed = record.open(root, &folder)?;
    let (now, _, originals) = resolve(root, project, pending, key.item)?;
    if now != record.binding {
        return Err(CHANGED.into());
    }
    let mut next = Book::load(root)?;
    if next != proof_book {
        return Err(CHANGED.into());
    }
    let draft = next
        .drafts
        .iter_mut()
        .find(|d| *d == shown)
        .ok_or(CHANGED)?;
    let review = HumanReview {
        decision: match decision {
            Decision::Accept => DecisionTag::Accepted,
            Decision::Reject => DecisionTag::Rejected,
        },
        reviewed_by: Reviewer::Human,
        reviewed_at_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .filter(|ms| *ms > 0)
            .ok_or("Cannot record the local foliage review time.")?,
    };
    let pair = &mut draft.foliage_cards.0[index];
    match role {
        ReviewRole::Atlas => pair.atlas_review = Some(review),
        ReviewRole::Cards => pair.geometry_review = Some(review),
    }
    if pair.pair_accepted() {
        for old in &mut draft.foliage_cards.0 {
            if old.binding.item_id == key.item {
                old.active = false;
            }
        }
        draft.foliage_cards.0[index].active = true;
    }
    if !draft.valid() {
        return Err("Invalid independent foliage review history.".into());
    }
    let result = draft.clone();
    check_project(root, project)?;
    sealed.recheck(root, &folder)?;
    originals.recheck(root)?;
    next.save(root)?;
    Ok(result)
}

pub(crate) fn preview_atlas(
    root: &Path,
    project: &str,
    shown: &Draft,
    key: &Key,
) -> R<image::RgbaImage> {
    let (row, package, _) = sealed_for_view(root, project, shown, key)?;
    verify_view(root, project, shown, &row, &package)?;
    Ok(package.atlas)
}

pub(crate) fn preview_cards(
    root: &Path,
    project: &str,
    shown: &Draft,
    key: &Key,
) -> R<(String, glb::Scene)> {
    let (row, package, name) = sealed_for_view(root, project, shown, key)?;
    let model = cards::read_card_model(
        root,
        &row.folder(),
        &package.receipt.files[4].model(),
        &package.map,
        &package.atlas,
    )?;
    verify_view(root, project, shown, &row, &package)?;
    Ok((name, model))
}

#[cfg(test)]
#[test]
fn native_foliage_v1_pending_rows_add_no_implicit_review_or_active_pointer() {
    let binding = Binding {
        job_id: "asset-studio-job-AABBCCDDEEFF".into(),
        workflow_id: "asset-studio-workflow-AABBCCDDEEFF".into(),
        item_id: Uuid::new_v4(),
        views: std::array::from_fn(|i| ViewPin {
            role: cards::Role::ORDER[i],
            candidate_id: Uuid::new_v4(),
            sha256: "a".repeat(64),
            context_sha256: "b".repeat(64),
            bytes: 8,
            width: 1,
            height: 1,
        }),
    };
    let legacy = json!({
        "operationId":Uuid::new_v4(),"atlasCandidateId":Uuid::new_v4(),"cardCandidateId":Uuid::new_v4(),
        "dependencyFingerprint":binding.fingerprint().unwrap(),"binding":binding,
        "receiptBytes":675,"receiptSha256":"c".repeat(64),
    });
    let row: Record = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&row).unwrap(), legacy);
    assert!(row.review_open());
    assert!(row.key().can_decide(ReviewRole::Atlas) && row.key().can_decide(ReviewRole::Cards));
    assert!(!row.active && row.valid_reviews());
    let mut invalid = legacy;
    invalid["active"] = json!(true);
    assert!(
        !serde_json::from_value::<Record>(invalid)
            .unwrap()
            .valid_reviews()
    );
}

#[cfg(test)]
#[test]
fn native_foliage_original_stamps_catch_late_in_place_accepted_reference_change() {
    let dir = tempfile::tempdir().unwrap();
    let raw = b"accepted original A";
    let colors = std::array::from_fn(|i| {
        let path = dir.path().join(format!("view-{i}.png"));
        fs::write(&path, raw).unwrap();
        AcceptedColor {
            id: Uuid::new_v4(),
            sha256: sha(raw),
            context_sha256: "b".repeat(64),
            name: format!("view-{i}.png"),
            path,
            bytes: raw.len() as u64,
            width: 1,
            height: 1,
        }
    });
    let exact = OriginalStamps::read(dir.path(), &colors).unwrap();
    assert!(exact.recheck(dir.path()).is_ok());
    std::thread::sleep(std::time::Duration::from_millis(5));
    fs::write(&colors[0].path, b"accepted original B").unwrap();
    assert!(
        exact
            .recheck(dir.path())
            .unwrap_err()
            .contains("Front changed during verification")
    );
    assert!(OriginalStamps::read(dir.path(), &colors).is_err());
}
