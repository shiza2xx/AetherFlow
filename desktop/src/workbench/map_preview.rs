use super::*;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Cursor;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const PREVIEW_EDGE: u32 = 1200;
const CROP_EDGE: u32 = 128;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MapRequest {
    source_sha256: String,
    pub material: String,
    pub channel: MapRole,
    node: String,
    pub image: String,
    pub width: u32,
    pub height: u32,
    pub color_space: String,
    pub payload_sha256: String,
}

impl MapRequest {
    pub fn from_inspection(proof: &Inspection, material: usize, binding: usize) -> Option<Self> {
        if proof.source_format != "blend" {
            return None;
        }
        let m = proof.materials.get(material)?;
        let b = m.bindings.get(binding)?;
        if !matches!(
            b.status,
            MapStatus::Verified | MapStatus::Mismatch | MapStatus::Ambiguous
        ) || !b.valid()
        {
            return None;
        }
        Some(Self {
            source_sha256: proof.source_sha256.clone(),
            material: m.name.clone(),
            channel: b.channel,
            node: b.node.clone()?,
            image: b.image.clone()?,
            width: b.width?,
            height: b.height?,
            color_space: b.color_space.clone()?,
            payload_sha256: b.payload_sha256.clone()?,
        })
    }

    pub(crate) fn source_digest(&self) -> &str {
        &self.source_sha256
    }

    pub fn channel_label(&self) -> &'static str {
        match self.channel {
            MapRole::BaseColor => "Base Color",
            MapRole::Normal => "Tangent Normal",
        }
    }

    pub(crate) fn bounded(&self) -> bool {
        valid_digest(&self.source_sha256)
            && valid_digest(&self.payload_sha256)
            && [&self.material, &self.node, &self.image, &self.color_space]
                .iter()
                .all(|s| label(s))
            && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
            && u64::from(self.width) * u64::from(self.height) <= MAX_PIXELS
    }
}

pub struct MapPreview {
    pub pixels: RgbaImage,
    pub downsampled: bool,
}

fn decode_original(bytes: &[u8], request: &MapRequest) -> R<DynamicImage> {
    if !request.bounded() || bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
        return Err("The packed map exceeds supported dimensions or byte limits.".into());
    }
    if format!("{:x}", Sha256::digest(bytes)) != request.payload_sha256 {
        return Err("Packed image bytes do not match the inspected SHA-256.".into());
    }
    let format = match image::guess_format(bytes) {
        Ok(f @ (ImageFormat::Png | ImageFormat::Jpeg)) => f,
        _ => return Err("Packed map preview supports PNG and JPEG only.".into()),
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(err)?;
    if decoder.dimensions() != (request.width, request.height) {
        return Err("Image dimensions do not match the inspected map.".into());
    }
    DynamicImage::from_decoder(decoder).map_err(err)
}

fn decode(bytes: &[u8], request: &MapRequest) -> R<MapPreview> {
    let image = decode_original(bytes, request)?;
    let downsampled = request.width.max(request.height) > PREVIEW_EDGE;
    let pixels = if downsampled {
        image.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE)
    } else {
        image
    }
    .into_rgba8();
    Ok(MapPreview {
        pixels,
        downsampled,
    })
}

/// The completed preview established the binding and packed digest. Identical
/// source bytes preserve that proof; no additional Blender process is needed.
pub fn verify_map_source(path: &Path, request: &MapRequest) -> R<VerifiedMapSource> {
    let (file, len) = regular(path)?;
    if Format::source(path)? != Format::Blend
        || !(17..=MAX_SOURCE).contains(&len)
        || !request.bounded()
    {
        return Err("The selected source no longer qualifies as a packed map.".into());
    }
    let before = file.metadata().map_err(err)?;
    if stream(file, io::sink(), len)?.1 != request.source_sha256 {
        return Err("The inspected BLEND changed. Reinspect the source.".into());
    }
    let proof = VerifiedMapSource(before);
    proof.check(path)?;
    Ok(proof)
}

pub struct VerifiedMapSource(fs::Metadata);

