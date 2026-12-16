//! Original Asset Surface foliage mode. Rust builds the atlas, then the
//! unchanged, isolated Blender recipe builds and exports its directed cards.
use super::{
    asset_shared_inspection::same_output_name,
    asset_shared_partition::{exact_partition_files, fbx_container},
    asset_shared_verify::{read_worker_report, run_surface_script, stage_surface_scripts},
    *,
};
use crate::projects;
use glam::{Vec2, Vec3, Vec4};
use image::{ImageEncoder, RgbaImage};
use serde_json::json;
use std::io::Seek;

pub(crate) const ATLAS: &str = "foliage-atlas.png";
pub(crate) const MAP: &str = "atlas-map.json";
pub(crate) const MODELS: [&str; 3] = ["foliage.blend", "foliage.fbx", "foliage.glb"];
pub(crate) const ATLAS_BYTES: u64 = 20 * 1024 * 1024;
pub(crate) const MODEL_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAP_BYTES: u64 = 32 * 1024;
const SIDE: u32 = 2048;
const PADDING: u32 = 16;
const BAD_ATLAS: &str = "The exact foliage atlas or tile map failed verification.";
const BAD_MODEL: &str = "Blender did not verify all three exact foliage card files.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Role {
    Front,
    Back,
    Side,
    Top,
}

