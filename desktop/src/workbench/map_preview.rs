use super::*;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Cursor;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const PREVIEW_EDGE: u32 = 1200;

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

fn decode(bytes: &[u8], request: &MapRequest) -> R<MapPreview> {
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
    let image = DynamicImage::from_decoder(decoder).map_err(err)?;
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

pub fn preview_map(path: &Path, request: &MapRequest) -> R<MapPreview> {
    if Format::source(path)? != Format::Blend || !request.bounded() {
        return Err("Choose a packed BLEND map within the preview limits.".into());
    }
    let temp = tempfile::Builder::new()
        .prefix("aetherflow-map-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let (len, hash) = copy_source(path, &work)?;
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
    let result = decode(&bytes, request)?;
    let (current, actual_len) = regular(path)?;
    if actual_len != len || stream(current, io::sink(), len)?.1 != hash {
        return Err("The inspected BLEND changed. Reinspect the source.".into());
    }
    Ok(result)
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
    }
}