impl VerifiedMapSource {
    pub fn check(&self, path: &Path) -> R<()> {
        let meta = fs::symlink_metadata(path).map_err(err)?;
        let old = &self.0;
        #[cfg(unix)]
        let same_identity = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
                == (old.dev(), old.ino(), old.ctime(), old.ctime_nsec())
        };
        #[cfg(not(unix))]
        let same_identity = meta.created().map_err(err)? == old.created().map_err(err)?;
        if !ordinary(&meta)
            || !meta.is_file()
            || meta.len() != old.len()
            || meta.modified().map_err(err)? != old.modified().map_err(err)?
            || !same_identity
        {
            return Err("The inspected BLEND changed. Reinspect the source.".into());
        }
        Ok(())
    }
}

/// Rectangle and anchor are zero-based in the original decoded raster (top left).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropBounds {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub anchor_x: u32,
    pub anchor_y: u32,
}

pub struct MapCrop {
    pub bounds: CropBounds,
    pub pixels: RgbaImage,
}

fn crop_pixels(image: DynamicImage, pt: crate::workbench_map_notes::ImagePoint) -> R<MapCrop> {
    if !pt.valid() {
        return Err("The texture note is outside the original image.".into());
    }
    let (w, h) = (image.width(), image.height());
    let anchor_x = ((pt.u as f64 * w as f64).floor() as u32).min(w - 1);
    let anchor_y = ((pt.v as f64 * h as f64).floor() as u32).min(h - 1);
    let (width, height) = (w.min(CROP_EDGE), h.min(CROP_EDGE));
    let x = anchor_x.saturating_sub(width / 2).min(w - width);
    let y = anchor_y.saturating_sub(height / 2).min(h - height);
    Ok(MapCrop {
        bounds: CropBounds {
            x,
            y,
            width,
            height,
            anchor_x,
            anchor_y,
        },
        pixels: image.crop_imm(x, y, width, height).into_rgba8(),
    })
}

pub(crate) fn with_original_packed_pixels<T>(
    path: &Path,
    request: &MapRequest,
    checked: impl FnOnce(&[u8], ImageFormat, RgbaImage) -> R<T>,
) -> R<T> {
    load_map(path, request, |bytes| {
        let decoded = decode_original(bytes, request)?.into_rgba8();
        let format = image::guess_format(bytes).map_err(err)?;
        checked(bytes, format, decoded)
    }).map(|(value, _)| value)
}

pub fn preview_map(path: &Path, request: &MapRequest) -> R<MapPreview> {
    load_map(path, request, |bytes| decode(bytes, request)).map(|(image, _)| image)
}

pub fn crop_map(
    path: &Path,
    request: &MapRequest,
    point: crate::workbench_map_notes::ImagePoint,
) -> R<(MapCrop, VerifiedMapSource)> {
    if !point.valid() {
        return Err("The texture note is outside the original image.".into());
    }
    load_map(path, request, |bytes| {
        crop_pixels(decode_original(bytes, request)?, point)
    })
}

