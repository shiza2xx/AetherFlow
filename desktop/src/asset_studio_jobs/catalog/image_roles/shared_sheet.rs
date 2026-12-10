//! Local shared-prop Geometry sheet preparation. Output is pending, not accepted.
use super::{candidate::AcceptedColor, depth_candidate::SheetDepth, depth_request, request, *};
use crate::characters::valid_digest;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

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
    png: Receipt,
    map: Receipt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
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

pub(crate) struct PendingSheet {
    pub pixels: RgbaImage,
    pub inputs: usize,
}
pub(crate) struct View {
    pub current: Option<PendingSheet>,
    pub earlier: usize,
    pub blocked: Option<String>,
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
    let props = retained_items(draft)
        .iter()
        .filter(|item| item.route == Route::SharedProp)
        .collect::<Vec<_>>();
    if !(1..=MAX_INPUTS).contains(&props.len()) {
        return Err("A sheet needs one to 64 distinct shared props.".into());
    }
    let plan = request::verified_inputs(root, draft)?;
    let mut result = Vec::new();
    for prop in props {
        let item_id = prop.id.ok_or("Missing accepted master ID.")?;
        let color_role = "image:front";
        let target = request::Target {
            item_id,
            role: color_role.into(),
        };
        let request = request::render_with_plan(root, project, draft, target, plan.as_deref())?;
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
                .sheet_front(root, &draft.id, &target, &lineage)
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
    }

    fn load(&self, root: &Path, job: &str, workflow: &str, path: &Path) -> R<PendingSheet> {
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
        Ok(PendingSheet {
            pixels: pixels.thumbnail(320, 320).into_rgba8(),
            inputs: count,
        })
    }
}

impl Records {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn valid(&self) -> bool {
        let (mut ids, mut fingerprints) = (HashSet::new(), HashSet::new());
        self.0
            .iter()
            .all(|r| r.valid() && ids.insert(r.id) && fingerprints.insert(&r.source_fingerprint))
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

pub(crate) fn open(root: &Path, project: &str, expected: &Draft) -> R<View> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let mut view = View {
        current: None,
        earlier: draft.shared_sheets.0.len(),
        blocked: None,
    };
    match sources(root, project, draft) {
        Ok(inputs) => {
            let key = fingerprint(
                &draft.id,
                &draft.workflow_id,
                inputs.iter().map(|i| &i.source),
            )?;
            if let Some(record) = draft
                .shared_sheets
                .0
                .iter()
                .find(|r| r.source_fingerprint == key)
            {
                view.earlier -= 1;
                view.current = Some(record.load(
                    root,
                    &draft.id,
                    &draft.workflow_id,
                    &record.path(&draft.id),
                )?);
            }
            recheck(root, project, expected, &inputs)?;
        }
        Err(why) => view.blocked = Some(why),
    }
    Ok(view)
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

pub(crate) fn build(root: &Path, project: &str, expected: &Draft) -> R<(Draft, View, bool)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let inputs = sources(root, project, draft)?;
    let key = fingerprint(
        &draft.id,
        &draft.workflow_id,
        inputs.iter().map(|i| &i.source),
    )?;
    let old = draft.shared_sheets.0.len();
    if let Some(record) = draft
        .shared_sheets
        .0
        .iter()
        .find(|r| r.source_fingerprint == key)
    {
        let current = record.load(root, &draft.id, &draft.workflow_id, &record.path(&draft.id))?;
        recheck(root, project, expected, &inputs)?;
        return Ok((
            draft.clone(),
            View {
                current: Some(current),
                earlier: old - 1,
                blocked: None,
            },
            false,
        ));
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
        source_fingerprint: key,
        status: Status::Pending,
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
    let preview = record.load(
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
    let saved = draft.clone();
    if let Err(why) = scope.save(root, project) {
        for name in [PNG, MAP] {
            let _ = fs::remove_file(destination.join(name));
        }
        let _ = fs::remove_dir(&destination);
        projects::sync_dir(&root.join(parent));
        return Err(why);
    }
    Ok((
        saved,
        View {
            current: Some(preview),
            earlier: old,
            blocked: None,
        },
        true,
    ))
}
