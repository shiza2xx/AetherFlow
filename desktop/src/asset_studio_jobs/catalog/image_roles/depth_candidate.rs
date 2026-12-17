//! Manual depth candidates and explicit, scoped visual review.
use super::{
    candidate::with_candidate_file,
    depth_request::{self, Preview, Target},
    request, review_queue as queue, *,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
    #[serde(default, skip_serializing_if = "is_inactive")]
    active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
    Accepted,
    Rejected,
}

fn is_inactive(value: &bool) -> bool {
    !value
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
    sha256: String,
}

pub(crate) struct Image {
    pub key: Key,
    pub name: String,
    pub dimensions: (u32, u32),
    pub thumbnail: image::RgbaImage,
}

pub(crate) struct Card {
    pub color: image::RgbaImage,
    pub pending: Option<Result<Image, String>>,
    pub accepted: Option<Result<Image, String>>,
    pub rejected: usize,
    pub superseded: usize,
    pub stale: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SheetDepth {
    pub id: Uuid,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub(super) path: PathBuf,
    pub(super) bytes: u64,
}

impl SheetDepth {
    pub(super) fn pixels(&self, root: &Path) -> R<image::RgbaImage> {
        verified_pixels(
            root,
            &self.path,
            self.bytes,
            &self.sha256,
            (self.width, self.height),
        )
    }
}

fn verify_hash(root: &Path, path: &Path, bytes: u64, hash: &str) -> R<()> {
    let file = projects::open_regular_member(root, path)?;
    if projects::stream(file, std::io::sink(), bytes)?.1 != hash {
        return Err("The stored depth candidate failed its SHA-256 check.".into());
    }
    Ok(())
}

fn verified_pixels(
    root: &Path,
    path: &Path,
    len: u64,
    sha: &str,
    dimensions: (u32, u32),
) -> R<image::RgbaImage> {
    let mut bytes = Vec::new();
    let file = projects::open_regular_member(root, path)?;
    if projects::stream(file, &mut bytes, len)?.1 != sha {
        return Err("The stored depth candidate failed its SHA-256 check.".into());
    }
    let pixels = decode_ai_depth_png(&bytes)?;
    if pixels.dimensions() != dimensions {
        return Err("The stored depth candidate dimensions changed.".into());
    }
    Ok(pixels)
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
            sha256: self.sha256.clone(),
        }
    }

    fn image(&self, root: &Path, job: &str) -> R<Image> {
        let dimensions = (self.width, self.height);
        let pixels = verified_pixels(root, &self.path(job), self.bytes, &self.sha256, dimensions)?;
        let thumbnail = if dimensions.0 > 512 || dimensions.1 > 512 {
            image::DynamicImage::ImageRgba8(pixels)
                .thumbnail(512, 512)
                .into_rgba8()
        } else {
            pixels
        };
        Ok(Image {
            key: self.key(),
            name: self.name.clone(),
            dimensions,
            thumbnail,
        })
    }

    fn verify(&self, root: &Path, path: &Path) -> R<()> {
        verify_hash(root, path, self.bytes, &self.sha256)
    }
}

impl Records {
    pub(super) fn queue_pending(&self) -> Vec<queue::Pending> {
        self.0
            .iter()
            .filter(|r| r.status == Status::Pending)
            .map(|r| queue::Pending {
                key: queue::Key {
                    item: r.target.item_id,
                    role: r.target.role.clone(),
                    id: r.id,
                    sha256: r.sha256.clone(),
                    lineage: r.lineage_sha256.clone(),
                },
                name: r.name.clone(),
                dimensions: (r.width, r.height),
            })
            .collect()
    }

    pub(super) fn queue_index(&self, shown: &Preview, key: &queue::Key) -> R<(usize, usize)> {
        if key.item != shown.target.item_id
            || key.role != shown.target.role
            || key.lineage != shown.candidate_lineage
        {
            return Err(queue::CHANGED.into());
        }
        let mut selected = None;
        let mut count = 0;
        for (i, r) in self.0.iter().enumerate().filter(|(_, r)| {
            r.target == shown.target
                && r.status == Status::Pending
                && r.lineage_sha256 == key.lineage
        }) {
            count += 1;
            if r.id == key.id && r.sha256 == key.sha256 {
                selected = Some(i);
            }
        }
        Ok((selected.ok_or(queue::CHANGED)?, count))
    }

    pub(super) fn queue_visual(&self, root: &Path, job: &str, i: usize) -> R<queue::Visual> {
        self.0.get(i).ok_or(queue::CHANGED)?.queue_visual(root, job)
    }