fn load_map<T>(
    path: &Path,
    request: &MapRequest,
    pixels: impl FnOnce(&[u8]) -> R<T>,
) -> R<(T, VerifiedMapSource)> {
    if Format::source(path)? != Format::Blend || !request.bounded() {
        return Err("Choose a packed BLEND map within the preview limits.".into());
    }
    let temp = tempfile::Builder::new()
        .prefix("aetherflow-map-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let (_, hash) = copy_source(path, &work)?;
    if hash != request.source_sha256 {
        return Err("The inspected BLEND changed. Reinspect the source.".into());
    }
    for (name, code) in [
        ("preflight.py", include_str!("preflight.py")),
        ("preview.py", include_str!("preview.py")),
        ("material_maps.py", include_str!("material_maps.py")),
        ("map_preview.py", include_str!("map_preview.py")),
        ("texture_graph.py", include_str!("../texture_graph.py")),
    ] {
        fs::write(work.join(name), code).map_err(err)?;
    }
    fs::write(
        work.join("map.json"),
        serde_json::to_vec(request).map_err(err)?,
    )
    .map_err(err)?;
    let run_result = run_script(&work, &hash, "map_preview.py");
    let report = match read_report(&work) {
        Ok(v) => v,
        Err(e) => {
            run_result?;
            return Err(format!("Missing map verification report: {e}"));
        }
    };
    if let Some(message) = report["error"].as_str() {
        let clean: String = message
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        return Err(clean);
    }
    run_result?;
    if serde_json::from_value::<MapRequest>(report).map_err(err)? != *request {
        return Err("Map report does not match the selected binding.".into());
    }
    let (file, length) = regular(&work.join("map.bytes"))?;
    if !(1..=MAX_BYTES).contains(&length) {
        return Err("Unrecognized packed map byte count.".into());
    }
    let mut bytes = vec![];
    file.take(length + 1).read_to_end(&mut bytes).map_err(err)?;
    if bytes.len() as u64 != length {
        return Err("Packed map changed while it was read.".into());
    }
    let result = pixels(&bytes)?;
    let source = verify_map_source(path, request)?;
    Ok((result, source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn request(width: u32, height: u32, bytes: &[u8]) -> MapRequest {
        MapRequest {
            source_sha256: "a".repeat(64),
            material: "Material".into(),
            channel: MapRole::BaseColor,
            node: "Texture".into(),
            image: "Packed".into(),
            width,
            height,
            color_space: "sRGB".into(),
            payload_sha256: digest(bytes),
        }
    }

    #[test]
    fn decode_enforces_exact_hash_dimensions_and_static_png_jpeg() {
        let png = |w, h| {
            let mut out = Cursor::new(vec![]);
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                w,
                h,
                image::Rgb([115, 77, 165]),
            ))
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
            out.into_inner()
        };
        let source = png(1220, 40);
        let mut req = request(1220, 40, &source);
        let large = decode(&source, &req).unwrap();
        assert_eq!(large.pixels.width(), 1200);
        assert!(large.downsampled);
        req.width = 1200;
        assert!(decode(&source, &req).err().unwrap().contains("dimensions"));
        req.width = 1220;
        req.payload_sha256 = digest(b"wrong texture");
        assert!(decode(&source, &req).err().unwrap().contains("SHA-256"));
        assert!(!request(8192, 8192, &source).bounded());
        let gif = b"GIF89a";
        assert!(
            decode(gif, &request(20, 20, gif))
                .err()
                .unwrap()
                .contains("PNG and JPEG")
        );
        let mut jpg = Cursor::new(vec![]);
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            12,
            16,
            image::Rgb([110, 75, 120]),
        ))
        .write_to(&mut jpg, ImageFormat::Jpeg)
        .unwrap();
        let data = jpg.into_inner();
        let pixels = decode(&data, &request(12, 16, &data)).unwrap();
        assert_eq!(pixels.pixels.dimensions(), (12, 16));
        assert!(!pixels.downsampled);
    }

    #[test]
    fn original_crop_clamps_edges_without_resampling_or_flipping() {
        use crate::workbench_map_notes::ImagePoint;
        let pixels = RgbaImage::from_fn(2048, 1025, |x, y| {
            image::Rgba([(x % 2 * 255) as u8, (y % 251) as u8, (x % 251) as u8, 255])
        });
        let mut b = Cursor::new(vec![]);
        DynamicImage::ImageRgba8(pixels.clone())
            .write_to(&mut b, ImageFormat::Png)
            .unwrap();
        let data = b.into_inner();
        let req = request(2048, 1025, &data);
        let sample = crop_pixels(
            decode_original(&data, &req).unwrap(),
            ImagePoint { u: 0.002, v: 0.995 },
        )
        .unwrap();
        assert_eq!(
            sample.bounds,
            CropBounds {
                x: 0,
                y: 897,
                width: 128,
                height: 128,
                anchor_x: 4,
                anchor_y: 1019
            }
        );
        assert_eq!(sample.pixels.get_pixel(4, 122), pixels.get_pixel(4, 1019));
        assert_eq!(sample.pixels.get_pixel(5, 122), pixels.get_pixel(5, 1019));
        let thumb = decode(&data, &req).unwrap();
        assert!(thumb.downsampled);
        assert!(
            thumb.pixels.get_pixel(4, 100).0[0] > 0 && thumb.pixels.get_pixel(4, 100).0[0] < 255
        );
        let small = crop_pixels(
            DynamicImage::ImageRgba8(RgbaImage::new(1, 7)),
            ImagePoint { u: 0.0, v: 0.0 },
        )
        .unwrap();
        assert_eq!(small.pixels.dimensions(), (1, 7));
    }

    #[test]
    #[ignore = "requires Blender 5.3 and fixture_workbench_material_maps.py"]
    fn real_map_preview_checks_distinct_channels_tampering_and_source_replacement() {
        let dir = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MAPS").unwrap());
        let original = dir.join("UV-Evidence.blend");
        let external = dir.join("UV-External.blend");
        let original_sha = digest(&fs::read(&original).unwrap());
        let external_sha = digest(&fs::read(&external).unwrap());
        let (proof, _) = inspect(&original).unwrap();
        let i = proof
            .materials
            .iter()
            .position(|m| m.name == "A Shared UV Evidence")
            .unwrap();
        let mut base = MapRequest::from_inspection(&proof, i, 0).unwrap();
        let normal = MapRequest::from_inspection(&proof, i, 1).unwrap();
        assert_ne!(base.payload_sha256, normal.payload_sha256);
        assert_eq!(
            preview_map(&original, &base)
                .unwrap()
                .pixels
                .get_pixel(8, 8)
                .0,
            [115, 77, 165, 255]
        );
        assert_eq!(
            preview_map(&original, &normal)
                .unwrap()
                .pixels
                .get_pixel(8, 8)
                .0,
            [130, 120, 255, 255]
        );

        let copy_dir = tempfile::tempdir().unwrap();
        let same_name = copy_dir.path().join(original.file_name().unwrap());
        fs::copy(&original, &same_name).unwrap();
        let mut wrong = base.clone();
        wrong.payload_sha256.clone_from(&normal.payload_sha256);
        assert!(
            preview_map(&same_name, &wrong)
                .err()
                .unwrap()
                .contains("Packed image bytes")
        );
        wrong = base.clone();
        wrong.channel = MapRole::Normal;
        assert!(
            preview_map(&same_name, &wrong)
                .err()
                .unwrap()
                .contains("selected channel")
        );
        fs::copy(&external, &same_name).unwrap();
        assert!(
            preview_map(&same_name, &base)
                .err()
                .unwrap()
                .contains("BLEND changed")
        );
        base.source_sha256.clone_from(&external_sha);
        assert!(
            preview_map(&same_name, &base)
                .err()
                .unwrap()
                .contains("Unpacked")
        );
        assert_eq!(digest(&fs::read(&same_name).unwrap()), external_sha);
        assert_eq!(digest(&fs::read(&original).unwrap()), original_sha);
        assert_eq!(digest(&fs::read(&external).unwrap()), external_sha);
    }

    #[test]
    #[ignore = "requires Blender 5.3 and the UV-Crop.blend map fixture"]
    fn real_packed_crop_keeps_top_edge_one_pixel_bars_and_rejects_replaced_source() {
        use crate::workbench_map_notes::ImagePoint;
        let dir = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MAPS").unwrap());
        let src = dir.join("UV-Crop.blend");
        let before = fs::read(&src).unwrap();
        let (proof, _) = inspect(&src).unwrap();
        let material = proof
            .materials
            .iter()
            .position(|m| m.name == "A Shared UV Evidence")
            .unwrap();
        let req = MapRequest::from_inspection(&proof, material, 0).unwrap();
        let anchor = ImagePoint { u: 0.005, v: 0.01 };
        let (crop, stamp) = crop_map(&src, &req, anchor).unwrap();
        assert_eq!(
            crop.bounds,
            CropBounds {
                x: 0,
                y: 0,
                width: 128,
                height: 128,
                anchor_x: 10,
                anchor_y: 10
            }
        );
        let original = image::open(dir.join("QA Fine Base.png"))
            .unwrap()
            .into_rgba8();
        assert_eq!(
            crop.pixels,
            image::imageops::crop_imm(&original, 0, 0, 128, 128).to_image()
        );
        assert_eq!(crop.pixels.get_pixel(10, 10).0, [248, 23, 45, 255]);
        assert_eq!(crop.pixels.get_pixel(11, 10).0, [9, 113, 231, 255]);
        assert_eq!(crop.pixels.get_pixel(10, 58).0, [19, 170, 61, 255]);
        stamp.check(&src).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let replacement = temp.path().join(src.file_name().unwrap());
        fs::copy(dir.join("UV-External.blend"), &replacement).unwrap();
        assert!(
            crop_map(&replacement, &req, anchor)
                .err()
                .unwrap()
                .contains("BLEND changed")
        );
        assert_eq!(fs::read(&src).unwrap(), before);
    }

    #[test]
    #[ignore = "requires Blender 5.3 and the explicitly selected R16 packed BLEND"]
    fn real_r16_hair_channels_show_original_details_and_bounded_pixels() {
        let source = PathBuf::from(std::env::var_os("AETHERFLOW_QA_BLEND").unwrap());
        let (proof, _) = inspect(&source).unwrap();
        let i = proof
            .materials
            .iter()
            .position(|m| {
                m.name.to_ascii_lowercase().contains("hair")
                    && m.bindings.iter().any(|b| {
                        b.payload_sha256.as_deref()
                            == Some(
                                "84a237fc5ef99f7a8700d529624656dbf8fb722dc17d76a12e2338224aa603d7",
                            )
                    })
            })
            .expect("R16 hair material");
        for (binding, space, hash) in [
            (
                0,
                "sRGB",
                "84a237fc5ef99f7a8700d529624656dbf8fb722dc17d76a12e2338224aa603d7",
            ),
            (
                1,
                "Non-Color",
                "a466d1bc6a51dc4f71762162666d971b65b674c5ba92b9cb1a413197a28f963f",
            ),
        ] {
            let req = MapRequest::from_inspection(&proof, i, binding).unwrap();
            assert_eq!(
                (
                    req.width,
                    req.height,
                    req.color_space.as_str(),
                    req.payload_sha256.as_str()
                ),
                (4096, 4096, space, hash)
            );
            let out = preview_map(&source, &req).unwrap();
            assert!(out.downsampled);
            assert_eq!(out.pixels.dimensions(), (1200, 1200));
        }
        let base = MapRequest::from_inspection(&proof, i, 0).unwrap();
        let (crop, _) = crop_map(
            &source,
            &base,
            crate::workbench_map_notes::ImagePoint { u: 0.998, v: 0.002 },
        )
        .unwrap();
        assert_eq!(
            crop.bounds,
            CropBounds {
                x: 3968,
                y: 0,
                width: 128,
                height: 128,
                anchor_x: 4087,
                anchor_y: 8
            }
        );
    }
}

