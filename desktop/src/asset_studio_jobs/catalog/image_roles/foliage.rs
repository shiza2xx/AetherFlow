//! Exact one-master foliage generation and portable paired Pending custody.
//! No provider, decision command or Assembly inputs are enabled here.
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
        let mut lineage = HashSet::new();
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
                    && lineage.insert((r.binding.item_id, &r.dependency_fingerprint))
                    && (1..=MAX_RECEIPT).contains(&r.receipt_bytes)
                    && digest(&r.receipt_sha256)
            })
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
        json!(self.0.iter().map(|row|json!({
            "itemId":row.binding.item_id,"operationId":row.operation_id,
            "atlasCandidateId":row.atlas_candidate_id,"cardCandidateId":row.card_candidate_id,
            "atlasStatus":"pending","geometryStatus":"pending","verification":"notChecked",
            "dependencyFingerprint":row.dependency_fingerprint,
        })).collect::<Vec<_>>())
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

fn resolve(
    root: &Path,
    project: &str,
    draft: &Draft,
    item_id: Uuid,
) -> R<(Binding, [AcceptedColor; 4])> {
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before building foliage cards.".into());
    }
    require_images_catalog(draft)?;
    let plan = request::verified_inputs(root, draft)?;
    let (binding, colors) = bind(root, project, draft, item_id, plan.as_deref())?;
    for (role, color) in cards::Role::ORDER.into_iter().zip(&colors) {
        color.verify_original_bytes(root).map_err(|_| {
            format!(
                "Foliage {} no longer matches the accepted original image.",
                role.label()
            )
        })?;
    }
    Ok((binding, colors))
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
    Ok(json!({
        "operationId":result.row.operation_id,"itemId":item_id,"created":result.created,
        "atlasCandidateId":result.row.atlas_candidate_id,"cardCandidateId":result.row.card_candidate_id,
        "atlasStatus":"pending","geometryStatus":"pending",
        "workflowRevision":revision(&result.draft,project,b"workflow"),
        "dependencyFingerprint":result.row.dependency_fingerprint,"directory":rel(&relative),
        "receiptSha256":result.row.receipt_sha256,"receiptBytes":result.row.receipt_bytes,
        "receiptPath":rel(&relative.join(RECEIPT)),"receipt":result.receipt,
    }))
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
    let (binding, colors) = resolve(root, project, draft, item)?;
    let fingerprint = binding.fingerprint()?;
    if let Some(row) = draft.foliage_cards.0.iter().find(|r| r.binding == binding) {
        let sealed = row.open(root, &row.folder())?;
        check_project(root, project)?;
        let latest = Book::load(root)?;
        if current_draft(&latest, id)? != draft || resolve(root, project, draft, item)?.0 != binding
        {
            return Err(CHANGED.into());
        }
        sealed.recheck(root, &row.folder())?;
        return Ok(Built {
            draft: draft.clone(),
            row: row.clone(),
            receipt: sealed.receipt,
            created: false,
        });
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
        if sealed.receipt != *receipt
            || resolve(root, project, shown, row.binding.item_id)?.0 != row.binding
            || Book::load(root)? != original
        {
            return Err(CHANGED.into());
        }
        check_project(root, project)?;
        sealed.recheck(root, relative)?;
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
}

pub(crate) struct View {
    pub(crate) item_id: Uuid,
    pub(crate) name: String,
    pub(crate) current: Option<Key>,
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
        // Bind the pending pair for presentation, but hash the resolved
        // originals and the whole package on the explicit Build/View actions.
        let (current, issue) = match bind(root, project, shown, item_id, plan.as_deref()) {
            Ok((binding, _)) => (
                saved.clone().find(|r| r.binding == binding).map(|r| Key {
                    operation_id: r.operation_id,
                    item: item_id,
                    receipt_sha: r.receipt_sha256.clone(),
                }),
                None,
            ),
            Err(why) => (None, Some(why)),
        };
        views.push(View {
            item_id,
            name: item.name.clone(),
            earlier: old - usize::from(current.is_some()),
            current,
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
    let (binding, _) = resolve(root, project, shown, key.item)?;
    let row = shown
        .foliage_cards
        .0
        .iter()
        .find(|r| {
            r.binding == binding
                && r.operation_id == key.operation_id
                && r.receipt_sha256 == key.receipt_sha
        })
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
    if resolve(root, project, shown, row.binding.item_id)?.0 != row.binding
        || current_draft(&Book::load(root)?, &shown.id)? != shown
    {
        return Err(CHANGED.into());
    }
    check_project(root, project)?;
    sealed.recheck(root, &row.folder())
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
