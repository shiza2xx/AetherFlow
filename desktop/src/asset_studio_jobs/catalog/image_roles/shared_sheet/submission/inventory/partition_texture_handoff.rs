//! Local texture handoff from human-approved, separated shared props.
//! The native partition already proves one joined mesh per assigned prop.
use super::*;
use crate::asset_studio_jobs::catalog::View as CatalogView;
use std::collections::{BTreeMap, hash_map::Entry as CacheEntry};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const TEXTURE_HANDOFF_STORE: &str = "asset-studio-shared-texture-handoffs";
const MANIFEST: &str = "handoff.json";
const MODEL: &str = "model.fbx";
const UNSAFE: &str = "Unsafe texture handoff project storage.";
const MAX_HANDOFFS: usize = 1000;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_ITEMS: usize = 64;
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TextureKind {
    Texture,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum HandoffScope {
    #[serde(rename = "separated-shared-props-v1")]
    SeparatedSharedProps,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TextureHandoffRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    kind: TextureKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Role {
    #[serde(rename = "image:front")]
    Front,
    #[serde(rename = "image:side")]
    Side,
}

impl Role {
    fn id(self) -> &'static str {
        match self {
            Self::Front => "image:front",
            Self::Side => "image:side",
        }
    }

    fn leaf(self, format: Format) -> String {
        let view = match self {
            Self::Front => "front",
            Self::Side => "side",
        };
        format!("color-{view}.{}", format.ext())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Png,
    Jpg,
    Webp,
}

impl Format {
    fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
        }
    }

    fn of(path: &Path) -> R<Self> {
        match path.extension().and_then(|e| e.to_str()) {
            Some("png") => Ok(Self::Png),
            Some("jpg") => Ok(Self::Jpg),
            Some("webp") => Ok(Self::Webp),
            _ => Err("Unsupported native original color file format.".into()),
        }
    }
}