/// A channel from an exact, already verified managed GLB. The enclosing
/// Workbench selection also pins its project/card/slot with an Opened token.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManagedMap {
    pub material_index: usize,
    pub image_index: usize,
    pub tex_coord: u32,
    pub request: MapRequest,
}

fn embedded<'a>(bin: &'a [u8], image: gltf::Image<'_>) -> R<(&'a [u8], ImageFormat)> {
    let gltf::image::Source::View { view, mime_type } = image.source() else {
        return Err("Only embedded GLB PNG/JPEG maps are supported.".into());
    };
    if !matches!(view.buffer().source(), gltf::buffer::Source::Bin)
        || view.buffer().index() != 0
        || view.length() == 0
        || view.length() as u64 > MAX_BYTES
    {
        return Err("Embedded GLB image is not in the bounded binary buffer.".into());
    }
    let end = view
        .offset()
        .checked_add(view.length())
        .ok_or("Invalid embedded image range.")?;
    let data = bin
        .get(view.offset()..end)
        .ok_or("Invalid embedded image range.")?;
    let format = match mime_type {
        "image/png" if data.starts_with(b"\x89PNG\r\n\x1a\n") => ImageFormat::Png,
        "image/jpeg" if data.starts_with(b"\xff\xd8") => ImageFormat::Jpeg,
        _ => return Err("Embedded GLB image is not a supported PNG/JPEG.".into()),
    };
    Ok((data, format))
}