    pub(super) fn queue_comparison(
        &self,
        root: &Path,
        job: &str,
        shown: &Preview,
    ) -> R<Option<queue::Visual>> {
        self.0
            .iter()
            .find(|r| {
                r.target == shown.target
                    && r.active
                    && r.status == Status::Accepted
                    && r.lineage_sha256 == shown.candidate_lineage
            })
            .map(|r| r.queue_visual(root, job))
            .transpose()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        let mut active = HashSet::new();
        self.0.iter().all(|r| {
            r.valid()
                && ids.insert(r.id)
                && keys.insert((&r.target, &r.lineage_sha256, &r.sha256))
                && (!r.active || active.insert(&r.target))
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
        for r in self
            .0
            .iter()
            .filter(|r| &r.target == target && r.status == Status::Pending)
        {
            if r.lineage_sha256 == lineage {
                current += 1;
                last = Some(r.name.clone());
            } else {
                earlier += 1;
            }
        }
        (current, last, earlier)
    }

    pub(super) fn checked_accepted(
        &self,
        root: &Path,
        job: &str,
        target: &Target,
        lineage: &str,
    ) -> R<SheetDepth> {
        let r = self
            .0
            .iter()
            .find(|r| {
                &r.target == target
                    && r.lineage_sha256 == lineage
                    && r.active
                    && r.status == Status::Accepted
            })
            .ok_or("Accept the current depth for its exact paired color view.")?;
        let path = r.path(job);
        r.verify(root, &path)?;
        Ok(SheetDepth {
            id: r.id,
            sha256: r.sha256.clone(),
            width: r.width,
            height: r.height,
            path,
            bytes: r.bytes,
        })
    }

    pub(super) fn readiness(
        &self,
        root: &Path,
        job: &str,
        target: &Target,
        lineage: &str,
    ) -> readiness::State {
        use readiness::{Accepted, Pending, State};
        let rows = || self.0.iter().filter(|r| &r.target == target);
        let current = |r: &Record| r.lineage_sha256 == lineage;
        let accepted = match rows().find(|r| current(r) && r.active && r.status == Status::Accepted)
        {
            Some(r) if r.image(root, job).is_ok() => Accepted::Current,
            Some(_) => Accepted::Unverified,
            None if rows()
                .any(|r| !current(r) && matches!(r.status, Status::Accepted | Status::Pending)) =>
            {
                Accepted::Earlier
            }
            None => Accepted::Missing,
        };
        let pending = match rows()
            .rev()
            .find(|r| current(r) && r.status == Status::Pending)
        {
            Some(r) if r.image(root, job).is_ok() => Pending::Review,
            Some(_) => Pending::Unverified,
            None => Pending::None,
        };
        State {
            accepted,
            pending,
            waiting_for_color: false,
        }
    }

    /// A new accepted color retires just its paired depth, not the history.
    /// Importing a pending color or requesting changes does not call this.
    pub(super) fn invalidate_color_view(&mut self, item_id: Uuid, color_role: &str) {
        let depth = match color_role {
            "image:front" => "depth:front",
            "image:side" => "depth:side",
            _ => return,
        };
        for r in self
            .0
            .iter_mut()
            .filter(|r| r.target.item_id == item_id && r.target.role == depth)
        {
            r.active = false;
        }
    }

    fn pending_index(&self, preview: &Preview) -> Option<usize> {
        self.0.iter().rposition(|r| {
            r.target == preview.target
                && r.lineage_sha256 == preview.candidate_lineage
                && r.status == Status::Pending
        })
    }

    fn card(&self, root: &Path, job: &str, preview: &Preview) -> R<Card> {
        let mut out = Card {
            color: preview.color.verified_thumbnail(root)?,
            pending: self
                .pending_index(preview)
                .map(|i| self.0[i].image(root, job)),
            accepted: None,
            rejected: 0,
            superseded: 0,
            stale: 0,
        };
        for r in self.0.iter().filter(|r| r.target == preview.target) {
            if r.lineage_sha256 != preview.candidate_lineage {
                out.stale += 1;
            } else {
                match r.status {
                    Status::Accepted if r.active => out.accepted = Some(r.image(root, job)),
                    Status::Accepted => out.superseded += 1,
                    Status::Rejected => out.rejected += 1,
                    Status::Pending => (),
                }
            }
        }
        Ok(out)
    }
}

impl Record {
    fn queue_visual(&self, root: &Path, job: &str) -> R<queue::Visual> {
        let image = self
            .image(root, job)
            .map_err(|_| "The exact saved depth image could not be verified. Restore its original to review it.")?;
        Ok(queue::Visual {
            id: self.id,
            name: image.name,
            dimensions: image.dimensions,
            pixels: image.thumbnail,
        })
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
        review: None,
        active: false,
    };
    if !record.valid() {
        return Err("Invalid depth candidate details.".into());
    }
    Ok((record, bytes))
}

// Batch preparation shares the actual importer decoder but never writes files.
pub(super) struct BatchImage {
    record: Record,
    original: Option<Vec<u8>>,
}

impl BatchImage {
    pub(super) fn prepare(draft: &Draft, shown: &Preview, path: &Path, expected: &str) -> R<Self> {
        let (record, original) = snapshot(path, shown)?;
        if record.sha256 != expected {
            return Err("The selected inbox image SHA-256 does not match.".into());
        }
        let duplicate = draft.depth_candidates.0.iter().find(|r| {
            r.target == record.target && r.lineage_sha256 == record.lineage_sha256
                && r.sha256 == record.sha256
        });
        Ok(match duplicate {
            Some(prior) => Self { record: prior.clone(), original: None },
            None => Self { record, original: Some(original) },
        })
    }

    pub(super) fn path(&self, job: &str) -> PathBuf {
        self.record.path(job)
    }

    pub(super) fn original(&self) -> Option<&[u8]> {
        self.original.as_deref()
    }

    pub(super) fn verify(&self, root: &Path, job: &str) -> R<()> {
        self.record.verify(root, &self.path(job))
    }

    pub(super) fn append_pending(&self, draft: &mut Draft) {
        if self.original.is_some() {
            draft.depth_candidates.0.push(self.record.clone());
        }
    }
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

pub(crate) fn open_review(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
) -> R<Card> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let checked = depth_request::render(root, project, draft, shown.target.clone())?;
    if &checked != shown {
        return Err("This depth card changed. Reopen it before reviewing.".into());
    }
    let card = draft.depth_candidates.card(root, &draft.id, &checked)?;
    check_project(root, project)?;
    Ok(card)
}

pub(crate) fn review_pending(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    key: &Key,
    decision: Decision,
) -> R<(Draft, Preview, Card)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let reopen = "The shown pending depth map or its inputs changed. Reopen the review.";
    let mut checked = depth_request::render(root, project, draft, shown.target.clone())?;
    if &checked != shown {
        return Err(reopen.into());
    }
    let i = draft
        .depth_candidates
        .pending_index(&checked)
        .ok_or(reopen)?;
    let record = &draft.depth_candidates.0[i];
    if &record.key() != key {
        return Err(reopen.into());
    }
    record.image(root, &draft.id)?;
    if !Book::load(root)?.drafts.contains(expected)
        || depth_request::render(root, project, draft, shown.target.clone())? != checked
    {
        return Err(reopen.into());
    }
    record.verify(root, &record.path(&draft.id))?;
    apply_review(draft, i, decision)?;
    (
        checked.pending_count,
        checked.pending_name,
        checked.earlier_pending_count,
    ) = draft
        .depth_candidates
        .summary(&checked.target, &checked.candidate_lineage);
    let card = draft.depth_candidates.card(root, &draft.id, &checked)?;
    if matches!(decision, Decision::Accept)
        && card
            .accepted
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|r| &r.key)
            != Some(key)
    {
        return Err(
            "The accepted depth file became unavailable before saving the decision.".into(),
        );
    }
    let saved = draft.clone();
    scope.save(root, project)?;
    Ok((saved, checked, card))
}

/// The metadata transition is the same for an ordinary depth card and the
/// queue; only the checked candidate selection contract differs.
pub(super) fn apply_review(draft: &mut Draft, i: usize, decision: Decision) -> R<()> {
    let records = &mut draft.depth_candidates.0;
    let target = records
        .get(i)
        .filter(|r| r.status == Status::Pending)
        .ok_or(queue::CHANGED)?
        .target
        .clone();
    let reviewed_at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .filter(|t| *t > 0)
        .ok_or("Cannot timestamp this review.")?;
    match decision {
        Decision::Accept => {
            for r in records.iter_mut().filter(|r| r.target == target) {
                r.active = false;
            }
            records[i].status = Status::Accepted;
            records[i].active = true;
        }
        Decision::Reject => records[i].status = Status::Rejected,
    }
    records[i].review = Some(HumanReview {
        reviewed_at_unix_ms,
        reviewed_by: Reviewer::Human,
    });
    Ok(())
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
