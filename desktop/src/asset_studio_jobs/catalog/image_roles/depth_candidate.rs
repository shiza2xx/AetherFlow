//! One manually imported depth result; the technical check is not human review.
use super::{
    candidate::with_candidate_file,
    depth_request::{self, Preview, Target},
    request, *,
};
use crate::{
    characters::valid_digest,
    production::{MAX_AI_DEPTH_AXIS, MAX_AI_DEPTH_BYTES, decode_ai_depth_png},
};

pub(crate) const STORE: &str = "asset-studio-depth-candidates";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(Vec<Record>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: Uuid,
    target: Target,
    lineage_sha256: String,
    sha256: String,
    name: String,
    bytes: u64,
    width: u32,
    height: u32,
    status: Status,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
}

impl Record {
    fn path(&self, job: &str) -> PathBuf {
        Path::new(STORE)
            .join(job)
            .join(self.target.item_id.to_string())
            .join(self.target.role.replace(':', "-"))
            .join(format!("{}.png", self.sha256))
    }

    fn valid(&self) -> bool {
        !self.id.is_nil()
            && !self.target.item_id.is_nil()
            && matches!(self.target.role.as_str(), "depth:front" | "depth:side")
            && valid_digest(&self.lineage_sha256)
            && valid_digest(&self.sha256)
            && valid_text(&self.name, 160, false)
            && (45..=MAX_AI_DEPTH_BYTES).contains(&self.bytes)
            && (1..=MAX_AI_DEPTH_AXIS).contains(&self.width)
            && (1..=MAX_AI_DEPTH_AXIS).contains(&self.height)
    }

    fn verify(&self, root: &Path, path: &Path) -> R<()> {
        let file = projects::open_regular_member(root, path)?;
        if projects::stream(file, std::io::sink(), self.bytes)?.1 != self.sha256 {
            return Err("The stored depth candidate failed its SHA-256 check.".into());
        }
        Ok(())
    }
}

impl Records {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        self.0.iter().all(|r| {
            r.valid() && ids.insert(r.id) && keys.insert((&r.target, &r.lineage_sha256, &r.sha256))
        })
    }

    pub(crate) fn backup_files(&self, root: &Path, job: &str) -> R<Vec<(PathBuf, String)>> {
        let mut files = std::collections::BTreeMap::new();
        for r in &self.0 {
            let path = r.path(job);
            if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(path.clone()) {
                r.verify(root, &path)?;
                slot.insert(r.sha256.clone());
            }
        }
        Ok(files.into_iter().collect())
    }

    pub(super) fn summary(&self, target: &Target, lineage: &str) -> (usize, Option<String>, usize) {
        let (mut current, mut last, mut earlier) = (0, None, 0);
        for r in self.0.iter().filter(|r| &r.target == target) {
            if r.lineage_sha256 == lineage {
                current += 1;
                last = Some(r.name.clone());
            } else {
                earlier += 1;
            }
        }
        (current, last, earlier)
    }
}

fn snapshot(path: &Path, shown: &Preview) -> R<(Record, Vec<u8>)> {
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("png"))
    {
        return Err("Choose one local PNG depth map.".into());
    }
    #[cfg(windows)]
    if path.to_string_lossy().starts_with(r"\\") {
        return Err("Choose a depth map on a local drive.".into());
    }
    let metadata = || -> R<fs::Metadata> {
        let m = fs::symlink_metadata(path).map_err(|_| "Cannot inspect the selected depth map.")?;
        if !m.is_file()
            || m.file_type().is_symlink()
            || !(45..=MAX_AI_DEPTH_BYTES).contains(&m.len())
        {
            return Err("Choose a regular complete PNG depth map up to 8 MiB.".into());
        }
        Ok(m)
    };
    let before = metadata()?;
    let file = fs::File::open(path).map_err(|_| "Cannot open the selected depth map.")?;
    let opened = file
        .metadata()
        .map_err(|_| "Cannot inspect the opened depth map.")?;
    if !crate::viewer_inspect::same_object(&before, &opened) {
        return Err("The selected depth map changed before import.".into());
    }
    let mut bytes = Vec::new();
    let (size, sha256) = projects::stream(file, &mut bytes, opened.len())?;
    let dimensions = decode_ai_depth_png(&bytes)?.dimensions();
    if !crate::viewer_inspect::same_object(&before, &metadata()?) {
        return Err("The selected depth map changed during import.".into());
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let record = Record {
        id: Uuid::new_v4(),
        target: shown.target.clone(),
        lineage_sha256: shown.candidate_lineage.clone(),
        sha256,
        name,
        bytes: size,
        width: dimensions.0,
        height: dimensions.1,
        status: Status::Pending,
    };
    if !record.valid() {
        return Err("Invalid depth candidate details.".into());
    }
    Ok((record, bytes))
}