fn channel_texture<'a>(
    mat: &gltf::Material<'a>,
    channel: MapRole,
) -> Option<(gltf::image::Image<'a>, u32)> {
    match channel {
        MapRole::BaseColor => mat
            .pbr_metallic_roughness()
            .base_color_texture()
            .map(|t| (t.texture().source(), t.tex_coord())),
        MapRole::Normal => mat
            .normal_texture()
            .map(|t| (t.texture().source(), t.tex_coord())),
    }
}

pub(crate) fn managed_maps(origin: &crate::workbench_asset::Opened) -> R<Vec<ManagedMap>> {
    managed_maps_checked(origin.encoded(), &origin.request.digest)
}

pub(crate) fn managed_maps_for_glb(encoded:&[u8], source_sha256:&str) -> R<Vec<ManagedMap>> {
    if format!("{:x}", Sha256::digest(encoded)) != source_sha256 {
        return Err("The original GLB bytes changed.".into());
    }
    managed_maps_checked(encoded,source_sha256)
}

fn managed_maps_checked(encoded:&[u8], source_sha256:&str) -> R<Vec<ManagedMap>> {
    let raw = gltf::binary::Glb::from_slice(encoded).map_err(err)?;
    let gltf = gltf::Gltf::from_slice(&raw.json).map_err(err)?;
    let bin = raw.bin.as_deref().ok_or("Missing GLB image buffer.")?;
    let safe_label = |name: Option<&str>, fallback: String| {
        name.map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(96)
                .collect::<String>()
        })
        .filter(|n| !n.trim().is_empty())
        .unwrap_or(fallback)
    };
    // Images shared by several materials should be hashed and probed once.
    let mut images = std::collections::BTreeMap::new();
    let mut rows = Vec::new();
    for mat in gltf.materials().take(MAX_ROWS) {
        let Some(material_index) = mat.index() else {
            continue;
        };
        for channel in [MapRole::BaseColor, MapRole::Normal] {
            let Some((image, tex_coord)) = channel_texture(&mat, channel) else {
                continue;
            };
            let image_index = image.index();
            let name = safe_label(image.name(), format!("Image {}", image_index + 1));
            let info = images.entry(image_index).or_insert_with(|| {
                let (data, format) = embedded(bin, image).ok()?;
                let (w, h) = ImageReader::with_format(Cursor::new(data), format)
                    .into_dimensions()
                    .ok()?;
                Some((w, h, format!("{:x}", Sha256::digest(data))))
            });
            let Some((width, height, digest)) = info else {
                continue;
            };
            let request = MapRequest {
                source_sha256: source_sha256.into(),
                material: safe_label(mat.name(), format!("Material {}", material_index + 1)),
                channel,
                node: format!("glTF texture {}", image_index + 1),
                image: name,
                width: *width,
                height: *height,
                color_space: (if channel == MapRole::BaseColor {
                    "sRGB (glTF)"
                } else {
                    "Linear data (glTF)"
                })
                .into(),
                payload_sha256: digest.clone(),
            };
            if request.bounded() {
                rows.push(ManagedMap {
                    material_index,
                    image_index,
                    tex_coord,
                    request,
                });
            }
        }
    }
    Ok(rows)
}

