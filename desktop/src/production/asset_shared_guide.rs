//! Exact whole-source orthographic guide from the guarded legacy Blender worker.
use super::{
    asset_shared_inspection::{MAX_INSPECTION_PNG_BYTES, same_output_name, verify_orthographic_png},
    asset_shared_verify::{WorkerReport, guide_checked_source},
    *,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Report {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: String,
    outputs: Vec<Output>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    format: String,
    path: String,
    hash: String,
}

pub(crate) struct RenderedGuide {
    pub(crate) report_sha256: String,
    pub(crate) png_sha256: String,
    pub(crate) foreground_pixels: u32,
    pub(crate) png: Vec<u8>,
}

fn read_output(report: WorkerReport, folder: &Path, expected_sha: &str) -> R<RenderedGuide> {
    let read: Report = serde_json::from_slice(&report.bytes)
        .map_err(|_| "Invalid Blender guide report.")?;
    const FILE: &str = "guide.png";
    if read.schema_version != 1 || read.mode != "guide" || !read.ok
        || read.autoexec != "disabled" || read.source_hash != expected_sha
        || read.outputs.len() != 1
        || crate::projects::directory(folder).ok().as_deref() != Some(folder)
    {
        return Err("Blender guide report does not match the verified source and mode.".into());
    }
    let one = &read.outputs[0];
    if one.format != "png" || !valid_digest(&one.hash) || !same_output_name(&folder.join(FILE), &one.path) {
        return Err("Blender guide output does not match the expected PNG.".into());
    }
    let mut entries = fs::read_dir(folder).map_err(|_| "Cannot inspect Blender guide output.")?;
    if !entries.next().and_then(std::result::Result::ok).is_some_and(|entry| {
        entry.file_name() == FILE && entry.file_type().is_ok_and(|kind| kind.is_file())
    }) || entries.next().is_some() {
        return Err("Blender returned missing, extra or unsafe guide output.".into());
    }
    let file = crate::projects::open_regular_member(folder, Path::new(FILE))
        .map_err(|_| "Cannot open the exact Blender guide output.")?;
    let len = file.metadata().map_err(|_| "Cannot inspect the Blender guide PNG.")?.len();
    if !(1..=MAX_INSPECTION_PNG_BYTES).contains(&len) {
        return Err("Blender guide PNG exceeds its size limit.".into());
    }
    let mut png = Vec::new();
    let (_, hash) = crate::projects::stream(file, &mut png, len)
        .map_err(|_| "Cannot verify the exact Blender guide PNG.")?;
    if hash != one.hash {
        return Err("Blender guide PNG failed its SHA-256 check.".into());
    }
    let foreground_pixels = verify_orthographic_png(&png, "guide")?;
    Ok(RenderedGuide { report_sha256: report.sha256, png_sha256: hash, foreground_pixels, png })
}

pub(crate) fn render_guide(input: File, bytes: u64, sha: &str) -> R<RenderedGuide> {
    guide_checked_source(input, bytes, sha, |report, folder| read_output(report, folder, sha))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io;

    #[test]
    fn rejects_wrong_guide_source_blank_png_and_extra_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let path = folder.join("guide.png");
        let sha = "a".repeat(64);
        let write = |visible| {
            let rgba = image::RgbaImage::from_fn(512, 512, |x, y| {
                image::Rgba([1, 2, 3, if visible && (10..25).contains(&x) && (15..30).contains(&y) {255} else {0}])
            });
            let mut cursor = io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(rgba).write_to(&mut cursor, image::ImageFormat::Png).unwrap();
            let bytes = cursor.into_inner();
            fs::write(&path, &bytes).unwrap();
            format!("{:x}", Sha256::digest(&bytes))
        };
        let report = |png_sha, source| WorkerReport {
            sha256: "c".repeat(64),
            bytes: serde_json::to_vec(&json!({"schemaVersion":1,"mode":"guide","ok":true,"autoexec":"disabled",
                "sourceHash":source,"outputs":[{"format":"png","path":path,"hash":png_sha}]})).unwrap(),
        };
        let png_sha = write(true);
        assert!(read_output(report(&png_sha, "foreign"), &folder, &sha).is_err());
        let guide = read_output(report(&png_sha, &sha), &folder, &sha).unwrap();
        assert_eq!(guide.foreground_pixels, 225);
        assert_eq!(guide.png_sha256, png_sha);
        assert_eq!(guide.report_sha256, "c".repeat(64));
        assert_eq!(guide.png, fs::read(&path).unwrap());
        fs::write(folder.join("extra.png"), b"extra").unwrap();
        assert!(read_output(report(&png_sha, &sha), &folder, &sha).is_err());
        fs::remove_file(folder.join("extra.png")).unwrap();
        assert!(read_output(report(&write(false), &sha), &folder, &sha).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires stock Blender 5.3 with a headless Workbench renderer"]
    fn scoped_whole_source_guide_real_blender_produces_verified_png() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("orthographic-witness.glb");
        let bytes = crate::asset_studio_jobs::catalog::image_roles::readiness::textured_fixture(false);
        let sha = format!("{:x}", Sha256::digest(&bytes));
        fs::write(&path, &bytes).unwrap();
        let guide = render_guide(File::open(&path).unwrap(), bytes.len() as u64, &sha).unwrap();
        assert!(guide.foreground_pixels >= 32 && guide.foreground_pixels < 512 * 512);
        assert_eq!(guide.png_sha256, format!("{:x}", Sha256::digest(&guide.png)));
        assert_eq!(bytes, fs::read(path).unwrap());
    }
}