pub(crate) fn import(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    path: &Path,
) -> R<(Draft, Preview, bool)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let verify_context = |draft: &Draft| -> R<Preview> {
        check_project(root, project)?;
        let checked = depth_request::render(root, project, draft, shown.target.clone())?;
        if &checked != shown || !Book::load(root)?.drafts.contains(expected) {
            return Err(
                "This depth card or its inputs changed. Reopen it before importing.".into(),
            );
        }
        Ok(checked)
    };
    verify_context(draft)?;
    let (record, bytes) = snapshot(path, shown)?;
    verify_context(draft)?;
    if let Some(prior) = draft.depth_candidates.0.iter().find(|r| {
        r.target == record.target
            && r.lineage_sha256 == record.lineage_sha256
            && r.sha256 == record.sha256
    }) {
        prior.verify(root, &prior.path(&draft.id))?;
        return Ok((draft.clone(), shown.clone(), false));
    }
    let path = record.path(&draft.id);
    with_candidate_file(root, &path, &bytes, || {
        let draft = scope.draft_mut();
        record.verify(root, &path)?;
        let mut preview = verify_context(draft)?;
        draft.depth_candidates.0.push(record);
        (
            preview.pending_count,
            preview.pending_name,
            preview.earlier_pending_count,
        ) = draft
            .depth_candidates
            .summary(&preview.target, &preview.candidate_lineage);
        let saved = draft.clone();
        scope.save(root, project)?;
        Ok((saved, preview, true))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

    fn encoded(image: &RgbaImage) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image.clone())
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn exact_electron_depth_contract_checks_border_alpha_and_tint_at_full_resolution() {
        let mut fixture = RgbaImage::from_pixel(64, 64, Rgba([0, 1, 0, 255]));
        assert!(
            decode_ai_depth_png(&encoded(&fixture))
                .unwrap_err()
                .contains("empty")
        );
        for x in 8..56 {
            for y in 8..56 {
                fixture.put_pixel(x, y, Rgba([34, 36, 36, 255]));
            }
        }
        fixture.put_pixel(0, 0, Rgba([8, 8, 8, 250]));
        assert!(decode_ai_depth_png(&encoded(&fixture)).is_ok());
        for (x, y, pixel, reason) in [
            (0, 5, [9, 9, 9, 255], "near-black"),
            (30, 30, [34, 34, 34, 249], "opaque"),
            (30, 30, [17, 34, 18, 255], "tolerance"),
            (30, 30, [33, 36, 36, 255], "tolerance"),
        ] {
            let mut bad = fixture.clone();
            bad.put_pixel(x, y, Rgba(pixel));
            assert!(
                decode_ai_depth_png(&encoded(&bad))
                    .unwrap_err()
                    .contains(reason)
            );
        }
        let mut bytes = encoded(&fixture);
        bytes.truncate(bytes.len() - 12);
        assert!(decode_ai_depth_png(&bytes).is_err());
        let mut bytes = encoded(&fixture);
        bytes[16..20].copy_from_slice(&4097u32.to_be_bytes());
        assert!(decode_ai_depth_png(&bytes).unwrap_err().contains("4096"));
    }
}
