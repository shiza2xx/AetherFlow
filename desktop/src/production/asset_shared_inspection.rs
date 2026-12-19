//! Checked PNGs from the legacy orthographic Workbench component inspection.
use super::{
    asset_shared_inventory::{Component, Inventory, component_id_valid},
    asset_shared_verify::{WorkerReport, render_checked_source},
    *,
};
use std::collections::HashSet;

pub(crate) const INSPECTION_DIMENSION: u32 = 512;
pub(crate) const MAX_INSPECTION_PNG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_IMAGES: usize = 8;
const MIN_FOREGROUND: u32 = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct InspectionImage {
    pub(crate) component_id: String,
    pub(crate) sha256: String,
    pub(crate) bytes: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) foreground_pixels: u32,
}

impl InspectionImage {
    pub(crate) fn valid(&self) -> bool {
        component_id_valid(&self.component_id)
            && valid_digest(&self.sha256)
            && (1..=MAX_INSPECTION_PNG_BYTES).contains(&self.bytes)
            && self.width == INSPECTION_DIMENSION
            && self.height == INSPECTION_DIMENSION
            && (MIN_FOREGROUND..INSPECTION_DIMENSION.pow(2)).contains(&self.foreground_pixels)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Report {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: String,
    components: Vec<Component>,
    outputs: Vec<WorkerImage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkerImage {
    component_id: String,
    format: String,
    path: String,
    hash: String,
}

pub(crate) fn inspection_ids_valid(ids: &[String]) -> bool {
    let mut unique = HashSet::new();
    (1..=MAX_IMAGES).contains(&ids.len())
        && ids
            .iter()
            .all(|id| component_id_valid(id) && unique.insert(id))
}

pub(crate) fn inspection_image_name(id: &str) -> String {
    format!("inspect-{id}.png")
}

pub(crate) fn verify_inspection_png(bytes: &[u8], id: &str) -> R<u32> {
    if !component_id_valid(id) {
        return Err("Malformed or oversized Blender inspection PNG.".into());
    }
    verify_orthographic_png(bytes, id)
}

pub(super) fn verify_orthographic_png(bytes: &[u8], label: &str) -> R<u32> {
    if bytes.len() as u64 > MAX_INSPECTION_PNG_BYTES
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || !bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
    {
        return Err("Malformed or oversized Blender inspection PNG.".into());
    }
    let mut decoder =
        image::ImageReader::with_format(io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(INSPECTION_DIMENSION);
    limits.max_image_height = Some(INSPECTION_DIMENSION);
    limits.max_alloc = Some(8 * 1024 * 1024);
    decoder.limits(limits);
    let decoded = decoder
        .decode()
        .map_err(|_| "Blender inspection PNG could not be decoded within its limits.")?;
    let buffer = decoded
        .as_rgba8()
        .ok_or("Blender inspection requires an RGBA8 PNG.")?;
    if buffer.dimensions() != (INSPECTION_DIMENSION, INSPECTION_DIMENSION) {
        return Err("Blender inspection requires one exact 512 × 512 PNG per component.".into());
    }
    let foreground = buffer.pixels().filter(|pixel| pixel.0[3] >= 32).count() as u32;
    if foreground < MIN_FOREGROUND || !buffer.pixels().any(|pixel| pixel.0[3] >= 224) {
        return Err(format!(
            "Component {label} is not visible from the orthographic view. No inspection was saved."
        ));
    }
    let edge = INSPECTION_DIMENSION - 1;
    if [(0, 0), (edge, 0), (0, edge), (edge, edge)]
        .into_iter()
        .any(|(x, y)| buffer.get_pixel(x, y).0[3] != 0)
    {
        return Err("Blender inspection PNG is missing its transparent margin.".into());
    }
    Ok(foreground)
}

// Never open a reported path. At most accept an equivalent spelling of our
// precomputed file, including Windows' common non-verbatim path representation.
pub(super) fn same_output_name(expected: &Path, reported: &str) -> bool {
    let name = Path::new(reported);
    if !name.is_absolute() {
        return false;
    }
    if expected == name {
        return true;
    }
    #[cfg(windows)]
    if let Some(text) = expected.to_str() {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return Path::new(&format!(r"\\{unc}")) == name;
        }
        if let Some(normal) = text.strip_prefix(r"\\?\") {
            return Path::new(normal) == name;
        }
    }
    false
}

fn read_images(
    folder: &Path,
    outputs: Vec<WorkerImage>,
    ids: &[String],
) -> R<Vec<(InspectionImage, Vec<u8>)>> {
    if outputs.len() != ids.len()
        || crate::projects::directory(folder).ok().as_deref() != Some(folder)
    {
        return Err("The Blender inspection did not produce the exact requested PNG batch.".into());
    }
    let mut names: HashSet<_> = ids.iter().map(|id| inspection_image_name(id)).collect();
    for entry in fs::read_dir(folder).map_err(|_| "Cannot inspect the Blender PNG batch.")? {
        let entry = entry.map_err(|_| "Cannot inspect the Blender PNG batch.")?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| names.remove(name))
            || !entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            return Err("Blender returned an extra or unsafe inspection output.".into());
        }
    }
    if !names.is_empty() {
        return Err("A requested Blender inspection PNG is missing.".into());
    }
    let mut result = Vec::with_capacity(ids.len());
    for (id, output) in ids.iter().zip(outputs) {
        let name = inspection_image_name(id);
        if output.component_id != *id
            || output.format != "png"
            || !valid_digest(&output.hash)
            || !same_output_name(&folder.join(&name), &output.path)
        {
            return Err(
                "Blender inspection metadata does not match the exact requested PNG.".into(),
            );
        }
        let file = crate::projects::open_regular_member(folder, Path::new(&name))
            .map_err(|_| "Cannot open the exact Blender inspection PNG.")?;
        let bytes_len = file
            .metadata()
            .map_err(|_| "Cannot inspect Blender PNG size.")?
            .len();
        if !(1..=MAX_INSPECTION_PNG_BYTES).contains(&bytes_len) {
            return Err("A Blender inspection PNG exceeds the 2 MiB limit.".into());
        }
        let mut bytes = Vec::new();
        let (_, sha256) = crate::projects::stream(file, &mut bytes, bytes_len)
            .map_err(|_| "Blender inspection PNG changed while reading.")?;
        if sha256 != output.hash {
            return Err("The Blender inspection PNG failed its SHA-256 check.".into());
        }
        let foreground_pixels = verify_inspection_png(&bytes, id)?;
        result.push((
            InspectionImage {
                component_id: id.clone(),
                sha256,
                bytes: bytes_len,
                width: INSPECTION_DIMENSION,
                height: INSPECTION_DIMENSION,
                foreground_pixels,
            },
            bytes,
        ));
    }
    Ok(result)
}

pub(crate) struct RenderedInspection {
    pub(crate) report_sha256: String,
    pub(crate) images: Vec<(InspectionImage, Vec<u8>)>,
}

pub(crate) fn inspect_shared_model(
    input: File,
    bytes: u64,
    sha256: &str,
    inventory: &Inventory,
    ids: &[String],
) -> R<RenderedInspection> {
    if !inspection_ids_valid(ids) || !inventory.contains_components(ids) {
        return Err("Choose one to eight exact components from this saved inventory.".into());
    }
    render_checked_source(
        input,
        bytes,
        sha256,
        ids,
        |raw: WorkerReport, folder: &Path| {
            let report: Report = serde_json::from_slice(&raw.bytes)
                .map_err(|_| "Invalid Blender inspection report.")?;
            if report.schema_version != 1
                || report.mode != "inspect"
                || !report.ok
                || report.autoexec != "disabled"
                || report.source_hash != sha256
                || !inventory.same_components(&report.components)
            {
                return Err(
                    "Blender inspected different component evidence from the saved inventory."
                        .into(),
                );
            }
            Ok(RenderedInspection {
                report_sha256: raw.sha256,
                images: read_images(folder, report.outputs, ids)?,
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "4879abe68f418ec5d4882cbb";
    const SECOND: &str = "7026512b2b9b851b66d59db8";

    pub(super) fn facts(dim: u32, foreground: bool, corner: bool) -> Vec<u8> {
        let mut img = image::RgbaImage::new(dim, dim);
        if foreground && dim > 24 {
            for x in 8..24 {
                for y in 8..24 {
                    img.put_pixel(x, y, image::Rgba([120, 75, 90, 255]));
                }
            }
        }
        if corner {
            img.put_pixel(0, 0, image::Rgba([120, 75, 90, 255]));
        }
        let mut cursor = io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    #[test]
    fn shared_inspection_png_requires_exact_dimensions_real_foreground_and_transparent_margin() {
        let image = facts(512, true, false);
        assert_eq!(verify_inspection_png(&image, FIRST).unwrap(), 256);
        assert!(
            verify_inspection_png(&facts(512, false, false), SECOND)
                .unwrap_err()
                .contains("not visible from the orthographic view")
        );
        assert!(
            verify_inspection_png(&facts(512, true, true), FIRST)
                .unwrap_err()
                .contains("transparent margin")
        );
        assert!(
            verify_inspection_png(&facts(256, true, false), FIRST)
                .unwrap_err()
                .contains("512")
        );
        let mut corrupt = image.clone();
        corrupt[50] ^= 1;
        assert!(verify_inspection_png(&corrupt, FIRST).is_err());
        let mut extra = image;
        extra.extend_from_slice(b"trailing file");
        assert!(verify_inspection_png(&extra, FIRST).is_err());
    }

    #[test]
    fn shared_inspection_refuses_incomplete_extra_unsafe_or_wrong_order_batches() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let ids = [FIRST.to_owned(), SECOND.to_owned()];
        let png = facts(512, true, false);
        let write = |id: &str, data: &[u8]| {
            fs::write(folder.join(inspection_image_name(id)), data).unwrap()
        };
        let metadata = || {
            ids.iter()
                .map(|id| WorkerImage {
                    component_id: id.clone(),
                    format: "png".into(),
                    hash: format!("{:x}", Sha256::digest(&png)),
                    path: folder
                        .join(inspection_image_name(id))
                        .to_string_lossy()
                        .into_owned(),
                })
                .collect::<Vec<_>>()
        };
        write(FIRST, &png);
        assert!(
            read_images(&folder, metadata(), &ids)
                .unwrap_err()
                .contains("missing")
        );
        write(SECOND, &png);
        assert_eq!(read_images(&folder, metadata(), &ids).unwrap().len(), 2);
        let mut reverse = metadata();
        reverse.reverse();
        assert!(read_images(&folder, reverse, &ids).is_err());
        let mut outside = metadata();
        outside[1].path = folder
            .join("../external.png")
            .to_string_lossy()
            .into_owned();
        assert!(read_images(&folder, outside, &ids).is_err());
        let mut wrong_sha = metadata();
        wrong_sha[1].hash = "1".repeat(64);
        assert!(
            read_images(&folder, wrong_sha, &ids)
                .unwrap_err()
                .contains("SHA-256")
        );
        fs::write(folder.join("other.png"), &png).unwrap();
        assert!(
            read_images(&folder, metadata(), &ids)
                .unwrap_err()
                .contains("extra or unsafe")
        );
        fs::remove_file(folder.join("other.png")).unwrap();
        #[cfg(unix)]
        {
            let second = folder.join(inspection_image_name(SECOND));
            fs::remove_file(&second).unwrap();
            std::os::unix::fs::symlink(folder.join(inspection_image_name(FIRST)), second).unwrap();
            assert!(
                read_images(&folder, metadata(), &ids)
                    .unwrap_err()
                    .contains("extra or unsafe")
            );
        }
        assert!(!inspection_ids_valid(&[ids[0].clone(), ids[0].clone()]));
    }
}