impl Role {
    pub(crate) const ORDER: [Self; 4] = [Self::Front, Self::Back, Self::Side, Self::Top];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Front => "Front",
            Self::Back => "Back",
            Self::Side => "Side",
            Self::Top => "Top",
        }
    }
    pub(crate) fn slot(self) -> &'static str {
        match self {
            Self::Front => "foliage:front",
            Self::Back => "foliage:back",
            Self::Side => "foliage:side",
            Self::Top => "foliage:top",
        }
    }
    fn index(self) -> usize {
        Self::ORDER.iter().position(|&r| r == self).unwrap()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Tile {
    role: Role,
    source_hash: String,
    rect: Rect,
    scale: f64,
}

fn tile(role: Role, sha: &str, width: u32, height: u32) -> Option<Tile> {
    if width == 0 || height == 0 || !valid_digest(sha) {
        return None;
    }
    let i = role.index() as u32;
    let cell = SIDE / 2;
    let inner = cell - 2 * PADDING;
    // Do not substitute rational/integer sizing: Legacy multiplies in f64
    // before floor, which can cost one pixel at a nonintegral scale.
    let scale = (f64::from(inner) / f64::from(width)).min(f64::from(inner) / f64::from(height));
    let w = (f64::from(width) * scale).floor().max(1.0) as u32;
    let h = (f64::from(height) * scale).floor().max(1.0) as u32;
    Some(Tile {
        role,
        source_hash: sha.into(),
        scale,
        rect: Rect {
            x: i % 2 * cell + PADDING + (inner - w) / 2,
            y: i / 2 * cell + PADDING + (inner - h) / 2,
            width: w,
            height: h,
        },
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AtlasMap {
    schema_version: u8,
    atlas_hash: String,
    width: u32,
    height: u32,
    padding: u32,
    alpha_mode: String,
    alpha_cutoff: f64,
    tiles: [Tile; 4],
    cutoff_visible_pixels: [u32; 4],
    transparent_pixels: [u32; 4],
}

/// Checked decoded texture and four tile rectangles from the same sealed
/// operation. Workers may recompress PNG bytes, not change their pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FoliageMedia {
    pub(crate) pixel_sha256: [u8; 32],
    pub(crate) uv_rects: [[u16; 4]; 4],
}

impl AtlasMap {
    pub(crate) fn media(&self, checked_atlas: &RgbaImage) -> FoliageMedia {
        FoliageMedia {
            pixel_sha256: Sha256::digest(checked_atlas.as_raw()).into(),
            uv_rects: std::array::from_fn(|i| {
                let r = self.tiles[i].rect;
                [r.x as u16, r.y as u16, (r.x + r.width) as u16, (r.y + r.height) as u16]
            }),
        }
    }

    pub(crate) fn bound(&self, atlas: &str, views: [(Role, &str, u32, u32); 4]) -> bool {
        self.schema_version == 1
            && self.atlas_hash == atlas
            && valid_digest(atlas)
            && self.width == SIDE
            && self.height == SIDE
            && self.padding == PADDING
            && self.alpha_mode == "MASK"
            && self.alpha_cutoff == 0.5
            && self
                .tiles
                .iter()
                .zip(views)
                .enumerate()
                .all(|(i, (actual, (role, sha, w, h)))| {
                    role == Role::ORDER[i]
                        && tile(role, sha, w, h).as_ref() == Some(actual)
                        && self.cutoff_visible_pixels[i] > 0
                        && self.transparent_pixels[i] > 0
                        && self.cutoff_visible_pixels[i].saturating_add(self.transparent_pixels[i])
                            <= actual.rect.width * actual.rect.height
                })
    }
}

pub(crate) struct AtlasBuilder {
    pixels: RgbaImage,
    tiles: Vec<Tile>,
    visible: [u32; 4],
    clear: [u32; 4],
}

impl AtlasBuilder {
    pub(crate) fn new() -> Self {
        Self {
            pixels: RgbaImage::new(SIDE, SIDE),
            tiles: Vec::with_capacity(4),
            visible: [0; 4],
            clear: [0; 4],
        }
    }

    pub(crate) fn add(&mut self, role: Role, sha: &str, original: &RgbaImage) -> R<()> {
        let i = self.tiles.len();
        if Role::ORDER.get(i) != Some(&role) {
            return Err(BAD_ATLAS.into());
        }
        let (w, h) = original.dimensions();
        let tile = tile(role, sha, w, h).ok_or(BAD_ATLAS)?;
        if !original.pixels().any(|p| p[3] == 0) {
            return Err(format!(
                "Foliage {} needs a transparent background. Replace that view with a PNG or WebP with real alpha.",
                role.label()
            ));
        }
        let area = tile.rect;
        let (mut clear, mut visible) = (0, 0);
        for y in 0..area.height {
            for x in 0..area.width {
                // Legacy nearest neighbor, with the top/left origin and
                // straight (not premultiplied or composited) RGBA.
                let src = *original.get_pixel(x * w / area.width, y * h / area.height);
                clear += u32::from(src[3] == 0);
                visible += u32::from(src[3] >= 128);
                self.pixels.put_pixel(area.x + x, area.y + y, src);
            }
        }
        if clear == 0 {
            return Err(format!(
                "Foliage {} lost all transparent pixels when fitted into the atlas. Give that view a transparent margin or larger cutouts.",
                role.label()
            ));
        }
        if visible == 0 {
            return Err(format!(
                "Foliage {} has no visible pixels at the 0.5 alpha cutoff after fitting. Replace that view with a visible plant on a transparent background.",
                role.label()
            ));
        }
        self.tiles.push(tile);
        self.visible[i] = visible;
        self.clear[i] = clear;
        Ok(())
    }

    pub(crate) fn finish(mut self, directory: &Path) -> R<(AtlasMap, RgbaImage)> {
        let tiles = self.tiles.try_into().map_err(|_| BAD_ATLAS)?;
        bleed(&mut self.pixels);
        let mut out = create(&directory.join(ATLAS))?;
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                self.pixels.as_raw(),
                SIDE,
                SIDE,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|_| BAD_ATLAS)?;
        out.sync_all().map_err(|_| BAD_ATLAS)?;
        drop(out);
        let atlas_hash = hash_member(directory, ATLAS, ATLAS_BYTES)?.1;
        Ok((
            AtlasMap {
                schema_version: 1,
                atlas_hash,
                width: SIDE,
                height: SIDE,
                padding: PADDING,
                alpha_mode: "MASK".into(),
                alpha_cutoff: 0.5,
                tiles,
                cutoff_visible_pixels: self.visible,
                transparent_pixels: self.clear,
            },
            self.pixels,
        ))
    }
}

fn bleed(pixels: &mut RgbaImage) {
    let count = SIDE * SIDE;
    let mut distance = vec![u8::MAX; count as usize];
    let mut queue = Vec::with_capacity(count as usize);
    let raw: &mut [u8] = pixels.as_mut();
    for (i, d) in distance.iter_mut().enumerate() {
        // Legacy seeds all nonzero alpha texels, including the semitransparent
        // ones. Eligibility is stricter, not a change to the actual bleed.
        if raw[i * 4 + 3] != 0 {
            *d = 0;
            queue.push(i as u32);
        }
    }
    let mut head = 0;
    while let Some(&p) = queue.get(head) {
        head += 1;
        let d = distance[p as usize];
        if u32::from(d) >= PADDING {
            continue;
        }
        let x = p % SIDE;
        let neighbors = [
            if x > 0 { p - 1 } else { count },
            if x + 1 < SIDE { p + 1 } else { count },
            if p >= SIDE { p - SIDE } else { count },
            if p + SIDE < count { p + SIDE } else { count },
        ];
        for q in neighbors {
            if q >= count || distance[q as usize] != u8::MAX {
                continue;
            }
            distance[q as usize] = d + 1;
            raw.copy_within((p * 4) as usize..(p * 4 + 3) as usize, (q * 4) as usize);
            queue.push(q);
        }
    }
}

pub(crate) fn decode_atlas(raw: &[u8], map: &AtlasMap) -> R<RgbaImage> {
    if raw.len() as u64 > ATLAS_BYTES
        || raw.len() < 45
        || !raw.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
        || !raw.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
        || raw[16..24] != [0, 0, 8, 0, 0, 0, 8, 0]
        || raw[24..26] != [8, 6]
    {
        return Err(BAD_ATLAS.into());
    }
    let mut reader = image::ImageReader::with_format(io::Cursor::new(raw), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(SIDE);
    limits.max_image_height = Some(SIDE);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let raster = reader.decode().map_err(|_| BAD_ATLAS)?.into_rgba8();
    if raster.dimensions() != (SIDE, SIDE) {
        return Err(BAD_ATLAS.into());
    }
    for (i, tile) in map.tiles.iter().enumerate() {
        let r = tile.rect;
        if r.width == 0
            || r.height == 0
            || r.x.checked_add(r.width).is_none_or(|v| v > SIDE)
            || r.y.checked_add(r.height).is_none_or(|v| v > SIDE)
        {
            return Err(BAD_ATLAS.into());
        }
        let (mut clear, mut visible) = (0, 0);
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                let a = raster.get_pixel(x, y)[3];
                clear += u32::from(a == 0);
                visible += u32::from(a >= 128);
            }
        }
        if clear != map.transparent_pixels[i]
            || visible != map.cutoff_visible_pixels[i]
            || clear == 0
            || visible == 0
        {
            return Err(BAD_ATLAS.into());
        }
    }
    // Only the fitted rectangles may have non-zero alpha. RGB bleed may
    // extend into any nearby transparent pixel, never its alpha.
    if raster.enumerate_pixels().any(|(x, y, p)| {
        p[3] != 0
            && !map.tiles.iter().any(|t| {
                let r = t.rect;
                x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
            })
    }) {
        return Err(BAD_ATLAS.into());
    }
    Ok(raster)
}

fn create(path: &Path) -> R<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| "Cannot stage the exact local foliage files.".into())
}