impl ManagedMap {
    pub(crate) fn bounded(&self, digest: &str) -> bool {
        self.request.source_sha256 == digest
            && self.material_index < MAX_ROWS
            && self.request.bounded()
    }

    fn image_bytes<'a>(&self, encoded: &'a [u8]) -> R<(&'a [u8], ImageFormat)> {
        let raw = gltf::binary::Glb::from_slice(encoded).map_err(err)?;
        let doc = gltf::Gltf::from_slice(&raw.json).map_err(err)?;
        let mat = doc
            .materials()
            .nth(self.material_index)
            .ok_or("Missing exact GLB material.")?;
        let (image, tex_coord) = channel_texture(&mat, self.request.channel)
            .ok_or("Missing exact GLB material channel.")?;
        if image.index() != self.image_index || tex_coord != self.tex_coord {
            return Err("GLB material binding does not match the pinned image.".into());
        }
        // from_slice borrows the binary chunk from encoded.
        let bin = match raw.bin {
            Some(std::borrow::Cow::Borrowed(bin)) => bin,
            _ => return Err("Missing GLB image buffer.".into()),
        };
        embedded(bin, image)
    }

    pub(crate) fn verify_encoded(&self, encoded: &[u8]) -> R<()> {
        let (bytes, format) = self.image_bytes(encoded)?;
        if format!("{:x}", Sha256::digest(bytes)) != self.request.payload_sha256
            || ImageReader::with_format(Cursor::new(bytes), format)
                .into_dimensions()
                .map_err(err)?
                != (self.request.width, self.request.height)
        {
            return Err("Saved texture note does not match its original image.".into());
        }
        Ok(())
    }

    fn with_bytes<T>(
        &self,
        origin: &crate::workbench_asset::Opened,
        use_bytes: impl FnOnce(&[u8]) -> R<T>,
    ) -> R<T> {
        origin.recheck()?;
        if !self.bounded(&origin.request.digest) {
            return Err("This map belongs to a different GLB revision.".into());
        }
        let (bytes, _) = self.image_bytes(origin.encoded())?;
        let result = use_bytes(bytes)?;
        origin.recheck()?;
        Ok(result)
    }

    pub(crate) fn with_export_pixels<T>(
        &self,
        origin: &crate::workbench_asset::Opened,
        use_source: impl FnOnce(&[u8], ImageFormat, RgbaImage) -> R<T>,
    ) -> R<T> {
        self.with_bytes(origin, |bytes| {
            let source = decode_original(bytes, &self.request)?;
            // Keep the exact PNG/JPEG bytes, and never describe a lossy
            // 16-bit-to-8-bit conversion as an unchanged marked image.
            if !matches!(
                source.color(),
                image::ColorType::L8
                    | image::ColorType::La8
                    | image::ColorType::Rgb8
                    | image::ColorType::Rgba8
            ) {
                return Err("Texture markup export needs an 8-bit original image.".into());
            }
            use_source(
                bytes,
                image::guess_format(bytes).map_err(err)?,
                source.into_rgba8(),
            )
        })
    }

    pub(crate) fn preview(&self, origin: &crate::workbench_asset::Opened) -> R<MapPreview> {
        self.with_bytes(origin, |bytes| decode(bytes, &self.request))
    }

    pub(crate) fn crop(
        &self,
        origin: &crate::workbench_asset::Opened,
        point: crate::workbench_map_notes::ImagePoint,
    ) -> R<MapCrop> {
        self.with_bytes(origin, |bytes| {
            crop_pixels(decode_original(bytes, &self.request)?, point)
        })
    }
}

