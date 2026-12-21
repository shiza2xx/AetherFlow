//! Manual color outputs and explicit human decisions, not generation receipts.
use super::module_unique::{CopyFile, Edge, Evidence, ImagePair, Inheritance, Pair};
use super::{
    request::{self, Preview, Target},
    review_queue as queue, *,
};
use image::ImageDecoder;
use std::{collections::BTreeMap, io::Cursor};

pub(crate) const STORE: &str = "asset-studio-color-candidates";
pub(crate) mod normalize_candidate;

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_AXIS: u32 = 8192;
const MAX_AREA: u64 = 16_000_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(Vec<Record>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: Uuid,
    target: Target,
    sha256: String,
    context_sha256: String,
    name: String,
    format: Format,
    width: u32,
    height: u32,
    bytes: u64,
    status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<HumanReview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inherited_from: Option<Inheritance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crop: Option<CropProof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    normalization: Option<normalize_candidate::Proof>,
    #[serde(default, skip_serializing_if = "inactive")]
    active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CropRect { x: u32, y: u32, width: u32, height: u32 }

impl CropRect {
    fn within(&self, width: u32, height: u32) -> bool {
        within_dimensions(self.width, self.height)
            && self.x.checked_add(self.width).is_some_and(|right| right <= width)
            && self.y.checked_add(self.height).is_some_and(|bottom| bottom <= height)
            && (self.x != 0 || self.y != 0 || self.width != width || self.height != height)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CropProof {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_candidate_id: Option<Uuid>,
    source_sha256: String,
    rect: CropRect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_view: Option<CropSourceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job_original_size: Option<[u32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CropSourceView {
    role: String,
    color_context_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CropRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: String,
    item_id: Uuid,
    role: String,
    source_artifact_id: String,
    expected_source_sha256: String,
    #[serde(default)]
    source_kind: Option<String>,
    #[serde(default)]
    source_role: Option<String>,
    rect: CropRect,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reviewer {
    Human,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    id: Uuid,
    sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Png,
    Jpeg,
    Webp,
}

impl Format {
    fn from_path(path: &Path) -> R<Self> {
        match path
            .extension()
            .and_then(|v| v.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => Ok(Self::Png),
            Some("jpg" | "jpeg") => Ok(Self::Jpeg),
            Some("webp") => Ok(Self::Webp),
            _ => Err("Choose exactly one PNG, JPEG or WebP image.".into()),
        }
    }
    fn image(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::Webp => image::ImageFormat::WebP,
        }
    }
    fn suffix(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }
}

pub(crate) struct Card {
    pub count: usize,
    pub stale: usize,
    pub latest: Option<Present>,
    pub issue: Option<String>,
    pub accepted: Option<Present>,
    pub accepted_issue: Option<String>,
    pub rejected: usize,
}

pub(crate) struct Present {
    pub key: Key,
    pub name: String,
    pub dimensions: (u32, u32),
    pub pixels: image::RgbaImage,
    pub inherited: bool,
}

pub(crate) struct Import {
    pub draft: Draft,
    pub card: Card,
    pub added: bool,
}

impl Key {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AcceptedColor {
    pub id: Uuid,
    pub sha256: String,
    pub context_sha256: String,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
}

impl AcceptedColor {
    pub(super) fn verify_original_bytes(&self, root: &Path) -> R<fs::Metadata> {
        let path = self
            .path
            .strip_prefix(root)
            .map_err(|_| "Invalid accepted color path.")?;
        let file = projects::open_regular_member(root, path)
            .map_err(|_| "Cannot read the accepted color file.")?;
        let checked = file
            .metadata()
            .map_err(|_| "Cannot inspect the accepted color file.")?;
        if checked.len() != self.bytes
            || projects::stream(file, std::io::sink(), self.bytes)
                .map_err(|_| "Cannot verify the accepted color file.")?
                .1
                != self.sha256
        {
            return Err("The accepted color failed its SHA-256 or size check.".into());
        }
        Ok(checked)
    }
    pub(super) fn verified_thumbnail(&self, root: &Path) -> R<image::RgbaImage> {
        Ok(self.verified_pixels(root)?.thumbnail(768, 768).to_rgba8())
    }

    pub(super) fn verified_pixels(&self, root: &Path) -> R<image::DynamicImage> {
        let path = self
            .path
            .strip_prefix(root)
            .map_err(|_| "Invalid accepted color path.")?;
        let mut bytes = Vec::new();
        let file = projects::open_regular_member(root, path)?;
        if projects::stream(file, &mut bytes, self.bytes)?.1 != self.sha256 {
            return Err("The paired accepted color failed its SHA-256 check.".into());
        }
        let (dimensions, pixels) = decode_original(&bytes, Format::from_path(path)?)?;
        if dimensions != (self.width, self.height) {
            return Err("The paired accepted color changed dimensions.".into());
        }
        Ok(pixels)
    }
}

fn within_dimensions(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_AXIS
        && height <= MAX_AXIS
        && u64::from(width) * u64::from(height) <= MAX_AREA
}

impl Record {
    fn accepted_color(&self, root: &Path, job: &str) -> AcceptedColor {
        AcceptedColor {
            id: self.id,
            sha256: self.sha256.clone(),
            context_sha256: self.context_sha256.clone(),
            name: self.name.clone(),
            path: root.join(self.path(job)),
            bytes: self.bytes,
            width: self.width,
            height: self.height,
        }
    }
    fn path(&self, job: &str) -> PathBuf {
        Path::new(STORE)
            .join(job)
            .join(self.target.item_id.to_string())
            .join(self.target.role.replace(':', "-"))
            .join(format!("{}.{}", self.sha256, self.format.suffix()))
    }

    fn valid(&self) -> bool {
        !self.id.is_nil()
            && !self.target.item_id.is_nil()
            && matches!(
                self.target.role.as_str(),
                "image:front"
                    | "image:side"
                    | "foliage:front"
                    | "foliage:back"
                    | "foliage:side"
                    | "foliage:top"
            )
            && crate::characters::valid_digest(&self.sha256)
            && crate::characters::valid_digest(&self.context_sha256)
            && valid_text(&self.name, 160, false)
            && self.bytes > 0
            && self.bytes <= MAX_BYTES
            && within_dimensions(self.width, self.height)
            && match self.status {
                Status::Pending => {
                    self.review.is_none() && self.inherited_from.is_none() && !self.active
                }
                Status::Accepted => match (&self.review, &self.inherited_from) {
                    (Some(r), None) => r.reviewed_at_unix_ms > 0,
                    (None, Some(origin)) => {
                        !origin.operation_id.is_nil()
                            && !origin.source_candidate_id.is_nil()
                            && origin.source_candidate_id != self.id
                    }
                    _ => false,
                },
                Status::Rejected => {
                    !self.active
                        && self.inherited_from.is_none()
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

    fn present(&self, pixels: image::RgbaImage) -> Present {
        Present {
            key: self.key(),
            name: self.name.clone(),
            dimensions: (self.width, self.height),
            pixels,
            inherited: self.inherited_from.is_some(),
        }
    }

    fn evidence(&self) -> Evidence {
        Evidence {
            candidate_id: self.id,
            lineage_sha256: self.context_sha256.clone(),
            sha256: self.sha256.clone(),
            bytes: self.bytes,
        }
    }

    fn checked_file(&self, root: &Path, job: &str) -> R<fs::File> {
        let file = projects::open_regular_member(root, &self.path(job))?;
        let size = file
            .metadata()
            .map_err(|_| "Cannot inspect the candidate file.")?
            .len();
        if size != self.bytes {
            return Err("Saved candidate size does not match the imported file.".into());
        }
        Ok(file)
    }

    fn read_preview(&self, root: &Path, job: &str) -> R<image::RgbaImage> {
        let mut bytes = Vec::new();
        let (_, actual) = projects::stream(self.checked_file(root, job)?, &mut bytes, self.bytes)?;
        if actual != self.sha256 {
            return Err("Saved candidate failed its SHA-256 check.".into());
        }
        let (dimensions, pixels) = decode(&bytes, self.format)?;
        if dimensions != (self.width, self.height) {
            return Err("Saved candidate dimensions do not match the imported file.".into());
        }
        Ok(pixels)
    }
}

impl Records {
    pub(in crate::asset_studio_jobs::catalog) fn valid_inherited(
        &self,
        mut declared: BTreeMap<Uuid, (&str, Edge<'_>)>,
    ) -> bool {
        if declared.is_empty() {
            return self.0.iter().all(|r| r.inherited_from.is_none());
        }
        let mut reviewed = BTreeMap::<Uuid, &Record>::new();
        self.0.iter().all(|row| {
            if let Some(link) = &row.inherited_from {
                let Some((role, edge)) = declared.remove(&row.id) else {
                    return false;
                };
                let Some(base) = reviewed.get(&link.source_candidate_id) else {
                    return false;
                };
                row.status == Status::Accepted
                    && row.review.is_none()
                    && row.target.item_id == edge.copy_item
                    && base.target.item_id == edge.source_item
                    && row.target.role == role
                    && base.target.role == role
                    && row.format == base.format
                    && row.width == base.width
                    && row.height == base.height
                    && row.name == base.name
                    && *link == edge.link()
                    && row.evidence() == edge.pair.copy
                    && base.evidence() == edge.pair.original
            } else {
                if row.status == Status::Accepted && row.review.is_some() {
                    reviewed.insert(row.id, row);
                }
                true
            }
        }) && declared.is_empty()
    }

    /// This creates metadata only. The caller must stage and prove the original
    /// bytes before any new row is visible in the atomic Book save.
    pub(super) fn inherit_one_color(
        &mut self,
        job: &str,
        old: &Preview,
        new: &Preview,
        operation: Uuid,
    ) -> R<(ImagePair, CopyFile)> {
        if old.target.role != new.target.role
            || old.target.item_id == new.target.item_id
            || !matches!(old.target.role.as_str(), "image:front" | "image:side")
            || old.color_context_sha256 == new.color_context_sha256
            || self.0.iter().any(|r| r.target == new.target)
        {
            return Err("The copied color target is not the exact fresh Module view.".into());
        }
        if self.0.iter().any(|r| {
            r.target == old.target
                && r.status == Status::Pending
                && r.context_sha256 == old.color_context_sha256
        }) {
            return Err("Review the source Module's pending color view before copying it.".into());
        }
        let source = self
            .queue_current_accepted(old)
            .filter(|record| record.review.is_some() && record.inherited_from.is_none())
            .ok_or("Only a current, independently accepted original color view can be copied.")?;
        let old_id = source.id;
        let mut copied = source.clone();
        copied.id = Uuid::new_v4();
        if self.0.iter().any(|r| r.id == copied.id) {
            return Err("Cannot reserve a fresh Module color identity.".into());
        }
        copied.target = new.target.clone();
        copied.context_sha256 = new.color_context_sha256.clone();
        copied.review = None;
        // The Module copy links its original accepted row separately.
        copied.crop = None;
        copied.normalization = None;
        copied.inherited_from = Some(Inheritance {
            operation_id: operation,
            source_candidate_id: old_id,
        });
        let file = CopyFile {
            from: source.path(job),
            to: copied.path(job),
            bytes: source.bytes,
            sha256: source.sha256.clone(),
        };
        let proof = ImagePair {
            role: copied.target.role.clone(),
            media: Pair {
                original: source.evidence(),
                copy: copied.evidence(),
            },
        };
        self.0.push(copied);
        Ok((proof, file))
    }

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
                    lineage: r.context_sha256.clone(),
                },
                name: r.name.clone(),
                dimensions: (r.width, r.height),
            })
            .collect()
    }

    fn queue_current_accepted(&self, shown: &Preview) -> Option<&Record> {
        self.0.iter().find(|r| {
            r.target == shown.target
                && r.active
                && r.status == Status::Accepted
                && r.context_sha256 == shown.color_context_sha256
        })
    }

    // Metadata only; a Depth preview or decision must still verify the bytes
    // of this exact accepted color, never use it in place of its original.
    pub(super) fn queue_accepted_pin(
        &self,
        root: &Path,
        job: &str,
        shown: &Preview,
    ) -> Option<AcceptedColor> {
        self.queue_current_accepted(shown)
            .map(|r| r.accepted_color(root, job))
    }

    pub(super) fn queue_index(&self, shown: &Preview, key: &queue::Key) -> R<(usize, usize)> {
        if key.item != shown.target.item_id
            || key.role != shown.target.role
            || key.lineage != shown.color_context_sha256
        {
            return Err(queue::CHANGED.into());
        }
        let mut selected = None;
        let mut count = 0;
        for (i, r) in self.0.iter().enumerate().filter(|(_, r)| {
            r.target == shown.target
                && r.status == Status::Pending
                && r.context_sha256 == key.lineage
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
        self.queue_current_accepted(shown)
            .map(|r| r.queue_visual(root, job))
            .transpose()
    }

    pub(super) fn settled_foliage_color(
        &self,
        root: &Path,
        job: &str,
        preview: &Preview,
    ) -> R<AcceptedColor> {
        let rows = || {
            self.0.iter().filter(|r| {
                r.target == preview.target && r.context_sha256 == preview.color_context_sha256
            })
        };
        if rows().any(|r| r.status == Status::Pending) {
            return Err("Review the pending replacement view first.".into());
        }
        rows()
            .find(|r| r.status == Status::Accepted && r.active)
            .map(|r| r.accepted_color(root, job))
            .ok_or_else(|| "Accept the exact current original view first.".into())
    }

    pub(super) fn owns_foliage_color(
        &self,
        target: &Target,
        pin: &super::foliage::ViewPin,
    ) -> bool {
        self.0.iter().any(|r| {
            r.status == Status::Accepted
                && r.target == *target
                && r.id == pin.candidate_id
                && r.sha256 == pin.sha256
                && r.context_sha256 == pin.context_sha256
                && r.bytes == pin.bytes
                && r.width == pin.width
                && r.height == pin.height
        })
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        let mut images = HashSet::new();
        let mut active = HashSet::new();
        let mut earlier = BTreeMap::<Uuid, &Record>::new();
        self.0.iter().all(|r| {
            if let Some(proof) = &r.crop {
                let valid_source = match (proof.source_candidate_id, proof.job_original_size) {
                    (Some(id), None) => earlier.get(&id).is_some_and(|source| {
                        let same_item_and_view = match &proof.source_view {
                            Some(view) => source.target.item_id == r.target.item_id
                                && view.role != r.target.role
                                && source.target.role == view.role
                                && source.context_sha256 == view.color_context_sha256,
                            None => source.target == r.target
                                && source.context_sha256 == r.context_sha256,
                        };
                        source.status == Status::Accepted && same_item_and_view
                            && source.sha256 == proof.source_sha256
                            && proof.rect.within(source.width, source.height)
                    }),
                    (None, Some([width, height])) => proof.source_view.is_none()
                        && crate::characters::valid_digest(&proof.source_sha256)
                        && within_dimensions(width, height)
                        && proof.rect.within(width, height),
                    _ => false,
                };
                if r.format != Format::Png || r.inherited_from.is_some()
                    || proof.rect.width != r.width || proof.rect.height != r.height || !valid_source
                {
                    return false;
                }
            }
            if let Some(proof) = &r.normalization {
                let Some(source) = earlier.get(&proof.source_candidate_id) else { return false; };
                if !proof.matches(r, source) {
                    return false;
                }
            }
            earlier.insert(r.id, r);
            r.valid()
                && (!r.active || active.insert(&r.target))
                && ids.insert(r.id)
                && images.insert((&r.target, &r.context_sha256, &r.sha256))
        })
    }

    pub(crate) fn job_original_proofs_match(&self, source_sha256: Option<&str>) -> bool {
        self.0.iter().all(|row| row.crop.as_ref().is_none_or(|proof| {
            proof.job_original_size.is_none()
                || source_sha256 == Some(proof.source_sha256.as_str())
        }))
    }

    pub(crate) fn backup_files(&self, root: &Path, job: &str) -> R<Vec<(PathBuf, String)>> {
        let mut files = BTreeMap::new();
        for r in &self.0 {
            let path = r.path(job);
            if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(path) {
                let (_, actual) =
                    projects::stream(r.checked_file(root, job)?, std::io::sink(), r.bytes)?;
                if actual != r.sha256 {
                    return Err("Saved candidate failed its SHA-256 check.".into());
                }
                slot.insert(r.sha256.clone());
            }
        }
        Ok(files.into_iter().collect())
    }

    pub(super) fn checked_accepted(
        &self,
        root: &Path,
        job: &str,
        preview: &Preview,
    ) -> R<AcceptedColor> {
        let target_rows = || self.0.iter().filter(|r| r.target == preview.target);
        let role = &preview.target.role;
        let Some(record) = target_rows().find(|r| r.active && r.status == Status::Accepted) else {
            return Err(
                if target_rows().any(|r| {
                    r.status == Status::Pending && r.context_sha256 == preview.color_context_sha256
                }) {
                    format!("The paired {role} is pending. Accept its color image first.")
                } else {
                    format!("No accepted color image for {role}. Accept that exact view first.")
                },
            );
        };
        if record.context_sha256 != preview.color_context_sha256 {
            return Err(format!(
                "The accepted {role} uses earlier inputs. Accept a color image for the current inputs."
            ));
        }
        Self::verify_accepted(root, job, record)
            .map_err(|why| format!("The accepted {role} could not be verified: {why}"))
    }

    // Missing or earlier decisions are not errors for an optional handoff
    // role. A current human-accepted record whose bytes are damaged is.
    pub(super) fn checked_current_optional(
        &self,
        root: &Path,
        job: &str,
        preview: &Preview,
    ) -> R<Option<AcceptedColor>> {
        self.0
            .iter()
            .find(|r| {
                r.target == preview.target
                    && r.active
                    && r.status == Status::Accepted
                    && r.context_sha256 == preview.color_context_sha256
            })
            .map(|r| Self::verify_accepted(root, job, r))
            .transpose()
            .map_err(|_| {
                format!(
                    "The current accepted {} original could not be verified.",
                    preview.target.role
                )
            })
    }

    pub(super) fn retained_accepted_original(
        &self,
        item: Uuid,
        role: &str,
        id: Uuid,
        sha256: &str,
        context: &str,
        bytes: u64,
        ext: &str,
    ) -> bool {
        self.0.iter().any(|r| {
            r.id == id
                && r.target.item_id == item
                && r.target.role == role
                && r.status == Status::Accepted
                && r.sha256 == sha256
                && r.context_sha256 == context
                && r.bytes == bytes
                && r.format.suffix() == ext
        })
    }

    fn verify_accepted(root: &Path, job: &str, record: &Record) -> R<AcceptedColor> {
        record.read_preview(root, job)?;
        Ok(record.accepted_color(root, job))
    }

    pub(super) fn readiness(
        &self,
        root: &Path,
        job: &str,
        preview: &Preview,
    ) -> (readiness::State, Option<AcceptedColor>) {
        use readiness::{Accepted, Pending, State};
        let rows = || self.0.iter().filter(|r| r.target == preview.target);
        let current = |r: &Record| r.context_sha256 == preview.color_context_sha256;
        let (accepted, color) = match rows().find(|r| r.active && r.status == Status::Accepted) {
            Some(r) if !current(r) => (Accepted::Earlier, None),
            Some(r) => match Self::verify_accepted(root, job, r) {
                Ok(color) => (Accepted::Current, Some(color)),
                Err(_) => (Accepted::Unverified, None),
            },
            None if rows().any(|r| !current(r) && r.status == Status::Pending) => {
                (Accepted::Earlier, None)
            }
            None => (Accepted::Missing, None),
        };
        let pending = match rows()
            .rev()
            .find(|r| current(r) && r.status == Status::Pending)
        {
            Some(r) if r.read_preview(root, job).is_ok() => Pending::Review,
            Some(_) => Pending::Unverified,
            None => Pending::None,
        };
        (
            State {
                accepted,
                pending,
                waiting_for_color: false,
            },
            color,
        )
    }

    fn card(&self, root: &Path, job: &str, preview: &Preview) -> Card {
        let mut card = Card {
            count: 0,
            stale: 0,
            latest: None,
            issue: None,
            accepted: None,
            accepted_issue: None,
            rejected: 0,
        };
        let mut pending = None;
        for r in self.0.iter().filter(|r| r.target == preview.target) {
            if r.context_sha256 != preview.color_context_sha256 {
                card.stale += 1;
                if r.active {
                    card.accepted_issue =
                        Some("The previously accepted image uses earlier inputs.".into());
                }
            } else {
                match r.status {
                    Status::Pending => {
                        card.count += 1;
                        pending = Some(r);
                    }
                    Status::Accepted if r.active => match r.read_preview(root, job) {
                        Ok(pixels) => card.accepted = Some(r.present(pixels)),
                        Err(error) => card.accepted_issue = Some(error),
                    },
                    Status::Rejected => card.rejected += 1,
                    _ => (),
                }
            }
        }
        if let Some(r) = pending {
            match r.read_preview(root, job) {
                Ok(pixels) => card.latest = Some(r.present(pixels)),
                Err(error) => card.issue = Some(error),
            }
        }
        card
    }
}

impl Record {
    fn queue_visual(&self, root: &Path, job: &str) -> R<queue::Visual> {
        Ok(queue::Visual {
            id: self.id,
            name: self.name.clone(),
            dimensions: (self.width, self.height),
            pixels: self
                .read_preview(root, job)
                .map_err(|_| "The exact saved color image could not be verified. Restore its original to review it.")?,
        })
    }
}

fn decode(bytes: &[u8], format: Format) -> R<((u32, u32), image::RgbaImage)> {
    let (dimensions, decoded) = decode_original(bytes, format)?;
    Ok((dimensions, decoded.thumbnail(768, 768).to_rgba8()))
}

fn decode_original(bytes: &[u8], format: Format) -> R<((u32, u32), image::DynamicImage)> {
    if image::guess_format(bytes).ok() != Some(format.image()) {
        return Err("Image contents do not match the selected file extension.".into());
    }
    let complete = match format {
        Format::Png => bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82"),
        Format::Jpeg => bytes.ends_with(&[0xff, 0xd9]),
        Format::Webp => bytes.get(4..8).is_some_and(|size| {
            u64::from(u32::from_le_bytes(
                size.try_into().expect("four length bytes"),
            )) + 8
                == bytes.len() as u64
        }),
    };
    if !complete {
        return Err("The candidate image is incomplete or has unexpected trailing data.".into());
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format.image());
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_AXIS);
    limits.max_image_height = Some(MAX_AXIS);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|_| "Cannot read this candidate image.")?;
    let (width, height) = decoder.dimensions();
    if !within_dimensions(width, height) {
        return Err(
            "The candidate image exceeds 8192 pixels per side or 16 million pixels.".into(),
        );
    }
    let decoded = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| "Cannot decode this candidate image.")?;
    Ok(((width, height), decoded))
}

fn metadata(path: &Path) -> R<fs::Metadata> {
    let m = fs::symlink_metadata(path).map_err(|_| "Cannot inspect the selected image.")?;
    if !m.is_file() || m.file_type().is_symlink() || m.len() == 0 || m.len() > MAX_BYTES {
        return Err("Choose a regular nonempty image up to 128 MiB.".into());
    }
    Ok(m)
}

fn snapshot(
    path: &Path,
    target: Target,
    context_sha256: String,
) -> R<(Record, Vec<u8>, image::RgbaImage)> {
    if !path.is_absolute() {
        return Err("Choose an absolute local file.".into());
    }
    #[cfg(windows)]
    if path.to_string_lossy().starts_with(r"\\") {
        return Err("Choose a file on a local drive.".into());
    }
    let format = Format::from_path(path)?;
    let name: String = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let before = metadata(path)?;
    let file = fs::File::open(path).map_err(|_| "Cannot open the selected image.")?;
    let opened = file
        .metadata()
        .map_err(|_| "Cannot inspect the opened image.")?;
    if !crate::viewer_inspect::same_object(&before, &opened) {
        return Err("The selected candidate changed before import.".into());
    }
    let mut original = Vec::new();
    let (_, sha256) = projects::stream(file, &mut original, opened.len())?;
    let ((width, height), pixels) = decode(&original, format)?;
    if !crate::viewer_inspect::same_object(&before, &metadata(path)?) {
        return Err("The selected candidate changed during import.".into());
    }
    let record = Record {
        id: Uuid::new_v4(),
        target,
        sha256,
        context_sha256,
        name: name.trim().to_owned(),
        format,
        width,
        height,
        bytes: opened.len(),
        status: Status::Pending,
        review: None,
        inherited_from: None,
        crop: None,
        normalization: None,
        active: false,
    };
    if !record.valid() {
        return Err("Invalid candidate details.".into());
    }
    Ok((record, original, pixels))
}

pub(crate) fn open(
    root: &Path,
    project: &str,
    expected: &Draft,
    target: Target,
) -> R<(Preview, Card)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let preview = request::render(root, project, draft, target)?;
    let state = draft.color_candidates.card(root, &draft.id, &preview);
    check_project(root, project)?;
    Ok((preview, state))
}

// Batch preparation shares the actual importer decoder but never writes files.
pub(super) struct BatchImage {
    record: Record,
    original: Option<Vec<u8>>,
}

impl BatchImage {
    pub(super) fn prepare(draft: &Draft, shown: &Preview, path: &Path, expected: &str) -> R<Self> {
        let (record, original, _) = snapshot(path, shown.target.clone(), shown.color_context_sha256.clone())?;
        if record.sha256 != expected {
            return Err("The selected inbox image SHA-256 does not match.".into());
        }
        let duplicate = draft.color_candidates.0.iter().find(|r| {
            r.target == record.target && r.context_sha256 == record.context_sha256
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
        let (_, actual) = projects::stream(
            self.record.checked_file(root, job)?, std::io::sink(), self.record.bytes,
        )?;
        if actual != self.record.sha256 {
            return Err("Saved candidate failed its SHA-256 check.".into());
        }
        Ok(())
    }

    pub(super) fn append_pending(&self, draft: &mut Draft) {
        if self.original.is_some() {
            draft.color_candidates.0.push(self.record.clone());
        }
    }
}

pub(crate) fn import(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    path: &Path,
) -> R<Import> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let current = request::render(root, project, draft, shown.target.clone())?;
    if current != *shown {
        return Err("The selected color card changed. Reopen it before importing.".into());
    }
    let (record, original, _) = snapshot(
        path,
        shown.target.clone(),
        shown.color_context_sha256.clone(),
    )?;
    if request::render(root, project, draft, shown.target.clone())? != *shown {
        return Err("The color inputs changed while reading the image. Nothing imported.".into());
    }
    let duplicate = draft.color_candidates.0.iter().find(|r| {
        r.target == record.target
            && r.context_sha256 == record.context_sha256
            && r.sha256 == record.sha256
    });
    if let Some(prior) = duplicate {
        let (_, actual) = projects::stream(
            prior.checked_file(root, &draft.id)?,
            std::io::sink(),
            prior.bytes,
        )?;
        if actual != prior.sha256 {
            return Err("Saved candidate failed its SHA-256 check.".into());
        }
        let card = draft.color_candidates.card(root, &draft.id, shown);
        check_project(root, project)?;
        return Ok(Import {
            draft: draft.clone(),
            card,
            added: false,
        });
    }

    let path = record.path(&draft.id);
    with_candidate_file(root, &path, &original, || {
        let draft = scope.draft_mut();
        let (_, actual) = projects::stream(
            record.checked_file(root, &draft.id)?,
            std::io::sink(),
            record.bytes,
        )?;
        if actual != record.sha256 {
            return Err("Stored candidate failed its SHA-256 check.".into());
        }
        draft.color_candidates.0.push(record);
        let card = draft.color_candidates.card(root, &draft.id, shown);
        let saved = draft.clone();
        scope.save(root, project)?;
        Ok(Import {
            draft: saved,
            card,
            added: true,
        })
    })
}

pub(crate) fn crop_for_mcp(root: &Path, project: &str, req: CropRequest) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.mode != "crop" || req.item_id.is_nil()
        || !crate::characters::valid_digest(&req.expected_source_sha256)
    {
        return Err("Supply the exact native accepted color source and its SHA-256.".into());
    }
    let expected = open_drafts(root, project)?.into_iter().find(|row| row.id == req.id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(&expected, project, b"workflow") != req.expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    if expected.stage != Stage::Images {
        return Err("Open the Images stage before cropping a color candidate.".into());
    }
    let target = Target { item_id:req.item_id, role:req.role };
    let shown = request::render(root, project, &expected, target.clone())?;
    let (source, source_shown, job_original, job_pixels, dimensions) = match req.source_kind.as_deref() {
        Some("job-original") if req.source_role.is_none() => {
            let original = expected.source.as_ref().filter(|s| {
                s.image.sha256 == req.expected_source_sha256
                    && s.image.sha256 == req.source_artifact_id
            }).ok_or("Pass the exact current job sourceArtifactId and its SHA-256.")?;
            let [member, _] = original.members(&expected.id);
            let format = Format::from_path(&member.0)?;
            let bytes = super::super::super::Source::read_verified_member(root, member)?;
            let (size, pixels) = decode_original(&bytes, format)?;
            (None, None, Some(original), Some(pixels), size)
        }
        None => {
            let source_id = Uuid::parse_str(&req.source_artifact_id)
                .ok().filter(|id| !id.is_nil())
                .ok_or("Supply the exact native accepted color candidate ID.")?;
            let source_target = Target {
                item_id: target.item_id,
                role: req.source_role.unwrap_or_else(|| target.role.clone()),
            };
            let source_shown = request::render(root, project, &expected, source_target)?;
            let source = expected.color_candidates.checked_accepted(root, &expected.id, &source_shown)?;
            if source.id != source_id || source.sha256 != req.expected_source_sha256 {
                return Err("The requested crop source is not the current accepted color for this exact item and role.".into());
            }
            let size = (source.width, source.height);
            (Some(source), Some(source_shown), None, None, size)
        }
        _ => return Err("Job-original crop cannot specify an accepted source role.".into()),
    };
    if !req.rect.within(dimensions.0, dimensions.1) {
        return Err("Choose a nonempty proper rectangle inside the accepted original.".into());
    }
    let proof = CropProof {
        source_candidate_id: source.as_ref().map(|view| view.id),
        source_sha256: req.expected_source_sha256,
        rect: req.rect,
        source_view: source_shown.as_ref().filter(|view| view.target != target).map(|view| CropSourceView {
            role: view.target.role.clone(),
            color_context_sha256: view.color_context_sha256.clone(),
        }),
        job_original_size: job_original.map(|_| [dimensions.0, dimensions.1]),
    };
    let verify_input = || -> R<()> {
        if let Some(view) = &source {
            view.verify_original_bytes(root)?;
        } else if let Some(job) = job_original {
            job.verify(root, &expected.id)?;
        } else {
            return Err("No verified crop source.".into());
        }
        Ok(())
    };
    let mut scope = request::lock_expected(root, project, &expected)?;
    let draft = scope.draft_mut();
    let result = |draft: &Draft, record: &Record, created| json!({
        "projectId":project, "jobId":draft.id, "workflowId":draft.workflow_id,
        "workflowRevision":revision(draft, project, b"workflow"),
        "itemId":record.target.item_id, "role":record.target.role,
        "candidateId":record.id, "sha256":record.sha256, "crop":proof,
        "status":"pending", "created":created,
    });

    if let Some(pending) = draft.color_candidates.0.iter().find(|r| {
        r.status == Status::Pending && r.target == target && r.context_sha256 == shown.color_context_sha256
    }) {
        if pending.crop.as_ref() != Some(&proof) {
            return Err("Review the current pending color candidate before preparing a different crop.".into());
        }
        pending.read_preview(root, &draft.id)?;
        verify_input()?;
        check_project(root, project)?;
        return Ok(result(draft, pending, false));
    }
    let rect = &proof.rect;
    let original = match job_pixels {
        Some(pixels) => pixels,
        None => source.as_ref().ok_or("No accepted crop source.")?.verified_pixels(root)?,
    }.into_rgba8();
    let cropped = image::imageops::crop_imm(&original, rect.x, rect.y, rect.width, rect.height).to_image();
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(cropped).write_to(&mut png, image::ImageFormat::Png)
        .map_err(|error| format!("Could not encode cropped image: {error}"))?;
    let png = png.into_inner();
    let record = Record {
        id:Uuid::new_v4(), target, sha256:format!("{:x}", Sha256::digest(&png)),
        context_sha256:shown.color_context_sha256.clone(), name:"Cropped color.png".into(), format:Format::Png,
        width:rect.width, height:rect.height, bytes:png.len() as u64,
        status:Status::Pending, review:None, inherited_from:None, crop:Some(proof.clone()), normalization:None, active:false,
    };
    if !record.valid() || draft.color_candidates.0.iter().any(|r| {
        r.target == record.target && r.context_sha256 == record.context_sha256 && r.sha256 == record.sha256
    }) {
        return Err("Crop matches an already registered color candidate or exceeds its storage limits.".into());
    }
    verify_input()?;
    let path = record.path(&draft.id);
    with_candidate_file(root, &path, &png, || {
        let draft = scope.draft_mut();
        record.read_preview(root, &draft.id)?;
        verify_input()?;
        if request::render(root, project, draft, shown.target.clone())? != shown {
            return Err("The color inputs changed before saving the crop.".into());
        }
        if let Some(view) = &source_shown {
            if &request::render(root, project, draft, view.target.clone())? != view {
                return Err("The source view changed before saving the crop.".into());
            }
        }
        draft.color_candidates.0.push(record);
        let saved = draft.color_candidates.0.last().ok_or("Missing saved crop candidate.")?;
        let response = result(draft, saved, true);
        scope.save(root, project)?;
        Ok(response)
    })
}

pub(super) fn with_candidate_file<T>(
    root: &Path,
    path: &Path,
    original: &[u8],
    commit: impl FnOnce() -> R<T>,
) -> R<T> {
    with_candidate_writer(root,path,|file|file.write_all(original).map_err(|_|"Cannot write candidate bytes.".into()),commit)
}

pub(super) fn with_candidate_writer<T>(
    root:&Path,path:&Path,write:impl FnOnce(&mut fs::File)->R<()>,commit:impl FnOnce()->R<T>,
)->R<T>{
    let mut dir = PathBuf::new();
    let parent = path.parent().ok_or("Missing candidate directory.")?;
    for part in parent.components() {
        dir.push(part);
        match projects::checked(root, &dir)? {
            Some(meta) if meta.is_dir() => (),
            None => {
                fs::create_dir(root.join(&dir))
                    .map_err(|_| "Cannot create candidate directory.")?;
                projects::sync_dir(&root.join(dir.parent().unwrap_or(Path::new(""))));
            }
            _ => return Err("Unsafe candidate directory.".into()),
        }
    }
    let created = if projects::checked(root, path)?.is_none() {
        let mut temporary = tempfile::NamedTempFile::new_in(root.join(parent))
            .map_err(|_| "Cannot stage candidate bytes.")?;
        write(temporary.as_file_mut())?;
        temporary.as_file().sync_all().map_err(|_| "Cannot save candidate bytes.")?;
        temporary
            .persist_noclobber(root.join(path))
            .map_err(|_| "Cannot publish candidate bytes.")?;
        projects::sync_dir(&root.join(parent));
        true
    } else {
        false
    };

    let result = commit();
    if result.is_err() && created {
        let _ = fs::remove_file(root.join(path));
        projects::sync_dir(&root.join(parent));
    }
    result
}

/// The renderer passes the actual previewed pending record, not a row number.
pub(crate) fn review_pending(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    key: &Key,
    decision: Decision,
) -> R<(Draft, Card)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let reopen = "The pending image or its inputs changed. Reopen this view before reviewing.";
    if request::render(root, project, draft, shown.target.clone())? != *shown {
        return Err(reopen.into());
    }
    let records = &mut draft.color_candidates.0;
    let index = records
        .iter()
        .rposition(|r| {
            r.target == shown.target
                && r.context_sha256 == shown.color_context_sha256
                && r.status == Status::Pending
        })
        .ok_or(reopen)?;
    if records[index].key() != *key {
        return Err(reopen.into());
    }
    records[index].read_preview(root, &draft.id)?;
    if request::render(root, project, draft, shown.target.clone())? != *shown {
        return Err(reopen.into());
    }
    apply_review(draft, index, decision)?;
    let card = draft.color_candidates.card(root, &draft.id, shown);
    if matches!(decision, Decision::Accept) && card.accepted.as_ref().map(|p| &p.key) != Some(key) {
        return Err("The accepted image became unavailable before saving the review.".into());
    }
    let saved = draft.clone();
    scope.save(root, project)?;
    Ok((saved, card))
}

/// Shared state transition. Both callers resolve and verify authority first;
/// the original one-card caller retains its latest-only selection behavior.
pub(super) fn apply_review(draft: &mut Draft, index: usize, decision: Decision) -> R<()> {
    let target = draft
        .color_candidates
        .0
        .get(index)
        .filter(|r| r.status == Status::Pending)
        .ok_or(queue::CHANGED)?
        .target
        .clone();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "Cannot timestamp this review.")?
        .as_millis();
    let reviewed_at_unix_ms = u64::try_from(at).map_err(|_| "Cannot timestamp this review.")?;
    let records = &mut draft.color_candidates.0;
    match decision {
        Decision::Accept => {
            draft
                .depth_candidates
                .invalidate_color_view(target.item_id, &target.role);
            for r in records.iter_mut().filter(|r| r.target == target) {
                r.active = false;
            }
            records[index].active = true;
            records[index].status = Status::Accepted;
        }
        Decision::Reject => records[index].status = Status::Rejected,
    }
    records[index].review = Some(HumanReview {
        reviewed_at_unix_ms,
        reviewed_by: Reviewer::Human,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_manual_candidate_snapshots_restore_and_remain_pending() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Manual candidate").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let source = temp.path().join("source.png");
        image::RgbImage::from_pixel(32, 24, image::Rgb([7, 45, 98]))
            .save(&source)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Building".into(),
            "Keep the wall".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let sibling = create_with_local_source(
            root,
            pid,
            "Prop".into(),
            "Unrelated".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let draft = set_stage(root, pid, &draft, Stage::Composition).unwrap();
        let args = json!({"projectId":pid,"id":draft.id,
            "expectedRevision":revision(&draft, pid, b"workflow"),
            "items":[{"name":"Wall","route":"module","viewType":"wall"}]});
        submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
        let read = |root: &Path, pid: &str| {
            open_drafts(root, pid)
                .unwrap()
                .into_iter()
                .find(|row| row.id == draft.id)
                .unwrap()
        };
        let accepted = review(root, pid, &read(root, pid), Decision::Accept).unwrap();
        let draft = set_stage(root, pid, &accepted, Stage::Images).unwrap();
        let target = Target {
            item_id: requirements(&draft)[0].item_id,
            role: "image:side".into(),
        };
        let front = Target {
            role: "image:front".into(),
            ..target.clone()
        };
        let (shown, empty) = open(root, pid, &draft, target.clone()).unwrap();
        assert_eq!(empty.count, 0);
        assert!(shown.saved_prompt.current.is_none());

        // The file is deliberately front-like RGB; the slot operation verifies
        // bytes, not camera angle, generation provenance or visual quality.
        let rgb = image::RgbImage::from_pixel(128, 72, image::Rgb([226, 124, 45]));
        let first = temp.path().join("front-appearance.png");
        rgb.save(&first).unwrap();
        let alias = temp.path().join("same-bytes.png");
        fs::copy(&first, &alias).unwrap();
        let broken = temp.path().join("broken.png");
        fs::write(&broken, b"not pixels").unwrap();
        let incomplete = temp.path().join("truncated.png");
        let body = fs::read(&first).unwrap();
        fs::write(&incomplete, &body[..body.len() - 12]).unwrap();
        let wrong_ext = temp.path().join("extension.jpg");
        fs::copy(&first, &wrong_ext).unwrap();
        let oversized = temp.path().join("over-area.png");
        image::GrayImage::new(4100, 4000).save(&oversized).unwrap();
        let before = fs::read(root.join(INDEX)).unwrap();
        for bad in [&broken, &incomplete, &wrong_ext, &oversized] {
            assert!(import(root, pid, &draft, &shown, bad).is_err());
        }
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
        assert!(!root.join(STORE).exists());

        let result = import(root, pid, &draft, &shown, &first).unwrap();
        assert!(result.added && result.card.count == 1);
        assert_eq!(result.card.latest.unwrap().dimensions, (128, 72));
        let one = result.draft;
        assert!(accepted_current(&one));
        assert_eq!(one.stage, Stage::Images);
        assert_eq!(open(root, pid, &one, front.clone()).unwrap().1.count, 0);
        let prior = &one.color_candidates.0[0];
        let saved = root.join(prior.path(&one.id));
        assert_eq!(prior.status, Status::Pending);
        assert_eq!(fs::read(&saved).unwrap(), fs::read(&first).unwrap());
        assert_eq!(prior.context_sha256, shown.color_context_sha256);
        let bytes = fs::read(root.join(INDEX)).unwrap();
        assert!(import(root, pid, &draft, &shown, &first).is_err());
        assert!(!import(root, pid, &one, &shown, &alias).unwrap().added);
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), bytes);

        let next = temp.path().join("b.jpg");
        rgb.save(&next).unwrap();
        let two = import(root, pid, &one, &shown, &next).unwrap().draft;
        let webp = temp.path().join("next.webp");
        rgb.save(&webp).unwrap();
        let three = import(root, pid, &two, &shown, &webp).unwrap().draft;
        assert_eq!(three.color_candidates.0.len(), 3);
        assert!(accepted_current(&three));
        assert_eq!(open(root, pid, &three, front).unwrap().1.count, 0);
        let depth = set_depth(root, pid, &three, true).unwrap();
        assert_eq!(open(root, pid, &depth, target.clone()).unwrap().1.count, 3);

        let side_depth = depth_request::Target {
            item_id: target.item_id,
            role: "depth:side".into(),
        };
        let front_depth = depth_request::Target {
            item_id: target.item_id,
            role: "depth:front".into(),
        };
        let bad_depth = depth_request::Target {
            item_id: target.item_id,
            role: "depth:back".into(),
        };
        assert!(
            depth_request::prepare(root, pid, &depth, side_depth.clone())
                .unwrap_err()
                .contains("pending")
        );
        assert!(
            depth_request::prepare(root, pid, &depth, front_depth.clone())
                .unwrap_err()
                .contains("No accepted")
        );
        assert!(depth_request::prepare(root, pid, &depth, bad_depth).is_err());
        assert!(depth_request::prepare(root, pid, &three, side_depth.clone()).is_err());
        let artifact_copy = fs::read(&saved).unwrap();
        fs::write(&saved, vec![0; artifact_copy.len()]).unwrap();
        assert!(library.backup(&project, None).is_err());
        assert!(import(root, pid, &depth, &shown, &alias).is_err());
        fs::write(&saved, artifact_copy).unwrap();
        let restored = library
            .restore(&library.backup(&project, None).unwrap())
            .unwrap();
        let restored_draft = read(&restored.root, &restored.info.id);
        let (restored_preview, restored_card) = open(
            &restored.root,
            &restored.info.id,
            &restored_draft,
            target.clone(),
        )
        .unwrap();
        assert_eq!(restored_card.count, 3);
        assert!(restored_card.issue.is_none());
        assert_eq!(
            restored_preview.color_context_sha256,
            shown.color_context_sha256
        );
        assert_eq!(
            fs::read(restored.root.join(prior.path(&one.id))).unwrap(),
            fs::read(&first).unwrap()
        );
        let rr = &restored.root;
        let rp = &restored.info.id;
        let last = restored_card.latest.unwrap().key;
        let records = &restored_draft.color_candidates.0;
        let old_key = records[0].key();
        let mismatched = Key {
            sha256: old_key.sha256.clone(),
            ..last.clone()
        };
        let persisted = fs::read(rr.join(INDEX)).unwrap();
        for wrong in [&old_key, &mismatched] {
            assert!(
                review_pending(
                    rr,
                    rp,
                    &restored_draft,
                    &restored_preview,
                    wrong,
                    Decision::Accept
                )
                .is_err()
            );
        }
        let last_path = rr.join(records[2].path(&restored_draft.id));
        let original_last = fs::read(&last_path).unwrap();
        fs::write(&last_path, vec![0; original_last.len()]).unwrap();
        assert!(
            review_pending(
                rr,
                rp,
                &restored_draft,
                &restored_preview,
                &last,
                Decision::Accept
            )
            .is_err()
        );
        assert_eq!(persisted, fs::read(rr.join(INDEX)).unwrap());
        fs::write(&last_path, &original_last).unwrap();
        let (yes, state) = review_pending(
            rr,
            rp,
            &restored_draft,
            &restored_preview,
            &last,
            Decision::Accept,
        )
        .unwrap();
        assert_eq!(state.accepted.unwrap().key, last);
        assert_eq!(state.count, 2);
        let saved_yes = fs::read(rr.join(INDEX)).unwrap();
        let depth_preview = depth_request::prepare(rr, rp, &yes, side_depth.clone()).unwrap();
        assert_eq!(depth_preview.color_name, "next.webp");
        assert!(
            depth_preview.text.contains(&last.sha256)
                && depth_preview.text.contains(&last.id.to_string())
        );
        assert!(!depth_preview.text.contains(&old_key.sha256));
        assert!(depth_preview.text.contains("depth-style-example.png"));
        assert!(depth_request::prepare(rr, rp, &yes, front_depth.clone()).is_err());
        assert_eq!(fs::read(rr.join(INDEX)).unwrap(), saved_yes);
        let data = tempfile::tempdir().unwrap();
        let deliver = |draft: &Draft, shown: &depth_request::Preview| {
            depth_request::reference_files_at(rr, rp, draft, shown, data.path())
        };
        let (pack, lease) = deliver(&yes, &depth_preview).unwrap();
        drop(lease);
        assert!(pack.directory.starts_with(data.path()));
        assert_eq!(pack.color.file_name().unwrap(), "01-accepted-side.webp");
        assert_eq!(fs::read(&pack.color).unwrap(), fs::read(&webp).unwrap());
        assert_eq!(
            pack.style.file_name().unwrap(),
            "02-depth-style-example.png"
        );
        assert_eq!(
            fs::read(&pack.style).unwrap(),
            include_bytes!(
                "../../../../../app/docs/skills/aetherflow-ai-depth-maps/references/depth-style-example.png"
            )
        );
        assert_eq!(pack.directory.read_dir().unwrap().count(), 2);
        let reopened = depth_request::prepare(rr, rp, &read(rr, rp), side_depth.clone()).unwrap();
        assert_eq!(
            deliver(&yes, &reopened).unwrap().0.directory,
            pack.directory
        );
        let extra = pack.directory.join("notes.txt");
        fs::write(&extra, b"keep these notes").unwrap();
        assert!(deliver(&yes, &depth_preview).is_err());
        assert_eq!(fs::read(&extra).unwrap(), b"keep these notes");
        fs::remove_file(extra).unwrap();
        fs::write(&pack.style, b"tampered").unwrap();
        assert!(deliver(&yes, &depth_preview).is_err());
        assert_eq!(fs::read(&pack.style).unwrap(), b"tampered");
        assert_eq!(
            pack.directory.parent().unwrap().read_dir().unwrap().count(),
            1
        );
        assert_eq!(fs::read(rr.join(INDEX)).unwrap(), saved_yes);
        let p1 = "Describe one orthographic side depth map with neutral gradations.";
        let p2 = "Preserve the accepted side silhouette with a smooth depth ramp.";
        let unedited = serde_json::to_value(&yes).unwrap();
        assert!(
            depth_request::save_prompt(rr, rp, &yes, &depth_preview, &depth_preview.text).is_err()
        );
        assert_eq!(fs::read(rr.join(INDEX)).unwrap(), saved_yes);
        let (yes, first_prompt) =
            depth_request::save_prompt(rr, rp, &yes, &depth_preview, p1).unwrap();
        assert!(depth_request::prompt_for_copy(rr, rp, &yes, &first_prompt, p2).is_err());
        assert_eq!(
            depth_request::prompt_for_copy(rr, rp, &yes, &first_prompt, p1).unwrap(),
            p1
        );
        let (yes, saved_prompt) =
            depth_request::save_prompt(rr, rp, &yes, &first_prompt, p2).unwrap();
        assert_eq!(
            saved_prompt,
            depth_request::prepare(rr, rp, &read(rr, rp), side_depth.clone()).unwrap()
        );
        let serialized = serde_json::to_value(&yes).unwrap();
        let slot = format!("{}:depth:side", target.item_id);
        assert_eq!(
            serialized["manualDepthPrompts"][&slot]["history"][0]["text"],
            p1
        );
        assert_eq!(
            serialized["manualDepthPrompts"][&slot]["current"]["text"],
            p2
        );
        for key in [
            "manualColorPrompts",
            "colorCandidates",
            "acceptedCatalog",
            "stage",
        ] {
            assert_eq!(serialized[key], unedited[key]);
        }
        let reject = state.latest.unwrap().key;
        assert!(
            review_pending(
                rr,
                rp,
                &restored_draft,
                &restored_preview,
                &reject,
                Decision::Reject
            )
            .is_err()
        );
        let (no, state) =
            review_pending(rr, rp, &yes, &restored_preview, &reject, Decision::Reject).unwrap();
        assert_eq!(state.accepted.unwrap().key, last);
        assert_eq!(state.rejected, 1);
        assert_eq!(state.latest.unwrap().key, old_key);
        assert!(!import(rr, rp, &no, &restored_preview, &next).unwrap().added);
        let (swap, state) =
            review_pending(rr, rp, &no, &restored_preview, &old_key, Decision::Accept).unwrap();
        assert_eq!(state.accepted.unwrap().key, old_key);
        assert_eq!(state.count, 0);
        let records = &swap.color_candidates.0;
        assert_eq!(
            records
                .iter()
                .map(|r| (r.status, r.active))
                .collect::<Vec<_>>(),
            [
                (Status::Accepted, true),
                (Status::Rejected, false),
                (Status::Accepted, false)
            ]
        );
        assert!(records.iter().all(|r| r.review.as_ref().is_some_and(
            |receipt| receipt.reviewed_by == Reviewer::Human && receipt.reviewed_at_unix_ms > 0
        )));
        assert_eq!(fs::read(last_path).unwrap(), original_last);
        assert!(swap.color_candidates.valid());
        let mut bad = swap.color_candidates.clone();
        bad.0[2].active = true;
        assert!(!bad.valid());
        assert_eq!(swap.stage, Stage::Images);
        assert!(accepted_current(&swap));
        assert_eq!(read(rr, rp), swap);
        let roundtrip = library
            .restore(&library.backup(&restored, None).unwrap())
            .unwrap();
        let confirmed = read(&roundtrip.root, &roundtrip.info.id);
        let (_, state) = open(
            &roundtrip.root,
            &roundtrip.info.id,
            &confirmed,
            target.clone(),
        )
        .unwrap();
        assert_eq!(state.accepted.unwrap().key, old_key);
        assert_eq!(confirmed.color_candidates, swap.color_candidates);
        assert!(depth_request::prepare(rr, rp, &yes, side_depth.clone()).is_err());
        let replacement = depth_request::prepare(rr, rp, &swap, side_depth.clone()).unwrap();
        assert_ne!(replacement, depth_preview);
        assert!(deliver(&yes, &depth_preview).is_err());
        assert!(deliver(&swap, &depth_preview).is_err());
        let (replacement_pack, lease) = deliver(&swap, &replacement).unwrap();
        drop(lease);
        assert_ne!(replacement_pack.directory, pack.directory);
        assert_eq!(
            fs::read(&replacement_pack.color).unwrap(),
            fs::read(&first).unwrap()
        );
        assert!(replacement.text.contains(&old_key.sha256));
        assert!(replacement.saved_prompt.stale);
        assert!(replacement.saved_prompt.current.is_none());
        assert!(depth_request::prompt_for_copy(rr, rp, &swap, &replacement, p2).is_err());
        let opened_restore = depth_request::prepare(
            &roundtrip.root,
            &roundtrip.info.id,
            &confirmed,
            side_depth.clone(),
        )
        .unwrap();
        assert!(opened_restore.text.contains(&old_key.sha256));
        let png = temp.path().join("depth-result.png");
        let mut pixels = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 1, 0, 255]));
        for y in 4..28 {
            for x in 4..28 {
                pixels.put_pixel(
                    x,
                    y,
                    image::Rgba([x as u8 * 5, x as u8 * 5 + 1, x as u8 * 5, 255]),
                );
            }
        }
        pixels.save(&png).unwrap();
        let dup = temp.path().join("same-depth.png");
        fs::copy(&png, &dup).unwrap();
        let bright = temp.path().join("bright-border.png");
        pixels.put_pixel(1, 0, image::Rgba([9, 9, 9, 255]));
        pixels.save(&bright).unwrap();
        let depth_import = |draft: &Draft, shown: &depth_request::Preview, path: &Path| {
            depth_candidate::import(&roundtrip.root, &roundtrip.info.id, draft, shown, path)
        };
        assert!(depth_import(&confirmed, &replacement, &png).is_err());
        assert!(depth_import(&confirmed, &opened_restore, &bright).is_err());
        assert_eq!(read(&roundtrip.root, &roundtrip.info.id), confirmed);
        assert!(!roundtrip.root.join(depth_candidate::STORE).exists());
        assert!(opened_restore.saved_prompt.current.is_none());
        let (with_map, card, added) = depth_import(&confirmed, &opened_restore, &png).unwrap();
        assert!(added);
        assert_eq!(card.pending_name.as_deref(), Some("depth-result.png"));
        assert_eq!(card.pending_count, 1);
        assert_eq!(card.earlier_pending_count, 0);
        let mut just_map = with_map.clone();
        just_map.depth_candidates = Default::default();
        assert_eq!(just_map, confirmed);
        assert!(depth_import(&confirmed, &opened_restore, &dup).is_err());
        let (unchanged, reopened, added) = depth_import(&with_map, &card, &dup).unwrap();
        assert_eq!(unchanged, with_map);
        assert_eq!(reopened, card);
        assert!(!added);
        let returned = library
            .restore(&library.backup(&roundtrip, None).unwrap())
            .unwrap();
        let checked = read(&returned.root, &returned.info.id);
        let returned_card = depth_request::prepare(
            &returned.root,
            &returned.info.id,
            &checked,
            side_depth.clone(),
        )
        .unwrap();
        assert_eq!(returned_card.pending_count, 1);
        let members = checked
            .depth_candidates
            .backup_files(&returned.root, &checked.id)
            .unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(
            fs::read(returned.root.join(&members[0].0)).unwrap(),
            fs::read(&png).unwrap()
        );
        fs::write(returned.root.join(&members[0].0), b"corrupt").unwrap();
        assert!(library.backup(&returned, None).is_err());
        let (tr, tp) = (&roundtrip.root, roundtrip.info.id.as_str());
        let open_depth = |d: &Draft, shown: &depth_request::Preview| {
            depth_candidate::open_review(tr, tp, d, shown).unwrap()
        };
        let review_depth =
            |d: &Draft, shown: &depth_request::Preview, key: &depth_candidate::Key, decision| {
                depth_candidate::review_pending(tr, tp, d, shown, key, decision)
            };
        let shown_pending = open_depth(&with_map, &card).pending.unwrap().unwrap();
        assert_eq!(shown_pending.dimensions, (32, 32));
        assert_eq!(
            shown_pending.thumbnail.get_pixel(10, 10).0,
            [50, 51, 50, 255]
        );
        let depth_bytes = tr.join(
            with_map
                .depth_candidates
                .backup_files(tr, &with_map.id)
                .unwrap()[0]
                .0
                .clone(),
        );
        fs::write(&depth_bytes, b"tampered").unwrap();
        assert!(open_depth(&with_map, &card).pending.unwrap().is_err());
        assert!(review_depth(&with_map, &card, &shown_pending.key, Decision::Accept).is_err());
        assert_eq!(read(tr, tp), with_map);
        fs::copy(&png, &depth_bytes).unwrap();
        let (with_map, card, state) =
            review_depth(&with_map, &card, &shown_pending.key, Decision::Accept).unwrap();
        assert_eq!(state.accepted.unwrap().unwrap().key, shown_pending.key);
        assert!(state.pending.is_none());
        assert!(review_depth(&with_map, &card, &shown_pending.key, Decision::Accept).is_err());
        pixels.put_pixel(1, 0, image::Rgba([1, 1, 1, 255]));
        let later = temp.path().join("later-depth.png");
        pixels.save(&later).unwrap();
        let (with_later, later_card, _) = depth_import(&with_map, &card, &later).unwrap();
        assert!(review_depth(&with_map, &card, &shown_pending.key, Decision::Reject).is_err());
        let present = open_depth(&with_later, &later_card);
        assert_eq!(present.accepted.unwrap().unwrap().key, shown_pending.key);
        let later_key = present.pending.unwrap().unwrap().key;
        let (with_map, card, state) =
            review_depth(&with_later, &later_card, &later_key, Decision::Reject).unwrap();
        assert_eq!(state.accepted.unwrap().unwrap().key, shown_pending.key);
        assert_eq!(state.rejected, 1);
        assert!(state.pending.is_none());
        pixels.put_pixel(10, 10, image::Rgba([120, 120, 120, 255]));
        let newest = temp.path().join("newest-depth.png");
        pixels.save(&newest).unwrap();
        let (with_new, new_card, _) = depth_import(&with_map, &card, &newest).unwrap();
        use readiness::{Accepted, Pending, State};
        let readiness = |d: &Draft, name: &str, role: &str| {
            readiness::check(tr, tp, d)
                .unwrap()
                .into_iter()
                .find(|m| m.name == name)
                .unwrap()
                .roles
                .into_iter()
                .find(|r| r.role == role)
                .unwrap()
                .state
        };
        let measured = || readiness(&with_new, "Wall", "depth:side");
        let baseline = fs::read(tr.join(INDEX)).unwrap();
        assert_eq!(
            measured(),
            State {
                accepted: Accepted::Current,
                pending: Pending::Review,
                waiting_for_color: false
            }
        );
        assert!(readiness(&with_new, "Wall", "depth:front").waiting_for_color);
        let new_hash = format!("{:x}", Sha256::digest(fs::read(&newest).unwrap()));
        let later_path = tr.join(
            &with_new
                .depth_candidates
                .backup_files(tr, &with_new.id)
                .unwrap()
                .into_iter()
                .find(|(_, h)| h == &new_hash)
                .unwrap()
                .0,
        );
        fs::write(&later_path, b"tampered pending").unwrap();
        assert!(measured().ready());
        assert_eq!(measured().pending, Pending::Unverified);
        fs::copy(&newest, &later_path).unwrap();
        fs::write(&depth_bytes, b"tampered accepted").unwrap();
        assert!(!measured().ready());
        assert_eq!(measured().accepted, Accepted::Unverified);
        assert_eq!(measured().pending, Pending::Review);
        fs::copy(&png, &depth_bytes).unwrap();
        assert_eq!(fs::read(tr.join(INDEX)).unwrap(), baseline);
        let new_key = open_depth(&with_new, &new_card)
            .pending
            .unwrap()
            .unwrap()
            .key;
        assert!(review_depth(&with_new, &new_card, &later_key, Decision::Accept).is_err());
        let (reviewed, reviewed_card, state) =
            review_depth(&with_new, &new_card, &new_key, Decision::Accept).unwrap();
        assert_eq!(state.accepted.unwrap().unwrap().key, new_key);
        assert_eq!(state.superseded, 1);
        assert_eq!(state.rejected, 1);
        let mut unchanged = reviewed.clone();
        unchanged.depth_candidates = Default::default();
        assert_eq!(unchanged, confirmed);
        assert_eq!(fs::read(&depth_bytes).unwrap(), fs::read(&png).unwrap());
        let backup_copy = library
            .restore(&library.backup(&roundtrip, None).unwrap())
            .unwrap();
        let restored_draft = read(&backup_copy.root, &backup_copy.info.id);
        let restored_card = depth_request::prepare(
            &backup_copy.root,
            &backup_copy.info.id,
            &restored_draft,
            side_depth.clone(),
        )
        .unwrap();
        let restored_review = depth_candidate::open_review(
            &backup_copy.root,
            &backup_copy.info.id,
            &restored_draft,
            &restored_card,
        )
        .unwrap();
        assert_eq!(restored_review.accepted.unwrap().unwrap().key, new_key);
        assert_eq!(
            (restored_review.rejected, restored_review.superseded),
            (1, 1)
        );

        let front_color = Target {
            item_id: side_depth.item_id,
            role: "image:front".into(),
        };
        let (front_record, _) = open(tr, tp, &reviewed, front_color).unwrap();
        let front_pending = import(tr, tp, &reviewed, &front_record, &first).unwrap();
        let front_key = front_pending.card.latest.unwrap().key;
        let (front_current, _) = review_pending(
            tr,
            tp,
            &front_pending.draft,
            &front_record,
            &front_key,
            Decision::Accept,
        )
        .unwrap();
        let front_card =
            depth_request::prepare(tr, tp, &front_current, front_depth.clone()).unwrap();
        let (front_current, front_card, _) =
            depth_import(&front_current, &front_card, &png).unwrap();
        let front_map = open_depth(&front_current, &front_card)
            .pending
            .unwrap()
            .unwrap()
            .key;
        let (both_current, _, _) =
            review_depth(&front_current, &front_card, &front_map, Decision::Accept).unwrap();

        let next_side = temp.path().join("different-color.png");
        image::RgbImage::from_pixel(120, 66, image::Rgb([41, 100, 58]))
            .save(&next_side)
            .unwrap();
        let (side_color, _) = open(tr, tp, &both_current, target.clone()).unwrap();
        let side_pending = import(tr, tp, &both_current, &side_color, &next_side).unwrap();
        let side_color_key = side_pending.card.latest.unwrap().key;
        let side_ready =
            depth_request::prepare(tr, tp, &side_pending.draft, side_depth.clone()).unwrap();
        assert_eq!(side_ready, reviewed_card);
        assert_eq!(
            open_depth(&side_pending.draft, &side_ready)
                .accepted
                .unwrap()
                .unwrap()
                .key,
            new_key
        );
        let (new_side, _) = review_pending(
            tr,
            tp,
            &side_pending.draft,
            &side_color,
            &side_color_key,
            Decision::Accept,
        )
        .unwrap();
        let side_fresh = depth_request::prepare(tr, tp, &new_side, side_depth.clone()).unwrap();
        let stale = open_depth(&new_side, &side_fresh);
        assert!(stale.accepted.is_none());
        assert_eq!(stale.stale, 3);
        assert_eq!(
            readiness(&new_side, "Wall", "depth:side").accepted,
            Accepted::Earlier
        );
        assert!(readiness(&new_side, "Wall", "depth:front").ready());
        let off = set_depth(tr, tp, &new_side, false).unwrap();
        assert!(
            readiness::check(tr, tp, &off)
                .unwrap()
                .iter()
                .all(|m| m.roles.iter().all(|r| !r.role.starts_with("depth:")))
        );
        let on = set_depth(tr, tp, &off, true).unwrap();
        assert_eq!(on, new_side);

        assert_eq!(
            new_side
                .depth_candidates
                .backup_files(tr, &new_side.id)
                .unwrap()
                .len(),
            4
        );
        let front_unchanged =
            depth_request::prepare(tr, tp, &new_side, front_depth.clone()).unwrap();
        assert_eq!(
            open_depth(&new_side, &front_unchanged)
                .accepted
                .unwrap()
                .unwrap()
                .key,
            front_map
        );
        let accepted_bytes = rr.join(records[0].path(&swap.id));
        fs::write(&accepted_bytes, b"wrong bytes").unwrap();
        assert!(deliver(&swap, &replacement).is_err());
        assert!(depth_candidate::import(rr, rp, &swap, &replacement, &png).is_err());
        let (_, state) = open(rr, rp, &swap, target.clone()).unwrap();
        assert!(state.accepted.is_none() && state.accepted_issue.is_some());
        assert!(open_drafts(root, pid).unwrap().contains(&sibling));

        assert!(
            depth_request::prepare(rr, rp, &swap, side_depth.clone())
                .unwrap_err()
                .contains("could not be verified")
        );
        let (original_accepted, _) =
            review_pending(root, pid, &depth, &shown, &last, Decision::Accept).unwrap();

        let source_depth =
            depth_request::prepare(root, pid, &original_accepted, side_depth.clone()).unwrap();
        let (original_accepted, source_depth) =
            depth_request::save_prompt(root, pid, &original_accepted, &source_depth, p1).unwrap();
        let another = temp.path().join("another.png");
        image::RgbImage::from_pixel(60, 120, image::Rgb([14, 53, 68]))
            .save(&another)
            .unwrap();
        let original_accepted = import(root, pid, &original_accepted, &shown, &another)
            .unwrap()
            .draft;
        let with_pending =
            depth_request::prepare(root, pid, &original_accepted, side_depth.clone()).unwrap();
        assert_eq!(with_pending, source_depth);
        let changed = {
            let composition = set_stage(root, pid, &original_accepted, Stage::Composition).unwrap();
            let source_mode = set_stage(root, pid, &composition, Stage::Source).unwrap();
            let edited = save_brief(
                root,
                pid,
                &source_mode,
                BriefEdit {
                    target: "Use a different stone finish".into(),
                    include: String::new(),
                    exclude: String::new(),
                    dimensions: String::new(),
                },
            )
            .unwrap();
            let composition = set_stage(root, pid, &edited, Stage::Composition).unwrap();
            let args = json!({"projectId":pid,"id":composition.id,
                "expectedRevision":revision(&composition, pid, b"workflow"),"items":[
                {"id":target.item_id,"name":"Wall","route":"module","viewType":"wall"}]});
            submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
            let accepted = review(root, pid, &read(root, pid), Decision::Accept).unwrap();
            set_stage(root, pid, &accepted, Stage::Images).unwrap()
        };
        assert!(
            depth_request::prepare(root, pid, &changed, side_depth)
                .unwrap_err()
                .contains("earlier inputs")
        );
        let (fresh, stale) = open(root, pid, &changed, target).unwrap();
        assert_eq!((stale.count, stale.stale), (0, 4));
        assert!(import(root, pid, &changed, &shown, &next).is_err());
        let again = import(root, pid, &changed, &fresh, &first).unwrap();
        assert_eq!((again.card.count, again.card.stale), (1, 4));
        assert_eq!(
            again
                .draft
                .color_candidates
                .backup_files(root, &again.draft.id)
                .unwrap()
                .len(),
            4
        );
    }
}