pub(crate) fn texture_handoff_asset_name(name: &str) -> bool {
    matches!(
        name,
        MODEL
            | "color-front.png"
            | "color-front.jpg"
            | "color-front.webp"
            | "color-side.png"
            | "color-side.jpg"
            | "color-side.webp"
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FilePin {
    bytes: u64,
    sha256: String,
}

impl FilePin {
    fn valid(&self, limit: u64) -> bool {
        (1..=limit).contains(&self.bytes) && valid_digest(&self.sha256)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GeometryPin {
    candidate_id: Uuid,
    human_review: HumanReview,
    source: Pin,
    inventory_operation_id: Uuid,
    inventory_receipt_sha256: String,
    partition_operation_id: Uuid,
    partition_receipt_sha256: String,
    partition_report_sha256: String,
    mesh_object_count: u8,
    file: FilePin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ColorPin {
    role: Role,
    candidate_id: Uuid,
    context_sha256: String,
    format: Format,
    file: FilePin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Group {
    item_id: Uuid,
    item_name: String,
    geometry: GeometryPin,
    colors: Vec<ColorPin>,
}

impl Group {
    pub(super) fn material_reference(&self) -> Option<(&str, Uuid, &str)> {
        self.colors
            .first()
            .filter(|p| p.role == Role::Front)
            .map(|p| {
                (
                    self.item_name.as_str(),
                    p.candidate_id,
                    p.file.sha256.as_str(),
                )
            })
    }

    fn deliverables(&self) -> impl Iterator<Item = (String, &'static str, Uuid, &FilePin)> {
        std::iter::once((
            MODEL.to_owned(),
            "geometry",
            self.geometry.candidate_id,
            &self.geometry.file,
        ))
        .chain(
            self.colors
                .iter()
                .map(|c| (c.role.leaf(c.format), c.role.id(), c.candidate_id, &c.file)),
        )
    }

    pub(super) fn item(&self) -> Uuid {
        self.item_id
    }

    pub(super) fn baseline(&self) -> (Uuid, u64, &str) {
        (
            self.geometry.candidate_id,
            self.geometry.file.bytes,
            &self.geometry.file.sha256,
        )
    }

    pub(super) fn sheet(&self) -> Uuid {
        self.geometry.source.sheet_artifact_id
    }

    pub(super) fn fingerprint(&self) -> R<String> {
        let canonical =
            serde_json::to_vec(self).map_err(|_| "Cannot pin the exact material input lineage.")?;
        Ok(format!("{:x}", Sha256::digest(&canonical)))
    }

    pub(super) fn historical_binding(&self, book: &Book, draft: &Draft) -> bool {
        let g = &self.geometry;
        let Some(op) = book.shared_partitions.for_source(g.source.shared_source_id) else {
            return false;
        };
        let Some(inventory) = book
            .shared_inventories
            .find(&draft.id, g.inventory_operation_id)
        else {
            return false;
        };
        !self.item_id.is_nil()
            && valid_text(&self.item_name, 240, false)
            && g.mesh_object_count == 1
            && g.file.valid(512 * 1024 * 1024)
            && g.human_review.reviewed_at_unix_ms > 0
            && op.job_id == draft.id
            && op.operation_id == g.partition_operation_id
            && op.receipt_sha256 == g.partition_receipt_sha256
            && op.report_sha256 == g.partition_report_sha256
            && op.inventory_operation_id == inventory.operation_id
            && op.inventory_receipt_sha256 == g.inventory_receipt_sha256
            && inventory.receipt_sha256 == g.inventory_receipt_sha256
            && inventory.binding == g.source
            && op.candidate_ids.contains(&g.candidate_id)
            && draft.shared_geometry_returns.0.iter().any(|r| {
                r.id == g.candidate_id
                    && r.item_id == self.item_id
                    && r.operation_id == op.operation_id
                    && r.status == ReturnStatus::Accepted
                    && r.review.as_ref() == Some(&g.human_review)
                    && r.fbx_sha256 == g.file.sha256
            })
            && matches!(
                self.colors.as_slice(),
                [ColorPin {
                    role: Role::Front,
                    ..
                }] | [
                    ColorPin {
                        role: Role::Front,
                        ..
                    },
                    ColorPin {
                        role: Role::Side,
                        ..
                    }
                ]
            )
            && self.colors.iter().all(|c| {
                valid_digest(&c.context_sha256)
                    && c.file.valid(128 * 1024 * 1024)
                    && draft.color_candidates.retained_accepted_original(
                        self.item_id,
                        c.role.id(),
                        c.candidate_id,
                        &c.file.sha256,
                        &c.context_sha256,
                        c.file.bytes,
                        c.format.ext(),
                    )
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Waiting {
    item_id: Uuid,
    item_name: String,
    reason: WaitReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum WaitReason {
    #[serde(rename = "Accept a current separated prop model first.")]
    Geometry,
    #[serde(rename = "Accept the original current front color reference first.")]
    Front,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Handoff {
    schema_version: u8,
    scope: HandoffScope,
    kind: TextureKind,
    job_id: String,
    workflow_id: String,
    operation_id: Uuid,
    workflow_revision: u64,
    groups: Vec<Group>,
    waiting: Vec<Waiting>,
}

impl Handoff {
    fn desktop_summary(&self) -> TextureHandoffSummary {
        TextureHandoffSummary {
            operation_id: self.operation_id,
            props: self.groups.len(),
            files: self.files().count(),
            waiting: self
                .waiting
                .iter()
                .map(|w| {
                    (
                        w.item_name.clone(),
                        match w.reason {
                            WaitReason::Geometry => "Accept a current separated model.",
                            WaitReason::Front => "Accept the current original color Front.",
                        },
                    )
                })
                .collect(),
        }
    }

    fn valid(&self, book: &Book, draft: &Draft) -> bool {
        let mut items = HashSet::new();
        self.schema_version == 1
            && self.job_id == draft.id
            && self.workflow_id == draft.workflow_id
            && !self.operation_id.is_nil()
            && self.workflow_revision < (1 << 53)
            && !self.groups.is_empty()
            && self.groups.len() + self.waiting.len() <= MAX_ITEMS
            && self
                .groups
                .iter()
                .all(|group| items.insert(group.item_id) && group.historical_binding(book, draft))
            && self.waiting.iter().all(|w| {
                !w.item_id.is_nil()
                    && items.insert(w.item_id)
                    && valid_text(&w.item_name, 240, false)
            })
            && self
                .groups
                .iter()
                .flat_map(|g| g.deliverables().map(|(_, _, _, f)| f.bytes))
                .try_fold(0u64, u64::checked_add)
                .is_some_and(|n| n <= MAX_BYTES)
    }

    fn files(&self) -> impl Iterator<Item = (PathBuf, &FilePin)> {
        self.groups.iter().flat_map(|g| {
            g.deliverables()
                .map(move |(leaf, _, _, pin)| (Path::new(&g.item_id.to_string()).join(leaf), pin))
        })
    }

    fn reply(&self, project: &str, record: &HandoffRecord) -> Value {
        let directory = format!(
            "{TEXTURE_HANDOFF_STORE}/{}/{}",
            self.job_id, self.operation_id
        );
        let entries: Vec<_> = self
            .groups
            .iter()
            .flat_map(|g| {
                g.deliverables().map(|(leaf, role, id, file)| json!({
            "itemId":g.item_id,"itemName":g.item_name,"candidateId":id,"role":role,
            "path":format!("{}/{leaf}",g.item_id),"bytes":file.bytes,"sha256":file.sha256,
        }))
            })
            .collect();
        json!({"projectId":project,"jobId":self.job_id,"operationId":self.operation_id,
            "scope":self.scope,"kind":self.kind,"workflowRevision":self.workflow_revision,
            "status":if self.waiting.is_empty() {"ready"} else {"partial"},"directory":directory,
            "receiptSha256":record.sha256,"entries":entries,"waiting":self.waiting})
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HandoffRecord {
    job_id: String,
    operation_id: Uuid,
    bytes: u64,
    sha256: String,
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct TextureHandoffRecords(Vec<HandoffRecord>);

impl TextureHandoffRecords {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, drafts: &[&Draft]) -> bool {
        let mut ids = HashSet::new();
        self.0.len() <= MAX_HANDOFFS
            && self.0.iter().all(|r| {
                !r.operation_id.is_nil()
                    && ids.insert(r.operation_id)
                    && (1..=MAX_MANIFEST).contains(&r.bytes)
                    && valid_digest(&r.sha256)
                    && drafts.iter().any(|d| d.id == r.job_id)
            })
    }

    pub(in crate::asset_studio_jobs) fn backup_files(
        &self,
        root: &Path,
        book: &Book,
    ) -> R<Vec<(PathBuf, String)>> {
        let mut out = Vec::new();
        for record in &self.0 {
            let draft = book
                .owned_drafts()
                .find(|d| d.id == record.job_id)
                .ok_or("The texture handoff has no saved job.")?;
            let folder = record.folder();
            let package = record.read_package(root, &folder, book, draft)?;
            out.push((folder.join(MANIFEST), record.sha256.clone()));
            out.extend(
                package
                    .files()
                    .map(|(file, pin)| (folder.join(file), pin.sha256.clone())),
            );
        }
        Ok(out)
    }
}

fn exact_level(path: &Path, wanted: BTreeMap<String, bool>) -> R<()> {
    if projects::directory(path).ok().as_deref() != Some(path) {
        return Err(UNSAFE.into());
    }
    let mut unmatched = wanted;
    for f in fs::read_dir(path).map_err(|_| UNSAFE)? {
        let f = f.map_err(|_| UNSAFE)?;
        let kind = f.file_type().map_err(|_| UNSAFE)?;
        if !f.file_name().to_str().is_some_and(|name| {
            unmatched
                .remove(name)
                .is_some_and(|file| if file { kind.is_file() } else { kind.is_dir() })
        }) {
            return Err("The texture handoff contains an unexpected or unsafe entry.".into());
        }
    }
    if !unmatched.is_empty() {
        return Err("The texture handoff package is incomplete.".into());
    }
    Ok(())
}

impl HandoffRecord {
    fn folder(&self) -> PathBuf {
        Path::new(TEXTURE_HANDOFF_STORE)
            .join(&self.job_id)
            .join(self.operation_id.to_string())
    }

    fn read_package(&self, root: &Path, folder: &Path, book: &Book, draft: &Draft) -> R<Handoff> {
        self.read_package_observed(root, folder, book, draft, &mut |_, _| {})
    }

    fn read_package_observed(
        &self,
        root: &Path,
        folder: &Path,
        book: &Book,
        draft: &Draft,
        observe: &mut dyn FnMut(PathBuf, fs::Metadata),
    ) -> R<Handoff> {
        let member = folder.join(MANIFEST);
        let manifest = projects::open_regular_member(root, &member).map_err(|_| UNSAFE)?;
        let stamp = manifest.metadata().map_err(|_| UNSAFE)?;
        let mut raw = Vec::new();
        if !(1..=MAX_MANIFEST).contains(&self.bytes)
            || projects::stream(manifest, &mut raw, self.bytes)
                .map_err(|_| "The texture handoff receipt failed verification.")?
                .1
                != self.sha256
        {
            return Err("The texture handoff receipt failed verification.".into());
        }
        observe(member, stamp);
        let handoff: Handoff =
            serde_json::from_slice(&raw).map_err(|_| "Malformed texture handoff receipt.")?;
        if self.job_id != draft.id
            || handoff.operation_id != self.operation_id
            || !handoff.valid(book, draft)
        {
            return Err("The texture handoff does not match its authoritative job, geometry and original color lineage.".into());
        }
        exact_level(
            &root.join(folder),
            handoff
                .groups
                .iter()
                .map(|g| (g.item_id.to_string(), false))
                .chain(std::iter::once((MANIFEST.to_owned(), true)))
                .collect(),
        )?;
        for group in &handoff.groups {
            let dir = folder.join(group.item_id.to_string());
            let stamp = projects::checked(root, &dir)
                .map_err(|_| UNSAFE)?
                .filter(|m| m.is_dir())
                .ok_or(UNSAFE)?;
            exact_level(
                &root.join(&dir),
                group
                    .deliverables()
                    .map(|(leaf, _, _, _)| (leaf, true))
                    .collect(),
            )?;
            observe(dir, stamp);
        }
        for (file, pin) in handoff.files() {
            let member = folder.join(file);
            let stamp = stream_exact(root, &member, std::io::sink(), pin)?;
            observe(member, stamp);
        }
        Ok(handoff)
    }

    // The same verifier is used on private staged files before publication.
    // Only exported rows/roles are live authority, not the creation revision
    // or original waiting snapshot (both remain portable historical data).
    fn read_current(
        &self,
        root: &Path,
        project: &str,
        book: &Book,
        draft: &Draft,
        folder: &Path,
    ) -> R<Handoff> {
        self.read_current_observed(root, project, book, draft, folder, &mut |_, _| {})
    }

    fn read_current_observed(
        &self,
        root: &Path,
        project: &str,
        book: &Book,
        draft: &Draft,
        folder: &Path,
        observe: &mut dyn FnMut(PathBuf, fs::Metadata),
    ) -> R<Handoff> {
        let saved = self.read_package_observed(root, folder, book, draft, observe)?;
        let mut live = Live::new(root, project, book, draft)?;
        for old in &saved.groups {
            let roles: Vec<_> = old.colors.iter().map(|c| c.role).collect();
            let now = live.group(old.item_id, Some(&roles))?;
            if !now.is_ok_and(|g| g.manifest == *old) {
                return Err("The saved texture handoff is outdated. Prepare a new handoff from the current accepted inputs.".into());
            }
        }
        Ok(saved)
    }
}

pub(super) struct Live<'a> {
    root: &'a Path,
    project: &'a str,
    book: &'a Book,
    draft: &'a Draft,
    sheet: Option<Uuid>,
    reference_plan: Option<String>,
    partitions: HashMap<Uuid, Receipt>,
}

struct Pick {
    manifest: Group,
    sources: Vec<PathBuf>,
}

/// Use identical live authority for an incoming material without either
/// requiring or trusting a previously exported handoff directory.
pub(super) fn material_inputs(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
    item: Uuid,
) -> R<(Group, PathBuf)> {
    Live::new(root, project, book, draft)?.material_group(item)
}

impl<'a> Live<'a> {
    pub(super) fn new(
        root: &'a Path,
        project: &'a str,
        book: &'a Book,
        draft: &'a Draft,
    ) -> R<Self> {
        if draft.stage != Stage::Geometry {
            return Err("Open Geometry before checking this texture handoff.".into());
        }
        Self::verified(root, project, book, draft)
    }

    pub(super) fn for_assembly(
        root: &'a Path,
        project: &'a str,
        book: &'a Book,
        draft: &'a Draft,
    ) -> R<Self> {
        if !draft.stage.shows_geometry_results() {
            return Err("Open Geometry or Assembly before checking assembled inputs.".into());
        }
        Self::verified(root, project, book, draft)
    }

    fn verified(root: &'a Path, project: &'a str, book: &'a Book, draft: &'a Draft) -> R<Self> {
        require_images_catalog(draft)?;
        let reference_plan = request::verified_inputs(root, draft)?;
        let sheet = draft
            .shared_sheets
            .0
            .iter()
            .find(|r| r.active && r.status == Status::Accepted)
            .map(|r| r.id);
        Ok(Self {
            root,
            project,
            book,
            draft,
            sheet,
            reference_plan,
            partitions: HashMap::new(),
        })
    }

    pub(super) fn material_group(&mut self, item: Uuid) -> R<(Group, PathBuf)> {
        let pick = self.group(item, None)?.map_err(|reason| match reason {
            WaitReason::Geometry => {
                "Choose an exact shared prop with a current human-accepted separated model."
            }
            WaitReason::Front => {
                "Accept the exact current original color Front before returning a material."
            }
        })?;
        let baseline = pick
            .sources
            .into_iter()
            .next()
            .ok_or("The exact accepted FBX baseline is missing.")?;
        Ok((pick.manifest, baseline))
    }

    fn group(&mut self, item_id: Uuid, recorded: Option<&[Role]>) -> R<Result<Pick, WaitReason>> {
        let Some(item) = retained_items(self.draft)
            .iter()
            .find(|i| i.id == Some(item_id) && i.route == Route::SharedProp)
        else {
            return Ok(Err(WaitReason::Geometry));
        };
        let Some(row) = self.draft.shared_geometry_returns.0.iter().find(|r| {
            r.item_id == item_id
                && r.status == ReturnStatus::Accepted
                && r.active
                && Some(r.sheet_artifact_id) == self.sheet
        }) else {
            return Ok(Err(WaitReason::Geometry));
        };
        let op = self
            .book
            .shared_partitions
            .for_source(row.shared_source_id)
            .filter(|o| {
                o.job_id == self.draft.id
                    && o.operation_id == row.operation_id
                    && o.candidate_ids.contains(&row.id)
            })
            .ok_or("The active separated prop has no exact partition operation.")?;
        let package = match self.partitions.entry(op.operation_id) {
            CacheEntry::Occupied(entry) => entry.into_mut(),
            CacheEntry::Vacant(entry) => {
                let (model, inventory) = scoped_inputs(
                    self.root,
                    self.project,
                    self.book,
                    self.draft,
                    row.shared_source_id,
                    op.inventory_operation_id,
                )?;
                model.verify(self.root).map_err(
                    |_| "The accepted shared source GLB failed texture handoff verification.",
                )?;
                let input = inventory.read(self.root)?;
                entry.insert(op.read(self.root, &op.folder(), self.draft, &input)?)
            }
        };
        let (index, group) = package
            .evidence
            .groups
            .iter()
            .enumerate()
            .find(|(_, g)| g.item_id == item_id)
            .filter(|(i, _)| op.candidate_ids.get(*i) == Some(&row.id))
            .ok_or("The active prop has no exact verified one-mesh partition FBX.")?;
        // The native checked partition receipt proves one joined mesh per paired group.
        let geometry = GeometryPin {
            candidate_id: row.id,
            human_review: row
                .review
                .clone()
                .ok_or("The separated prop has no human decision.")?,
            source: package.binding.clone(),
            inventory_operation_id: op.inventory_operation_id,
            inventory_receipt_sha256: op.inventory_receipt_sha256.clone(),
            partition_operation_id: op.operation_id,
            partition_receipt_sha256: op.receipt_sha256.clone(),
            partition_report_sha256: op.report_sha256.clone(),
            mesh_object_count: 1,
            file: FilePin {
                bytes: group.fbx.bytes,
                sha256: group.fbx.sha256.clone(),
            },
        };
        let views = item.resolved_views()?;
        let configured = |role| {
            views.contains(&match role {
                Role::Front => CatalogView::Front,
                Role::Side => CatalogView::Side,
            })
        };
        let roles: Vec<_> = recorded.map_or_else(
            || {
                [Role::Front, Role::Side]
                    .into_iter()
                    .filter(|r| configured(*r))
                    .collect()
            },
            |roles| roles.to_vec(),
        );
        if !roles.contains(&Role::Front) || !roles.iter().all(|r| configured(*r)) {
            return Ok(Err(WaitReason::Front));
        }
        let mut sources = vec![op.folder().join(PartitionFormat::Fbx.file_name(index))];
        let mut colors = Vec::new();
        for role in roles {
            let preview = request::render_with_plan(
                self.root,
                self.project,
                self.draft,
                request::Target {
                    item_id,
                    role: role.id().to_owned(),
                },
                self.reference_plan.as_deref(),
            )?;
            let Some(color) = self.draft.color_candidates.checked_current_optional(
                self.root,
                &self.draft.id,
                &preview,
            )?
            else {
                if role == Role::Front || recorded.is_some() {
                    return Ok(Err(WaitReason::Front));
                }
                continue;
            };
            let format = Format::of(&color.path)?;
            sources.push(
                color
                    .path
                    .strip_prefix(self.root)
                    .map_err(|_| UNSAFE)?
                    .to_owned(),
            );
            colors.push(ColorPin {
                role,
                candidate_id: color.id,
                context_sha256: color.context_sha256,
                format,
                file: FilePin {
                    bytes: color.bytes,
                    sha256: color.sha256,
                },
            });
        }
        Ok(Ok(Pick {
            manifest: Group {
                item_id,
                item_name: item.name.clone(),
                geometry,
                colors,
            },
            sources,
        }))
    }
}

fn stream_exact(root: &Path, source: &Path, sink: impl Write, pin: &FilePin) -> R<fs::Metadata> {
    let file = projects::open_regular_member(root, source)
        .map_err(|_| "A checked texture handoff file is missing or unsafe.")?;
    let stamp = file.metadata().map_err(|_| UNSAFE)?;
    if projects::stream(file, sink, pin.bytes)
        .map_err(|_| "A checked texture handoff file failed verification.")?
        .1
        != pin.sha256
    {
        return Err("A checked texture handoff file failed verification.".into());
    }
    Ok(stamp)
}

pub(crate) fn prepare_texture_handoff(
    root: &Path,
    project: &str,
    req: TextureHandoffRequest,
) -> R<Value> {
    let (handoff, record) = prepare_texture_handoff_files(root, project, req, None, || Ok(()))?;
    Ok(handoff.reply(project, &record))
}

fn prepare_texture_handoff_files(
    root: &Path,
    project: &str,
    req: TextureHandoffRequest,
    expected: Option<&Draft>,
    running: impl Fn() -> R<()>,
) -> R<(Handoff, HandoffRecord)> {
    running()?;
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.id, req.expected_revision)?;
    if expected.is_some_and(|e| e != draft) {
        return Err(HANDOFF_CHANGED.into());
    }
    let mut live = Live::new(root, project, &book, draft)?;
    let mut picks = Vec::new();
    let mut waiting = Vec::new();
    for item in retained_items(draft)
        .iter()
        .filter(|i| i.route == Route::SharedProp)
    {
        let item_id = item.id.ok_or("Missing shared-prop master identity.")?;
        match live.group(item_id, None)? {
            Ok(group) => picks.push(group),
            Err(reason) => waiting.push(Waiting {
                item_id,
                item_name: item.name.clone(),
                reason,
            }),
        }
    }
    if picks.is_empty() {
        return Err("No current accepted separated props are eligible for texture handoff.".into());
    }
    let operation_id = Uuid::new_v4();
    let handoff = Handoff {
        schema_version: 1,
        scope: HandoffScope::SeparatedSharedProps,
        kind: req.kind,
        job_id: draft.id.clone(),
        workflow_id: draft.workflow_id.clone(),
        operation_id,
        workflow_revision: req.expected_revision,
        groups: picks.iter().map(|p| p.manifest.clone()).collect(),
        waiting,
    };
    if !handoff.valid(&book, draft) {
        return Err("Texture handoff exceeds its group or 4 GiB package limit, or has invalid accepted lineage.".into());
    }
    let bytes = serde_json::to_vec(&handoff).map_err(|_| "Cannot encode the texture handoff.")?;
    let record = HandoffRecord {
        job_id: draft.id.clone(),
        operation_id,
        bytes: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
    };
    let (_lease, mut current, selected) =
        lock_geometry(root, project, &req.id, req.expected_revision)?;
    if &selected != draft {
        return Err("The texture handoff inputs changed. Refresh before preparing another.".into());
    }
    let before =
        serde_json::to_vec(&current).map_err(|_| "Cannot pin the texture handoff index.")?;
    let home = Path::new(TEXTURE_HANDOFF_STORE);
    let parent = home.join(&req.id);
    let folder = root.join(&parent);
    let relative = record.folder();
    let final_folder = root.join(&relative);
    let check_dir = |path: &Path| -> R<bool> {
        match projects::checked(root, path).map_err(|_| UNSAFE)? {
            Some(meta) if meta.is_dir() => Ok(true),
            Some(_) => Err(UNSAFE.into()),
            None => Ok(false),
        }
    };
    let had_home = check_dir(home)?;
    let had_parent = check_dir(&parent)?;
    if projects::checked(root, &relative)
        .map_err(|_| UNSAFE)?
        .is_some()
    {
        return Err("The new texture handoff folder already exists.".into());
    }
    current.shared_texture_handoffs.0.push(record);
    if !current
        .shared_texture_handoffs
        .valid(&current.owned_drafts().collect::<Vec<_>>())
    {
        return Err("The texture handoff history or receipt limit was reached.".into());
    }
    current.check_size()?;
    let saved = current
        .shared_texture_handoffs
        .0
        .last()
        .ok_or("The texture handoff was not staged.")?;
    let saved_record = saved.clone();
    let publish = || -> R<(Handoff, HandoffRecord)> {
        running()?;
        ensure_dir(root, home).map_err(|_| UNSAFE)?;
        ensure_dir(root, &parent).map_err(|_| UNSAFE)?;
        let stage = tempfile::Builder::new()
            .prefix(".texture-handoff-")
            .tempdir_in(&folder)
            .map_err(|_| "Cannot allocate checked texture handoff storage.")?;
        let create = |path: &Path| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|_| "Cannot stage a checked texture handoff file.")
        };
        for pick in &picks {
            let target = stage.path().join(pick.manifest.item_id.to_string());
            fs::create_dir(&target).map_err(|_| "Cannot stage the exact prop folder.")?;
            for ((name, _, _, pin), source) in pick.manifest.deliverables().zip(&pick.sources) {
                let mut file = create(&target.join(name))?;
                stream_exact(root, source, &mut file, pin)?;
                file.sync_all()
                    .map_err(|_| "Cannot sync the checked texture handoff file.")?;
            }
            projects::sync_dir(&target);
        }
        let mut manifest = create(&stage.path().join(MANIFEST))?;
        manifest
            .write_all(&bytes)
            .and_then(|_| manifest.sync_all())
            .map_err(|_| "Cannot write the checked texture handoff receipt.")?;
        drop(manifest);
        projects::sync_dir(stage.path());
        let latest = Book::load(root)?;
        let actual = geometry(&latest, project, &req.id, req.expected_revision)?;
        let staging = stage.path().strip_prefix(root).map_err(|_| UNSAFE)?;
        let checked = saved.read_current(root, project, &latest, actual, staging)?;
        check_project(root, project)?;
        if serde_json::to_vec(&Book::load(root)?)
            .map_err(|_| "Cannot recheck the texture handoff index.")?
            != before
            || projects::directory(&folder).map_err(|_| UNSAFE)? != folder
        {
            return Err("The texture handoff inputs or folder changed before publication.".into());
        }
        running()?;
        crate::production::publish_reference_folder(stage.path(), &final_folder)
            .map_err(|_| "Cannot publish the checked texture handoff.")?;
        projects::sync_dir(&folder);
        if let Err(error) = running().and_then(|()| current.save(root)) {
            for (file, _) in handoff.files() {
                let _ = fs::remove_file(final_folder.join(file));
            }
            for group in &handoff.groups {
                let _ = fs::remove_dir(final_folder.join(group.item_id.to_string()));
            }
            let _ = fs::remove_file(final_folder.join(MANIFEST));
            let _ = fs::remove_dir(&final_folder);
            projects::sync_dir(&folder);
            return Err(error);
        }
        Ok((checked, saved_record))
    };
    let result = publish();
    if result.is_err() {
        if !had_parent && fs::remove_dir(&folder).is_ok() {
            projects::sync_dir(&root.join(home));
        }
        if !had_home && fs::remove_dir(root.join(home)).is_ok() {
            projects::sync_dir(root);
        }
    }
    result
}

const HANDOFF_CHANGED: &str =
    "The texture handoff changed. Reopen Geometry or prepare a new package.";

#[derive(Clone)]
pub(crate) struct TextureHandoffSummary {
    pub(crate) operation_id: Uuid,
    pub(crate) props: usize,
    pub(crate) files: usize,
    pub(crate) waiting: Vec<(String, &'static str)>,
}

/// A desktop-only, exact local folder result. The final dispatch guard uses
/// metadata from each hash-verified FD, not a path supplied by the UI/MCP.
pub(crate) struct CheckedTextureFolder {
    record: HandoffRecord,
    directory: fs::Metadata,
    members: Vec<(PathBuf, fs::Metadata)>,
    pub(crate) summary: TextureHandoffSummary,
}

impl CheckedTextureFolder {
    pub(crate) fn path_for_dispatch(
        &self,
        root: &Path,
        project: &str,
        expected: &Draft,
    ) -> R<PathBuf> {
        let (book, draft) = desktop_scope(root, project, expected)?;
        if latest_for(&book, &draft.id) != Some(&self.record) {
            return Err(HANDOFF_CHANGED.into());
        }
        let path = root.join(self.record.folder());
        if !crate::viewer_inspect::same_object(&self.directory, &folder_stamp(root, &self.record)?)
        {
            return Err(HANDOFF_CHANGED.into());
        }
        // Recheck bounded exact memberships, not file contents, on dispatch.
        // An extra nested entry must not hide behind intact known files or a
        // root folder whose own metadata did not change.
        let expected_level = |parent: &Path| {
            self.members
                .iter()
                .filter(|(member, _)| member.parent() == Some(parent))
                .filter_map(|(member, stamp)| {
                    Some((member.file_name()?.to_str()?.to_owned(), stamp.is_file()))
                })
                .collect()
        };
        exact_level(&path, expected_level(&self.record.folder()))?;
        for (member, stamp) in &self.members {
            let current = if stamp.is_dir() {
                let current = projects::checked(root, member)
                    .map_err(|_| UNSAFE)?
                    .filter(|m| m.is_dir())
                    .ok_or(UNSAFE)?;
                exact_level(&root.join(member), expected_level(member))?;
                current
            } else {
                projects::open_regular_member(root, member)
                    .map_err(|_| UNSAFE)?
                    .metadata()
                    .map_err(|_| UNSAFE)?
            };
            if !crate::viewer_inspect::same_object(stamp, &current) {
                return Err(HANDOFF_CHANGED.into());
            }
        }
        check_project(root, project)?;
        Ok(path)
    }
}

fn desktop_scope(root: &Path, project: &str, expected: &Draft) -> R<(Book, Draft)> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(
        &book,
        project,
        &expected.id,
        revision(expected, project, b"workflow"),
    )
    .map_err(|_| HANDOFF_CHANGED)?
    .clone();
    if &draft != expected {
        return Err(HANDOFF_CHANGED.into());
    }
    Ok((book, draft))
}

fn latest_for<'a>(book: &'a Book, job: &str) -> Option<&'a HandoffRecord> {
    book.shared_texture_handoffs
        .0
        .iter()
        .rev()
        .find(|r| r.job_id == job)
}

fn folder_stamp(root: &Path, record: &HandoffRecord) -> R<fs::Metadata> {
    let rel = record.folder();
    let full = root.join(&rel);
    let meta = projects::checked(root, &rel)
        .map_err(|_| UNSAFE)?
        .filter(|m| m.is_dir())
        .ok_or(UNSAFE)?;
    if projects::directory(&full).ok().as_deref() != Some(full.as_path()) {
        return Err(UNSAFE.into());
    }
    Ok(meta)
}

pub(crate) fn desktop_texture_handoff_latest(
    root: &Path,
    project: &str,
    expected: &Draft,
) -> R<Option<TextureHandoffSummary>> {
    let (book, draft) = desktop_scope(root, project, expected)?;
    let Some(record) = latest_for(&book, &draft.id) else {
        return Ok(None);
    };
    let actual = record.read_current(root, project, &book, &draft, &record.folder())?;
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(HANDOFF_CHANGED.into());
    }
    Ok(Some(actual.desktop_summary()))
}

pub(crate) fn desktop_texture_handoff_prepare(
    root: &Path,
    project: &str,
    expected: &Draft,
    active: &AtomicBool,
) -> R<TextureHandoffSummary> {
    let request = TextureHandoffRequest {
        project_id: project.to_owned(),
        id: expected.id.clone(),
        expected_revision: revision(expected, project, b"workflow"),
        kind: TextureKind::Texture,
    };
    let (handoff, _) =
        prepare_texture_handoff_files(root, project, request, Some(expected), || {
            if active.load(Ordering::Acquire) {
                Ok(())
            } else {
                Err(HANDOFF_CHANGED.into())
            }
        })?;
    Ok(handoff.desktop_summary())
}

pub(crate) fn desktop_texture_handoff_open(
    root: &Path,
    project: &str,
    expected: &Draft,
    id: Uuid,
) -> R<CheckedTextureFolder> {
    let (book, draft) = desktop_scope(root, project, expected)?;
    let record = latest_for(&book, &draft.id)
        .filter(|r| r.operation_id == id)
        .ok_or(HANDOFF_CHANGED)?;
    let directory = folder_stamp(root, record)?;
    let mut members = Vec::new();
    let handoff = record.read_current_observed(
        root,
        project,
        &book,
        &draft,
        &record.folder(),
        &mut |member, stamp| members.push((member, stamp)),
    )?;
    let checked = CheckedTextureFolder {
        record: record.clone(),
        directory,
        members,
        summary: handoff.desktop_summary(),
    };
    checked.path_for_dispatch(root, project, expected)?;
    Ok(checked)
}

#[cfg(test)]
pub(crate) fn check_texture_handoff_current(
    root: &Path,
    project: &str,
    job: &str,
    id: Uuid,
) -> R<Value> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = book
        .drafts
        .iter()
        .find(|d| d.id == job)
        .ok_or("The exact texture handoff job is missing.")?;
    let row = book
        .shared_texture_handoffs
        .0
        .iter()
        .find(|r| r.job_id == job && r.operation_id == id)
        .ok_or("The saved texture handoff does not belong to this job.")?;
    let result = row
        .read_current(root, project, &book, draft, &row.folder())?
        .reply(project, row);
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err("The texture handoff changed while reading the exact package.".into());
    }
    Ok(result)
}