pub(crate) fn hash_member(root: &Path, name: &str, limit: u64) -> R<(u64, String)> {
    let file = projects::open_regular_member(root, Path::new(name)).map_err(|_| BAD_MODEL)?;
    let size = file.metadata().map_err(|_| BAD_MODEL)?.len();
    if size == 0 || size > limit {
        return Err(BAD_MODEL.into());
    }
    projects::stream(file, io::sink(), size).map_err(|_| BAD_MODEL.into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ModelFile {
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerOutput {
    path: String,
    hash: String,
    format: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Worker {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: Option<String>,
    atlas_hash: String,
    plane_count: u8,
    directed_faces: u8,
    alpha_mode: String,
    alpha_cutoff: f64,
    tiles: [Tile; 4],
    outputs: [WorkerOutput; 3],
}

pub(crate) fn run_cards(
    work: &Path,
    map: &AtlasMap,
    atlas: &RgbaImage,
) -> R<([ModelFile; 3], String)> {
    let output = work.join("outputs");
    fs::create_dir(&output).map_err(|_| BAD_MODEL)?;
    stage_surface_scripts(work)?;
    serde_json::to_writer(
        create(&work.join("request.json"))?,
        &json!({
            "mode":"foliage","atlas":work.join(ATLAS),"atlasHash":map.atlas_hash,
            "tiles":map.tiles,"outputDirectory":output,"report":work.join("report.json"),
        }),
    )
    .map_err(|_| "Cannot encode the local foliage request.")?;
    run_surface_script(work, "Foliage cards require configured local Blender 5.3.")?;
    let raw = read_worker_report(work, MAP_BYTES)?;
    let proof: Worker = serde_json::from_slice(&raw.bytes).map_err(|_| BAD_MODEL)?;
    if proof.schema_version != 1
        || proof.mode != "foliage"
        || !proof.ok
        || proof.autoexec != "disabled"
        || proof.source_hash.is_some()
        || proof.atlas_hash != map.atlas_hash
        || proof.plane_count != 3
        || proof.directed_faces != 6
        || proof.alpha_mode != "MASK"
        || proof.alpha_cutoff != 0.5
        || proof.tiles != map.tiles
        || hash_member(work, ATLAS, ATLAS_BYTES)?.1 != map.atlas_hash
    {
        return Err(BAD_MODEL.into());
    }
    exact_partition_files(&output, MODELS.into_iter().map(str::to_owned)).map_err(|_| BAD_MODEL)?;
    let mut results = Vec::new();
    for ((name, format), row) in MODELS
        .into_iter()
        .zip(["blend", "fbx", "glb"])
        .zip(proof.outputs)
    {
        if row.format != format
            || !valid_digest(&row.hash)
            || !same_output_name(&output.join(name), &row.path)
        {
            return Err(BAD_MODEL.into());
        }
        let (bytes, sha256) = hash_member(&output, name, MODEL_BYTES)?;
        if sha256 != row.hash {
            return Err(BAD_MODEL.into());
        }
        let mut f =
            projects::open_regular_member(&output, Path::new(name)).map_err(|_| BAD_MODEL)?;
        match format {
            "blend" => {
                let mut header = [0; 7];
                f.read_exact(&mut header).map_err(|_| BAD_MODEL)?;
                if &header != b"BLENDER" && !header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
                    return Err(BAD_MODEL.into());
                }
            }
            "fbx" => {
                if !fbx_container(&mut f, bytes).map_err(|_| BAD_MODEL)? {
                    return Err(BAD_MODEL.into());
                }
                f.rewind().map_err(|_| BAD_MODEL)?;
                if projects::stream(f, io::sink(), bytes)
                    .map_err(|_| BAD_MODEL)?
                    .1
                    != sha256
                {
                    return Err(BAD_MODEL.into());
                }
            }
            "glb" => {
                read_card_model(
                    work,
                    Path::new("outputs"),
                    &ModelFile {
                        bytes,
                        sha256: sha256.clone(),
                    },
                    map,
                    atlas,
                )?;
            }
            _ => return Err(BAD_MODEL.into()),
        }
        results.push(ModelFile { bytes, sha256 });
    }
    Ok((results.try_into().map_err(|_| BAD_MODEL)?, raw.sha256))
}

pub(crate) fn read_card_model(
    root: &Path,
    relative: &Path,
    info: &ModelFile,
    map: &AtlasMap,
    atlas: &RgbaImage,
) -> R<glb::Scene> {
    let name = relative.join(MODELS[2]);
    if !(1..=MODEL_BYTES).contains(&info.bytes) {
        return Err(BAD_MODEL.into());
    }
    assembly_source_profile(root, &name, info.bytes).map_err(|_| BAD_MODEL)?;
    let file = projects::open_regular_member(root, &name).map_err(|_| BAD_MODEL)?;
    let scene = glb::load_sized_verified_stream(root.join(name), file, info.bytes, &info.sha256)
        .map_err(|_| BAD_MODEL)?;
    if !verify_geometry(&scene, map, atlas) {
        return Err(BAD_MODEL.into());
    }
    Ok(scene)
}

fn stock_attributes(attributes: impl IntoIterator<Item = gltf::Semantic>) -> bool {
    let mut seen = 0u8;
    for attribute in attributes {
        let bit = match attribute {
            gltf::Semantic::Positions => 1,
            gltf::Semantic::Normals => 2,
            gltf::Semantic::TexCoords(0) => 4,
            // The renderer multiplies vertex color and alpha with the
            // atlas. The stock recipe doesn't author COLOR_0.
            _ => return false,
        };
        if seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    seen == 7
}

fn verify_geometry(scene: &glb::Scene, map: &AtlasMap, atlas: &RgbaImage) -> bool {
    let [part] = scene.parts.as_slice() else {
        return false;
    };
    let [image] = scene.images.as_slice() else {
        return false;
    };
    let Some(mat) = scene.materials.get(part.mat) else {
        return false;
    };
    if scene.bones != 0
        || scene.triangles != 12
        || mat.alpha != glb::Alpha::Mask
        || mat.cutoff != 0.5
        || mat.two_sided
        || !mat.albedo.is_some_and(|texture| texture.image == 0)
        || mat.base != Vec4::ONE
        || image.as_ref() != atlas
        || part.verts.iter().any(|vertex| vertex.color != Vec4::ONE)
    {
        return false;
    }
    let Some(raw) = gltf::Gltf::from_slice(&scene.bytes).ok() else {
        return false;
    };
    let Some(mesh) = raw.meshes().next() else {
        return false;
    };
    let Some(primitive) = mesh.primitives().next() else {
        return false;
    };
    if raw.meshes().count() != 1
        || raw.nodes().count() != 1
        || raw.scenes().count() != 1
        || raw.materials().count() != 1
        || raw.textures().count() != 1
        || raw.images().count() != 1
        || mesh.primitives().count() != 1
        || !stock_attributes(primitive.attributes().map(|(semantic, _)| semantic))
    {
        return false;
    }
    let Some(explicit) = raw.materials().nth(part.mat) else {
        return false;
    };
    if explicit.alpha_cutoff() != Some(0.5)
        || !matches!(
            raw.images().next().map(|image| image.source()),
            Some(gltf::image::Source::View {
                mime_type: "image/png",
                ..
            })
        )
    {
        return false;
    }
    let bases = [
        [
            [-0.5, 0., -0.5],
            [0.5, 0., -0.5],
            [0.5, 0., 0.5],
            [-0.5, 0., 0.5],
        ],
        [
            [0., -0.5, -0.5],
            [0., 0.5, -0.5],
            [0., 0.5, 0.5],
            [0., -0.5, 0.5],
        ],
        [
            [-0.5, -0.5, 0.],
            [0.5, -0.5, 0.],
            [0.5, 0.5, 0.],
            [-0.5, 0.5, 0.],
        ],
    ];
    let roles = [
        Role::Front,
        Role::Back,
        Role::Side,
        Role::Side,
        Role::Top,
        Role::Top,
    ];
    let quads = std::array::from_fn::<_, 6, _>(|i| {
        let r = map.tiles[roles[i].index()].rect;
        let (u0, u1) = (
            r.x as f32 / SIDE as f32,
            (r.x + r.width) as f32 / SIDE as f32,
        );
        let (top, bottom) = (
            r.y as f32 / SIDE as f32,
            (r.y + r.height) as f32 / SIDE as f32,
        );
        let uv = [
            Vec2::new(u0, bottom),
            Vec2::new(u1, bottom),
            Vec2::new(u1, top),
            Vec2::new(u0, top),
        ];
        let pos = std::array::from_fn::<_, 4, _>(|c| {
            let mut p = bases[i / 2][if i % 2 == 0 { c } else { 3 - c }];
            p[[1, 0, 2][i / 2]] += if i % 2 == 0 { -0.0001 } else { 0.0001 };
            Vec3::new(p[0], p[2], -p[1])
        });
        (pos, uv, (pos[1] - pos[0]).cross(pos[2] - pos[0]))
    });
    let mut masks = [0u16; 6];
    for tri in &part.tris {
        let points = tri.map(|id| part.verts[id as usize]);
        let Some((i, mask)) = quads.iter().enumerate().find_map(|(i, (pos, uv, normal))| {
            let mut mask = 0u32;
            for v in &points {
                let corner = (0..4).find(|&c| {
                    (v.pos - pos[c]).length() < 1e-6
                        && (v.uv - uv[c]).length() < 1e-6
                        && v.normal.dot(*normal) > 0.999
                })?;
                mask |= 1 << corner;
            }
            let winding = (points[1].pos - points[0].pos).cross(points[2].pos - points[0].pos);
            (mask.count_ones() == 3 && winding.dot(*normal) > 0.999).then_some((i, mask))
        }) else {
            return false;
        };
        let bit = 1 << mask;
        if masks[i] & bit != 0 {
            return false;
        }
        masks[i] |= bit;
    }
    masks
        .into_iter()
        .all(|m| m == ((1 << 7) | (1 << 13)) || m == ((1 << 11) | (1 << 14)))
}

#[cfg(test)]
#[test]
fn native_foliage_legacy_floor_and_cutoff_are_distinct_from_bleed() {
    let sha = "a".repeat(64);
    let r = tile(Role::Back, &sha, 136, 232).unwrap().rect;
    assert_eq!((r.x, r.y, r.width, r.height), (1245, 16, 581, 991));
    let mut view = RgbaImage::new(8, 8);
    for x in 1..7 {
        for y in 1..7 {
            view.put_pixel(x, y, image::Rgba([16, 84, 120, 127]));
        }
    }
    let mut b = AtlasBuilder::new();
    assert!(
        b.add(Role::Front, &sha, &view)
            .unwrap_err()
            .contains("0.5 alpha cutoff")
    );
    view.put_pixel(2, 2, image::Rgba([16, 84, 120, 128]));
    assert!(b.add(Role::Front, &sha, &view).is_ok());
    let mut downsampled = RgbaImage::new(2048, 2048);
    downsampled.put_pixel(1, 1, image::Rgba([16, 84, 120, 128]));
    assert!(
        b.add(Role::Back, &sha, &downsampled)
            .unwrap_err()
            .contains("Back has no visible pixels")
    );
    let mut a = RgbaImage::new(SIDE, SIDE);
    a.put_pixel(5, 5, image::Rgba([1, 2, 3, 127]));
    a.put_pixel(5, 7, image::Rgba([4, 5, 6, 128]));
    bleed(&mut a);
    assert_eq!(a.get_pixel(5, 6).0, [1, 2, 3, 0]); // row-major tie, even alpha=127
    assert_eq!(a.get_pixel(5, 21).0, [4, 5, 6, 0]);
}

#[cfg(test)]
#[test]
fn native_foliage_stock_profile_refuses_vertex_color_that_can_hide_the_atlas() {
    use gltf::Semantic::{Colors, Normals, Positions, TexCoords};
    assert!(stock_attributes([Positions, Normals, TexCoords(0)]));
    assert!(!stock_attributes([
        Positions,
        Normals,
        TexCoords(0),
        Colors(0)
    ]));
    assert!(!stock_attributes([Positions, Normals, TexCoords(1)]));
    assert!(!stock_attributes([Positions, TexCoords(0)]));
}
