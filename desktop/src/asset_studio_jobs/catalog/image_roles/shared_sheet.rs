//! Local shared-prop Geometry sheet preparation and explicit human review.
use super::{candidate::AcceptedColor, depth_candidate::SheetDepth, depth_request, request, *};
use crate::characters::valid_digest;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
mod registration;
pub(crate) use registration::{MODEL_STORE, Models, register_model};
mod submission;
pub(crate) use submission::INVENTORY_STORE;
pub(in crate::asset_studio_jobs) use submission::assembly_materials;
#[cfg(test)]
pub(crate) use submission::check_texture_handoff_current;
pub(crate) use submission::{map_prop_material, MaterialMapRequest};
pub(crate) use submission::{
    CheckedTextureFolder, TextureHandoffSummary, desktop_texture_handoff_latest,
    desktop_texture_handoff_open, desktop_texture_handoff_prepare,
};
pub(crate) use submission::{
    GuideDecision, GuidePreview, GuideReviewTarget, decide_guide, guide_review_targets, preview_guide,
    ComponentPage, GUIDE_STORE, GuideOperations, GuideRequest, INSPECTION_STORE, InspectRequest, InspectionOperations, InventoryOperations,
    InventoryRequest, MATERIAL_RETURNS_STORE, MATERIAL_SOURCES_STORE, MaterialPreviewRetryRequest, retry_material_preview_mcp, MaterialEditorRequest, MaterialEditorOffer, ConfirmedMaterialEditor, verify_material_editor_offer, MaterialEditContextRequest, MaterialEditBeginRequest, MaterialEditAuditRequest, audit_material_edit_mcp, submit_material_edit_mcp, material_edit_context_mcp, begin_material_edit_mcp, MaterialRegisterRequest,
    MaterialReviewKey, MaterialReviewRow, MaterialSubmitRequest, PARTITION_STORE,
    PartitionOperations, PartitionRequest, PartitionReviewKey, PartitionReviewRow, PendingReturns,
    ReturnStatus, ReviewKey, ReviewRow, SharedGeometryReturns, SharedMaterialReturns,
    SharedMaterialSources, Submit, TEXTURE_HANDOFF_STORE, TextureHandoffRecords,
    TextureHandoffRequest, components_list, material_review_rows, partition_review_rows,
    prepare_texture_handoff, preview_partition_prop, preview_prop_material, preview_source,
    register_prop_material, review_partition_prop, review_prop_material, review_rows,
    review_source, run_guide, run_inspection, run_inventory, run_partition, submit_prop_material,
    submit_shared, texture_handoff_asset_name,
};
pub(crate) use submission::{LocalMaterialResult, MaterialIntakeKey, intake_local_material};
pub(crate) use submission::{
    LocalSharedResult, SharedIntakeKey, desktop_shared_model_intake, intake_local_shared_model,
};
pub(crate) use submission::{MappingRequest, desktop_mapping_request};

pub(crate) const STORE: &str = "asset-studio-shared-sheets";
const PNG: &str = "prop-sheet.png";
const MAP: &str = "sheet-map.json";
const SIZE: u32 = 2048;
const PAD: u32 = 32;
const MAX_INPUTS: usize = 64;
const PIXEL_LIMIT: u64 = 32_000_000;
const PNG_LIMIT: u64 = 20 * 1024 * 1024;
const MAP_LIMIT: u64 = 256 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(Vec<Record>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: Uuid,
    owner_item_id: Uuid,
    source_fingerprint: String,
    status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
    png: Receipt,
    map: Receipt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
    Accepted,
    Rejected,
}