#[cfg(test)]
mod managed_tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind, PendingAsset},
        projects,
        workbench_asset::Request,
        workspace::Slot,
    };
    use std::path::PathBuf;

    #[test]
    #[ignore = "requires a textured lantern GLB with distinct Base Color and Normal maps"]
    fn real_managed_maps_pin_channel_bytes_pixels_and_live_slot() {
        let path = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_MAP_GLB").unwrap());
        let t = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(t.path().join("app"));
        let project = lib.create("Managed texture QA").unwrap();
        let entry = PendingAsset::from_path(path, Kind::Prop).unwrap();
        let (catalog, reviews) = Catalog::default()
            .import_batch(&project.root, &[entry])
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let current = reviews[&card.id].current.as_ref().unwrap();
        let req = Request {
            root: project.root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: current.id().into(),
        };
        let (origin, _) = req.clone().open().unwrap();
        let maps = managed_maps(&origin).unwrap();
        assert_eq!(maps.len(), 3);
        let normal = maps
            .iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        let color = maps
            .iter()
            .find(|m| {
                m.material_index == normal.material_index && m.request.channel == MapRole::BaseColor
            })
            .unwrap();
        assert_ne!(color.request.payload_sha256, normal.request.payload_sha256);
        assert!(normal.request.color_space.starts_with("Linear"));
        assert!(color.request.color_space.starts_with("sRGB"));
        let img = normal.preview(&origin).unwrap();
        assert_eq!(img.pixels.dimensions(), (4, 4));
        assert_eq!(img.pixels.get_pixel(0, 0).0, [110, 130, 253, 255]);
        let crop = normal
            .crop(
                &origin,
                crate::workbench_map_notes::ImagePoint { u: 0.3, v: 0.5 },
            )
            .unwrap();
        assert_eq!((crop.bounds.anchor_x, crop.bounds.anchor_y), (1, 2));
        assert_eq!(crop.pixels.get_pixel(1, 2).0, [122, 130, 253, 255]);
        assert_ne!(color.preview(&origin).unwrap().pixels.dimensions(), (4, 4));
        let bad = ManagedMap {
            image_index: color.image_index,
            ..normal.clone()
        };
        assert!(matches!(bad.preview(&origin), Err(e) if e.contains("pinned image")));
        let next = crate::assets_catalog::tests::triangle(1.);
        let (staged, _) = reviews[&card.id]
            .stage(&folder, "Other.glb", &next)
            .unwrap();
        assert!(
            color.preview(&origin).is_ok(),
            "an unrelated candidate does not change Current"
        );
        let during_read = color.with_bytes(&origin, |data| {
            let pixels = decode(data, &color.request)?;
            staged.accept(&folder).unwrap();
            Ok(pixels)
        });
        assert!(
            during_read.is_err(),
            "a live slot replaced mid-read must not deliver old pixels"
        );
        assert!(color.preview(&origin).is_err());
        assert!(
            normal
                .crop(
                    &origin,
                    crate::workbench_map_notes::ImagePoint { u: 0.3, v: 0.5 }
                )
                .is_err()
        );
        assert!(req.open().is_err());
        assert!(
            !project
                .root
                .join(crate::workbench_map_notes::INDEX)
                .exists()
        );
    }
}