fn inactive(active: &bool) -> bool {
    !active
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HumanReview {
    reviewed_at_unix_ms: u64,
    reviewed_by: Reviewer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reviewer {
    Human,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    id: Uuid,
    png_sha256: String,
    map_sha256: String,
    source_fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    bytes: u64,
    sha256: String,
}

impl Receipt {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        }
    }
    fn valid(&self, max: u64) -> bool {
        (1..=max).contains(&self.bytes) && valid_digest(&self.sha256)
    }
    fn read(&self, root: &Path, path: &Path) -> R<Vec<u8>> {
        let mut bytes = Vec::new();
        let file = projects::open_regular_member(root, path)?;
        if projects::stream(file, &mut bytes, self.bytes)?.1 != self.sha256 {
            return Err("The saved shared sheet or its mapping failed its SHA-256 check.".into());
        }
        Ok(bytes)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Color,
    Depth,
}

impl Kind {
    fn matte(self) -> [u8; 3] {
        match self {
            Self::Color => [238; 3],
            Self::Depth => [0; 3],
        }
    }
    fn role(self) -> &'static str {
        match self {
            Self::Color => "image:front",
            Self::Depth => "depth:front",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pair {
    candidate_id: Uuid,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Source {
    item_id: Uuid,
    item_name: String,
    source_type: Kind,
    source_role: String,
    candidate_id: Uuid,
    source_hash: String,
    input_fingerprint: String,
    paired_color: Option<Pair>,
    width: u32,
    height: u32,
}

impl Source {
    fn valid(&self) -> bool {
        !self.item_id.is_nil()
            && !self.candidate_id.is_nil()
            && valid_text(&self.item_name, 240, false)
            && self.source_role == self.source_type.role()
            && valid_digest(&self.source_hash)
            && valid_digest(&self.input_fingerprint)
            && self.width > 0
            && self.height > 0
            && match self.source_type {
                Kind::Color => {
                    self.paired_color.is_none()
                        && self.width <= 8192
                        && self.height <= 8192
                        && u64::from(self.width) * u64::from(self.height) <= 16_000_000
                }
                Kind::Depth => {
                    self.width <= 4096
                        && self.height <= 4096
                        && self
                            .paired_color
                            .as_ref()
                            .is_some_and(|p| !p.candidate_id.is_nil() && valid_digest(&p.sha256))
                }
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Tile {
    source: Source,
    source_rect: Rect,
    rect: Rect,
    scale: f64,
    background_rgb: [u8; 3],
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    owner_item_id: Uuid,
    source_fingerprint: String,
    canvas_background_rgb: [u8; 3],
    size: u32,
    padding: u32,
    output_hash: String,
    tiles: Vec<Tile>,
}

#[derive(PartialEq, Eq)]
struct Input {
    source: Source,
    color: AcceptedColor,
    depth: Option<SheetDepth>,
}

impl Input {
    fn pixels(&self, root: &Path) -> R<RgbaImage> {
        match &self.depth {
            Some(depth) => depth.pixels(root),
            None => Ok(self.color.verified_pixels(root)?.into_rgba8()),
        }
    }
}

pub(crate) struct SheetPreview {
    pub key: Key,
    pub pixels: RgbaImage,
    pub inputs: usize,
    pub tiles: Vec<String>,
}
pub(crate) struct View {
    pub pending: Option<SheetPreview>,
    pub accepted: Option<SheetPreview>,
    pub earlier: usize,
    pub rejected: usize,
    pub blocked: Option<String>,
    pub issues: Vec<String>,
}

pub(crate) fn applicable(draft: &Draft) -> bool {
    retained_items(draft)
        .iter()
        .any(|item| item.route == Route::SharedProp)
}

fn sources(root: &Path, project: &str, draft: &Draft) -> R<Vec<Input>> {
    if draft.stage != Stage::Images {
        return Err("Open the Images stage first.".into());
    }
    require_images_catalog(draft)?;
    let plan = request::verified_inputs(root, draft)?;
    gather_sources(root, project, draft, plan.as_deref())
}

fn gather_sources(root: &Path, project: &str, draft: &Draft, plan: Option<&str>) -> R<Vec<Input>> {
    let props = retained_items(draft)
        .iter()
        .filter(|item| item.route == Route::SharedProp)
        .collect::<Vec<_>>();
    if !(1..=MAX_INPUTS).contains(&props.len()) {
        return Err("A sheet needs one to 64 distinct shared props.".into());
    }
    let mut result = Vec::new();
    for prop in props {
        let item_id = prop.id.ok_or("Missing accepted master ID.")?;
        let color_role = "image:front";
        let target = request::Target {
            item_id,
            role: color_role.into(),
        };
        let request = request::render_with_plan(root, project, draft, target, plan)?;
        let annotate = |e| format!("{} · {e}", prop.name);
        let color = draft
            .color_candidates
            .checked_accepted(root, &draft.id, &request)
            .map_err(annotate)?;
        let mut source = Source {
            item_id,
            item_name: prop.name.clone(),
            source_type: Kind::Color,
            source_role: color_role.into(),
            candidate_id: color.id,
            source_hash: color.sha256.clone(),
            input_fingerprint: color.context_sha256.clone(),
            paired_color: None,
            width: color.width,
            height: color.height,
        };
        let depth = if item_depth(draft, prop) {
            let role = Kind::Depth.role();
            let target = depth_request::Target {
                item_id,
                role: role.into(),
            };
            let (_, lineage) = depth_request::binding(project, draft, &target, color_role, &color)?;
            let depth = draft
                .depth_candidates
                .checked_accepted(root, &draft.id, &target, &lineage)
                .map_err(annotate)?;
            source.source_type = Kind::Depth;
            source.source_role = role.into();
            source.candidate_id = depth.id;
            source.source_hash = depth.sha256.clone();
            source.input_fingerprint = lineage;
            source.paired_color = Some(Pair {
                candidate_id: color.id,
                sha256: color.sha256.clone(),
            });
            source.width = depth.width;
            source.height = depth.height;
            Some(depth)
        } else {
            None
        };
        result.push(Input {
            source,
            color,
            depth,
        });
    }
    validate_sources(result.iter().map(|input| &input.source))?;
    Ok(result)
}

fn validate_sources<'a>(rows: impl Iterator<Item = &'a Source>) -> R<()> {
    let mut ids = HashSet::new();
    let mut pixels = 0u64;
    for row in rows {
        if !row.valid() || !ids.insert(row.item_id) || ids.len() > MAX_INPUTS {
            return Err("Sheet sources must be distinct, valid shared Front inputs.".into());
        }
        pixels += u64::from(row.width) * u64::from(row.height);
        if pixels > PIXEL_LIMIT {
            return Err("Sheet inputs exceed the 32 million pixel limit.".into());
        }
    }
    if ids.is_empty() {
        return Err("No shared Front inputs.".into());
    }
    Ok(())
}

fn fingerprint<'a>(
    job: &str,
    workflow: &str,
    sources: impl Iterator<Item = &'a Source>,
) -> R<String> {
    let bytes = serde_json::to_vec(&(job, workflow, sources.collect::<Vec<_>>())).map_err(err)?;
    let mut hash = Sha256::new();
    hash.update(b"asset-studio/shared-prop-sheet/v1\0");
    hash.update(bytes);
    Ok(format!("{:x}", hash.finalize()))
}

fn canvas(rows: &[Tile]) -> [u8; 3] {
    if rows.iter().any(|t| t.source.source_type == Kind::Depth) {
        [0; 3]
    } else {
        [238; 3]
    }
}

fn tile(index: usize, count: usize, source: &Source) -> Tile {
    let columns = (1..=8u32)
        .find(|c| c * c >= count as u32)
        .expect("bounded sheet");
    let rows = (count as u32).div_ceil(columns);
    let cw = SIZE / columns;
    let ch = SIZE / rows;
    let w = cw - 2 * PAD;
    let h = ch - 2 * PAD;
    let scale =
        (f64::from(w) / f64::from(source.width)).min(f64::from(h) / f64::from(source.height));
    let width = ((f64::from(source.width) * scale).floor() as u32).max(1);
    let height = ((f64::from(source.height) * scale).floor() as u32).max(1);
    Tile {
        source: source.clone(),
        source_rect: Rect {
            x: 0,
            y: 0,
            width: source.width,
            height: source.height,
        },
        rect: Rect {
            x: index as u32 % columns * cw + PAD + (w - width) / 2,
            y: index as u32 / columns * ch + PAD + (h - height) / 2,
            width,
            height,
        },
        scale,
        background_rgb: source.source_type.matte(),
    }
}

fn compose(root: &Path, inputs: &[Input]) -> R<(Vec<u8>, Vec<Tile>)> {
    let tiles = inputs
        .iter()
        .enumerate()
        .map(|(i, f)| tile(i, inputs.len(), &f.source))
        .collect::<Vec<_>>();
    let [r, g, b] = canvas(&tiles);
    let mut sheet = RgbaImage::from_pixel(SIZE, SIZE, Rgba([r, g, b, 255]));
    for (input, tile) in inputs.iter().zip(&tiles) {
        let pixels = input.pixels(root)?;
        if pixels.dimensions() != (tile.source.width, tile.source.height) {
            return Err("The sheet source dimensions changed while composing.".into());
        }
        let rect = &tile.rect;
        for y in 0..rect.height {
            for x in 0..rect.width {
                let p = pixels
                    .get_pixel(
                        x * pixels.width() / rect.width,
                        y * pixels.height() / rect.height,
                    )
                    .0;
                let [r, g, b] = std::array::from_fn(|c| {
                    let alpha = u32::from(p[3]);
                    ((u32::from(p[c]) * alpha
                        + u32::from(tile.background_rgb[c]) * (255 - alpha)
                        + 127)
                        / 255) as u8
                });
                sheet.put_pixel(rect.x + x, rect.y + y, Rgba([r, g, b, 255]));
            }
        }
    }
    let mut output = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(sheet)
        .write_to(&mut output, ImageFormat::Png)
        .map_err(err)?;
    Ok((output.into_inner(), tiles))
}

fn err(error: impl std::fmt::Display) -> String {
    format!("Shared prop sheet: {error}")
}

impl Record {
    fn path(&self, job: &str) -> PathBuf {
        Path::new(STORE).join(job).join(self.id.to_string())
    }

    fn valid(&self) -> bool {
        !self.id.is_nil()
            && !self.owner_item_id.is_nil()
            && valid_digest(&self.source_fingerprint)
            && self.png.valid(PNG_LIMIT)
            && self.map.valid(MAP_LIMIT)
            && match self.status {
                Status::Pending => self.review.is_none() && !self.active,
                Status::Accepted => self
                    .review
                    .as_ref()
                    .is_some_and(|r| r.reviewed_at_unix_ms > 0),
                Status::Rejected => {
                    !self.active
                        && self
                            .review
                            .as_ref()
                            .is_some_and(|r| r.reviewed_at_unix_ms > 0)
                }
            }
    }

    fn key(&self) -> Key {
        Key {
            id: self.id,
            png_sha256: self.png.sha256.clone(),
            map_sha256: self.map.sha256.clone(),
            source_fingerprint: self.source_fingerprint.clone(),
        }
    }

    fn load(&self, root: &Path, job: &str, workflow: &str, path: &Path) -> R<SheetPreview> {
        let map: Manifest =
            serde_json::from_slice(&self.map.read(root, &path.join(MAP))?).map_err(err)?;
        validate_sources(map.tiles.iter().map(|t| &t.source))?;
        let count = map.tiles.len();
        if map.schema_version != 2
            || map.size != SIZE
            || map.padding != PAD
            || map.owner_item_id != self.owner_item_id
            || map.owner_item_id != map.tiles[0].source.item_id
            || map.source_fingerprint != self.source_fingerprint
            || map.source_fingerprint
                != fingerprint(job, workflow, map.tiles.iter().map(|t| &t.source))?
            || map.canvas_background_rgb != canvas(&map.tiles)
            || map.output_hash != self.png.sha256
            || !map.tiles.iter().enumerate().all(|(i, t)| {
                let expected = tile(i, count, &t.source);
                t.scale.is_finite()
                    && (t.scale - expected.scale).abs() <= 1e-12
                    && t.rect == expected.rect
                    && t.source_rect == expected.source_rect
                    && t.background_rgb == expected.background_rgb
            })
        {
            return Err(
                "The saved shared sheet mapping does not match its provenance or layout.".into(),
            );
        }
        let bytes = self.png.read(root, &path.join(PNG))?;
        let mut reader =
            image::ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(SIZE);
        limits.max_image_height = Some(SIZE);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let pixels = reader.decode().map_err(err)?;
        if pixels.width() != SIZE || pixels.height() != SIZE {
            return Err("Unexpected shared sheet PNG dimensions.".into());
        }
        Ok(SheetPreview {
            key: self.key(),
            pixels: pixels.thumbnail(320, 320).into_rgba8(),
            inputs: count,
            tiles: map
                .tiles
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    format!(
                        "{}. {} · {}",
                        i + 1,
                        t.source.item_name,
                        t.source.source_role
                    )
                })
                .collect(),
        })
    }
}

impl Records {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn valid(&self) -> bool {
        let (mut ids, mut pending) = (HashSet::new(), HashSet::new());
        let mut active = false;
        self.0.iter().all(|r| {
            let one_active = !r.active || !std::mem::replace(&mut active, true);
            r.valid()
                && ids.insert(r.id)
                && one_active
                && (r.status != Status::Pending || pending.insert(&r.source_fingerprint))
        })
    }

    fn pending_index(&self, fingerprint: &str) -> Option<usize> {
        self.0
            .iter()
            .position(|r| r.status == Status::Pending && r.source_fingerprint == fingerprint)
    }

    fn view(
        &self,
        root: &Path,
        job: &str,
        workflow: &str,
        fingerprint: Option<&str>,
        blocked: Option<String>,
    ) -> View {
        let mut result = View {
            pending: None,
            accepted: None,
            earlier: 0,
            rejected: 0,
            blocked,
            issues: Vec::new(),
        };
        for r in &self.0 {
            let current = fingerprint == Some(r.source_fingerprint.as_str());
            let (place, label) = match r.status {
                Status::Rejected => {
                    result.rejected += 1;
                    continue;
                }
                Status::Pending if current => (&mut result.pending, "Pending"),
                Status::Accepted if current && r.active => (&mut result.accepted, "Accepted"),
                _ => {
                    result.earlier += 1;
                    continue;
                }
            };
            match r.load(root, job, workflow, &r.path(job)) {
                Ok(pixels) => *place = Some(pixels),
                Err(why) => result
                    .issues
                    .push(format!("{label} shared sheet unavailable: {why}")),
            }
        }
        result
    }

    pub(crate) fn backup_files(
        &self,
        root: &Path,
        job: &str,
        workflow: &str,
    ) -> R<Vec<(PathBuf, String)>> {
        let mut members = Vec::new();
        for r in &self.0 {
            let path = r.path(job);
            r.load(root, job, workflow, &path)?;
            members.push((path.join(PNG), r.png.sha256.clone()));
            members.push((path.join(MAP), r.map.sha256.clone()));
        }
        Ok(members)
    }
}

fn recheck(root: &Path, project: &str, expected: &Draft, inputs: &[Input]) -> R<()> {
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(expected) || sources(root, project, expected)? != inputs {
        return Err("The job or selected Front files changed. Check the inputs again.".into());
    }
    Ok(())
}

// Called inside the stage-change lease. Do not lock again via open().
pub(super) fn require_geometry(root: &Path, project: &str, draft: &Draft) -> R<()> {
    if !applicable(draft) {
        return Ok(());
    }
    let inputs = sources(root, project, draft)?;
    require_current_sheet(root, draft, &inputs)
}

pub(in crate::asset_studio_jobs) fn require_assembly_sheet(
    root: &Path,
    project: &str,
    draft: &Draft,
) -> R<()> {
    if !draft.stage.shows_geometry_results() {
        return Err("Open Geometry or Assembly to check the accepted sheet.".into());
    }
    if !applicable(draft) {
        return Ok(());
    }
    require_images_catalog(draft)?;
    let plan = request::verified_inputs(root, draft)?;
    let inputs = gather_sources(root, project, draft, plan.as_deref())?;
    require_current_sheet(root, draft, &inputs)
}

fn require_current_sheet(root: &Path, draft: &Draft, inputs: &[Input]) -> R<()> {
    let key = fingerprint(
        &draft.id,
        &draft.workflow_id,
        inputs.iter().map(|i| &i.source),
    )?;
    let records = &draft.shared_sheets;
    if records.pending_index(&key).is_some() {
        return Err("Resolve the current pending shared prop sheet before continuing.".into());
    }
    let accepted = records
        .0
        .iter()
        .find(|r| r.active && r.source_fingerprint == key)
        .ok_or("Prepare and accept the current shared prop sheet before continuing.")?;
    accepted
        .load(
            root,
            &draft.id,
            &draft.workflow_id,
            &accepted.path(&draft.id),
        )
        .map_err(|why| format!("The accepted shared prop sheet failed verification: {why}"))?;
    Ok(())
}

// A photo export uses the active accepted sheet, not a pending replacement.
pub(super) struct ExportSheet {
    pub id: Uuid,
    pub fingerprint: String,
    pub png: ExportMember,
    pub map: ExportMember,
    pub members: Vec<(Uuid, String, Option<SheetDepth>)>,
}

pub(super) struct ExportMember {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

// The exporter and MCP discovery must agree on the active record and its
// exact, verified inputs. Neither may substitute a pending or historical sheet.
fn verified_sheet<'a>(
    root: &Path,
    project: &str,
    draft: &'a Draft,
    plan: Option<&str>,
) -> R<(&'a Record, Vec<Input>)> {
    let inputs = gather_sources(root, project, draft, plan)?;
    let key = fingerprint(
        &draft.id,
        &draft.workflow_id,
        inputs.iter().map(|i| &i.source),
    )?;
    let record = draft
        .shared_sheets
        .0
        .iter()
        .find(|r| r.active && r.source_fingerprint == key)
        .ok_or("Accept the current shared geometry sheet.")?;
    record.load(root, &draft.id, &draft.workflow_id, &record.path(&draft.id))?;
    Ok((record, inputs))
}

pub(crate) fn list_for_mcp(
    root: &Path,
    project: &str,
    id: &str,
    expected_revision: u64,
) -> R<Value> {
    let draft = open_drafts(root, project)?
        .into_iter()
        .find(|row| row.id == id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(&draft, project, b"workflow") != expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    // Like Electron, a pending catalog proposal doesn't hide a still-current
    // accepted catalog. gather_sources reads only its accepted masters.
    if !accepted_current(&draft) {
        return Err("Accept the current catalog first.".into());
    }
    let mut sheets = Vec::new();
    if draft.shared_sheets.0.iter().any(|r| r.active)
        && let Ok(plan) = request::verified_inputs(root, &draft)
        && let Ok((record, inputs)) = verified_sheet(root, project, &draft, plan.as_deref())
    {
        let members: Vec<_> = inputs
            .into_iter()
            .map(|input| {
                let source = input.source;
                let mut member = json!({
                    "itemId":source.item_id, "sourceHash":source.source_hash,
                    "sourceRole":source.source_role, "sourceType":source.source_type,
                    "sourceArtifactId":source.candidate_id,
                    "sourceInputFingerprint":source.input_fingerprint,
                });
                if let Some(pair) = source.paired_color {
                    member["pairedColorHash"] = json!(pair.sha256);
                }
                member
            })
            .collect();
        sheets.push(json!({
            "artifactId":record.id, "hash":record.png.sha256,
            "sheetInputFingerprint":record.source_fingerprint, "members":members,
        }));
    }
    // Ineligible (including damaged) sheets are omitted, not reasons to
    // expose internal diagnostics. A concurrent edit is a scope error instead.
    if !open_drafts(root, project)?.contains(&draft) {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    Ok(Value::Array(sheets))
}

pub(super) fn for_photo_export(
    root: &Path,
    project: &str,
    draft: &Draft,
    plan: Option<&str>,
) -> R<ExportSheet> {
    let (record, inputs) = verified_sheet(root, project, draft, plan)?;
    let directory = record.path(&draft.id);
    let member = |name, receipt: &Receipt| ExportMember {
        path: directory.join(name),
        sha256: receipt.sha256.clone(),
        bytes: receipt.bytes,
    };
    Ok(ExportSheet {
        id: record.id,
        fingerprint: record.source_fingerprint.clone(),
        png: member(PNG, &record.png),
        map: member(MAP, &record.map),
        members: inputs
            .into_iter()
            .map(|i| (i.source.item_id, i.source.item_name, i.depth))
            .collect(),
    })
}

pub(crate) fn open(root: &Path, project: &str, expected: &Draft) -> R<View> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    match sources(root, project, draft) {
        Ok(inputs) => {
            let key = fingerprint(
                &draft.id,
                &draft.workflow_id,
                inputs.iter().map(|i| &i.source),
            )?;
            let view =
                draft
                    .shared_sheets
                    .view(root, &draft.id, &draft.workflow_id, Some(&key), None);
            recheck(root, project, expected, &inputs)?;
            Ok(view)
        }
        Err(why) => {
            Ok(draft
                .shared_sheets
                .view(root, &draft.id, &draft.workflow_id, None, Some(why)))
        }
    }
}

pub(crate) fn review_pending(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Key,
    decision: Decision,
) -> R<(Draft, View)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let inputs = sources(root, project, draft)?;
    let fingerprint = fingerprint(
        &draft.id,
        &draft.workflow_id,
        inputs.iter().map(|i| &i.source),
    )?;
    let reopen =
        "The shown pending shared sheet or its inputs changed. Reopen it before reviewing.";
    let index = draft
        .shared_sheets
        .pending_index(&fingerprint)
        .ok_or(reopen)?;
    let record = &draft.shared_sheets.0[index];
    if record.key() != *shown {
        return Err(reopen.into());
    }
    record.load(root, &draft.id, &draft.workflow_id, &record.path(&draft.id))?;
    recheck(root, project, expected, &inputs)?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(err)?;
    let receipt = HumanReview {
        reviewed_at_unix_ms: u64::try_from(at.as_millis()).map_err(err)?,
        reviewed_by: Reviewer::Human,
    };
    let records = &mut draft.shared_sheets.0;
    match decision {
        Decision::Accept => {
            for r in records.iter_mut() {
                r.active = false;
            }
            records[index].active = true;
            records[index].status = Status::Accepted;
        }
        Decision::Reject => records[index].status = Status::Rejected,
    }
    records[index].review = Some(receipt);
    let view = draft.shared_sheets.view(
        root,
        &draft.id,
        &draft.workflow_id,
        Some(&fingerprint),
        None,
    );
    if matches!(decision, Decision::Accept) && view.accepted.as_ref().map(|p| &p.key) != Some(shown)
    {
        return Err("The accepted sheet became unavailable before saving the decision.".into());
    }
    // A reviewer acted on the actual displayed PNG and mapping, not a row number.
    // Recheck the target after deriving the new view and then persist the receipt.
    records_verify_before_commit(
        root,
        project,
        expected,
        &inputs,
        &draft.shared_sheets.0[index],
    )?;
    let saved = draft.clone();
    scope.save(root, project)?;
    Ok((saved, view))
}

fn records_verify_before_commit(
    root: &Path,
    project: &str,
    expected: &Draft,
    inputs: &[Input],
    record: &Record,
) -> R<()> {
    let path = record.path(&expected.id);
    for (name, receipt) in [(PNG, &record.png), (MAP, &record.map)] {
        let file = projects::open_regular_member(root, &path.join(name))?;
        if projects::stream(file, std::io::sink(), receipt.bytes)?.1 != receipt.sha256 {
            return Err("A reviewed sheet file changed before saving the decision.".into());
        }
    }
    recheck(root, project, expected, inputs)
}

fn ensure_dir(root: &Path, path: &Path) -> R<()> {
    if projects::checked(root, path)?.is_none() {
        fs::create_dir(root.join(path)).map_err(err)?;
        projects::sync_dir(&root.join(path.parent().unwrap_or(Path::new(""))));
    }
    if !projects::checked(root, path)?.is_some_and(|m| m.is_dir()) {
        return Err("Unsafe shared sheet storage folder.".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SheetBuildRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: String,
    items: Vec<SheetBuildItem>,
    #[serde(default = "sheet_size")]
    size: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SheetBuildItem {
    item_id: Uuid,
    role: String,
}

const fn sheet_size() -> u32 {
    SIZE
}

pub(crate) fn build_for_mcp(root: &Path, project: &str, req: SheetBuildRequest) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.mode != "sheet" || req.size != SIZE || !(1..=MAX_INPUTS).contains(&req.items.len()) {
        return Err("Use sheet mode with one to 64 ordered Front inputs and the native 2048 size.".into());
    }
    let draft = open_drafts(root, project)?
        .into_iter()
        .find(|row| row.id == req.id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(&draft, project, b"workflow") != req.expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }

    // The catalog owns selection and fallback. The caller must name the
    // complete ordered set without substituting a source or a file path.
    let inputs = sources(root, project, &draft)?;
    if inputs.len() != req.items.len()
        || !inputs.iter().zip(&req.items).all(|(expected, supplied)| {
            expected.source.item_id == supplied.item_id
                && expected.source.source_role == supplied.role
        })
    {
        return Err("Supply every exact accepted shared prop Front in catalog order, using its current Color or Depth role.".into());
    }
    let input_fingerprint = fingerprint(&draft.id, &draft.workflow_id, inputs.iter().map(|i| &i.source))?;
    if draft.shared_sheets.0.iter().any(|r| r.active && r.source_fingerprint == input_fingerprint) {
        return Err("A current accepted shared sheet already exists. Review it in Images.".into());
    }

    // The existing writer reopens the exact saved draft under its lease and
    // rechecks input files before publication. This cannot write a review.
    let (saved, view, created) = build(root, project, &draft)?;
    let pending = view.pending.ok_or("The prepared shared sheet is unavailable.")?;
    Ok(json!({
        "projectId":project, "jobId":saved.id, "workflowId":saved.workflow_id,
        "workflowRevision":revision(&saved, project, b"workflow"),
        "artifactId":pending.key.id, "hash":pending.key.png_sha256,
        "sheetMapSha256":pending.key.map_sha256, "sheetInputFingerprint":pending.key.source_fingerprint,
        "status":"pending", "created":created, "size":SIZE,
    }))
}

pub(crate) fn build(root: &Path, project: &str, expected: &Draft) -> R<(Draft, View, bool)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let inputs = sources(root, project, draft)?;
    let key = fingerprint(
        &draft.id,
        &draft.workflow_id,
        inputs.iter().map(|i| &i.source),
    )?;
    if draft.shared_sheets.pending_index(&key).is_some() {
        let view = draft
            .shared_sheets
            .view(root, &draft.id, &draft.workflow_id, Some(&key), None);
        if view.pending.is_none() {
            return Err(view
                .issues
                .first()
                .cloned()
                .unwrap_or_else(|| "Pending sheet unavailable.".into()));
        }
        recheck(root, project, expected, &inputs)?;
        return Ok((draft.clone(), view, false));
    }
    let (png, tiles) = compose(root, &inputs)?;
    let owner_item_id = inputs[0].source.item_id;
    let png_receipt = Receipt::new(&png);
    let manifest = Manifest {
        schema_version: 2,
        owner_item_id,
        source_fingerprint: key.clone(),
        canvas_background_rgb: canvas(&tiles),
        size: SIZE,
        padding: PAD,
        output_hash: png_receipt.sha256.clone(),
        tiles,
    };
    let map = serde_json::to_vec_pretty(&manifest).map_err(err)?;
    let record = Record {
        id: Uuid::new_v4(),
        owner_item_id,
        source_fingerprint: key.clone(),
        status: Status::Pending,
        review: None,
        active: false,
        png: png_receipt,
        map: Receipt::new(&map),
    };
    if !record.valid() {
        return Err("Prepared sheet exceeds its storage limits.".into());
    }

    let path = record.path(&draft.id);
    let parent = path.parent().ok_or("Missing shared sheet folder.")?;
    recheck(root, project, expected, &inputs)?;
    ensure_dir(root, Path::new(STORE))?;
    ensure_dir(root, parent)?;
    let temp = tempfile::Builder::new()
        .prefix(".sheet-")
        .tempdir_in(root.join(parent))
        .map_err(err)?;
    for (name, bytes) in [(PNG, &png), (MAP, &map)] {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(temp.path().join(name))
            .map_err(err)?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(err)?;
    }
    record.load(
        root,
        &draft.id,
        &draft.workflow_id,
        temp.path().strip_prefix(root).map_err(err)?,
    )?;
    projects::sync_dir(temp.path());
    recheck(root, project, expected, &inputs)?;
    if projects::directory(&root.join(parent))? != root.join(parent) {
        return Err("Unsafe shared sheet storage folder.".into());
    }
    let destination = root.join(&path);
    crate::production::publish_reference_folder(temp.path(), &destination).map_err(err)?;
    projects::sync_dir(&root.join(parent));
    draft.shared_sheets.0.push(record);
    let view = draft
        .shared_sheets
        .view(root, &draft.id, &draft.workflow_id, Some(&key), None);
    let result = if view.pending.is_some() {
        let saved = draft.clone();
        scope.save(root, project).map(|_| (saved, view, true))
    } else {
        Err("The prepared sheet failed verification before saving.".into())
    };
    if result.is_err() {
        for name in [PNG, MAP] {
            let _ = fs::remove_file(destination.join(name));
        }
        let _ = fs::remove_dir(&destination);
        projects::sync_dir(&root.join(parent));
    }
    result
}

#[cfg(test)]
pub(crate) use submission::test_material_batch_with_publication_guard;
