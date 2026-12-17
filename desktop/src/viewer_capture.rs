//! A Character Review capture is a historical, app-owned viewport artifact,
//! not a new model revision or an input to any production step.
use crate::{
    characters, glb, projects, raster,
    viewer_inspect::{self, same_object},
    workspace::{Revision, Slot},
};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, ImageReader, codecs::png::PngEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Metadata},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const PREFIX: &str = "viewer-capture-";
const FRAME: &str = "frame.png";
const RECEIPT: &str = "capture.json";
const MAX_CAPTURES: usize = 64;
const MAX_CARD_CHILDREN: usize = 4096;
const MAX_EDGE: u32 = 1600;
const MAX_PNG: u64 = 16 * 1024 * 1024;
// A single standard MCP image block is at most 16 MiB after base64.
const MAX_MCP_PNG: u64 = 12 * 1024 * 1024;
const MAX_RECEIPT: u64 = 8 * 1024;
const NO_CAPTURES: &str = "This character has no saved viewport captures.";
const SAVE_FAILED: &str = "Could not write this character’s viewport capture.";
pub(crate) const STALE: &str = "The selected character or saved GLB changed. Reopen Model Review.";
const UNSAFE: &str = "A saved viewport capture is incomplete, damaged or unsafe.";

type R<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub root: PathBuf,
    pub project: String,
    pub card: String,
}

impl Owner {
    fn folder(&self) -> PathBuf {
        folder(&self.card)
    }

    pub(crate) fn check(&self) -> R<()> {
        if !characters::valid_id(&self.card) {
            return Err(STALE.into());
        }
        viewer_inspect::check_card_path(
            &self.root,
            &self.project,
            &self.card,
            &self.root.join(self.folder()),
        )
        .map_err(|_| STALE.into())
    }
}

fn folder(card: &str) -> PathBuf {
    Path::new("characters").join(card)
}

fn name(id: Uuid) -> String {
    format!("{PREFIX}{id}")
}

fn parse_id(raw: &str) -> Option<Uuid> {
    if raw.len() != 36 {
        return None;
    }
    Uuid::parse_str(raw)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == raw)
}

fn parse_name(raw: &str) -> Option<Uuid> {
    parse_id(raw.strip_prefix(PREFIX)?)
}

pub(crate) fn allowed(card: &str, package: &str, file: &str) -> bool {
    characters::valid_id(card) && parse_name(package).is_some() && matches!(file, FRAME | RECEIPT)
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Source {
    pub owner: Owner,
    pub slot: Slot,
    pub revision: Revision,
}

#[derive(Clone)]
struct Member {
    path: PathBuf,
    stamp: Metadata,
}

#[derive(Clone)]
pub(crate) struct SourceSeal {
    source: Source,
    members: Vec<Member>,
}

impl Source {
    pub(crate) fn seal(self) -> R<SourceSeal> {
        let folder = self.owner.folder();
        if !characters::valid_id(&self.owner.card) {
            return Err(STALE.into());
        }
        // Read the live file identities at click time. They are rechecked
        // after costly encoding/hashing, so a byte-identical inode swap while
        // the worker is queued is not mistaken for the painted source.
        let members = [
            PathBuf::from(projects::PROJECT),
            PathBuf::from(characters::INDEX),
            folder.join(crate::workspace::INDEX),
            self.revision.path(&folder),
        ]
        .into_iter()
        .map(|path| {
            let stamp = member_stamp(&self.owner.root, &path).map_err(|_| STALE)?;
            Ok::<_, String>(Member { path, stamp })
        })
        .collect::<R<Vec<_>>>()?;
        Ok(SourceSeal {
            source: self,
            members,
        })
    }
}

fn member_stamp(root: &Path, path: &Path) -> R<Metadata> {
    projects::open_regular_member(root, path)?
        .metadata()
        .map_err(err)
}

impl SourceSeal {
    pub(crate) fn recheck(&self) -> R<()> {
        for member in &self.members {
            let stamp = member_stamp(&self.source.owner.root, &member.path).map_err(|_| STALE)?;
            if !same_object(&member.stamp, &stamp) {
                return Err(STALE.into());
            }
        }
        Ok(())
    }

    pub(crate) fn verify(&self, model: &glb::Scene) -> R<()> {
        self.recheck()?;
        let Source {
            owner,
            slot,
            revision,
        } = &self.source;
        owner.check()?;
        let review = viewer_inspect::review(&owner.root, &owner.root.join(owner.folder()))
            .map_err(|_| STALE)?;
        if review.get(*slot) != Some(revision) || !revision.verify_data(&model.bytes) {
            return Err(STALE.into());
        }
        let file = projects::open_regular_member(&owner.root, &revision.path(&owner.folder()))
            .map_err(|_| STALE)?;
        let size = file.metadata().map_err(|_| STALE)?.len();
        if size == 0 || size > glb::MAX_FILE {
            return Err(STALE.into());
        }
        let (_, hash) = projects::stream(file, io::sink(), size).map_err(|_| STALE)?;
        if hash != revision.id() {
            return Err(STALE.into());
        }
        self.recheck()
    }

    pub(crate) fn prepare(
        self,
        model: &glb::Scene,
        bgra: &[u8],
        size: (u32, u32),
        view: raster::View,
    ) -> R<Prepared> {
        self.prepare_reserved(model, bgra, size, view, Uuid::new_v4())
    }

    pub(crate) fn prepare_reserved(
        self,
        model: &glb::Scene,
        bgra: &[u8],
        size: (u32, u32),
        view: raster::View,
        id: Uuid,
    ) -> R<Prepared> {
        self.verify(model)?;
        let owner = &self.source.owner;
        let camera = Camera::from_view(view)?;
        let (png, rgba) = encode(bgra, size)?;
        self.recheck()?;
        let parent = owner.root.join(owner.folder());
        if projects::directory(&parent).map_err(|_| STALE)? != parent {
            return Err(STALE.into());
        }
        let stage = tempfile::Builder::new()
            .prefix(".viewer-capture-stage-")
            .tempdir_in(&parent)
            .map_err(|_| SAVE_FAILED)?;
        // Our only namespace edit before admission is the private stage.
        // Stamp after creating it and before scanning saved ordinals. Keep
        // those reads in the same bounded proof as the new package so that an
        // in-place changed historical receipt cannot race the next ordinal.
        let parent_stamp = parent_stamp(&parent)?;
        let relative = stage.path().strip_prefix(&owner.root).map_err(|_| STALE)?;
        let ((receipt, receipt_sha), stage_proof) =
            projects::capture_project_reads(&owner.root, || {
                let rows = all_receipts(&owner.root, &owner.card)?;
                if rows.len() >= MAX_CAPTURES {
                    return Err("This character already has 64 saved viewport captures.".into());
                }
                let ordinal = rows
                    .iter()
                    .map(|record| record.receipt.ordinal)
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or("The capture sequence is full.")?;
                let receipt = Receipt {
                    format: 1,
                    capture: id,
                    ordinal,
                    project_at_capture: owner.project.clone(),
                    card: owner.card.clone(),
                    revision: self.source.revision.id().to_owned(),
                    slot_at_capture: self.source.slot.label().into(),
                    width: size.0,
                    height: size.1,
                    camera,
                    png_bytes: png.len() as u64,
                    png_sha256: sha(&png),
                    rgba_sha256: sha(&rgba),
                };
                if !receipt.valid(&owner.card, id) {
                    return Err(UNSAFE.into());
                }
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(stage.path().join(FRAME))
                    .map_err(|_| SAVE_FAILED)?;
                f.write_all(&png)
                    .and_then(|()| f.sync_all())
                    .map_err(|_| SAVE_FAILED)?;
                projects::write_json(stage.path(), RECEIPT, &receipt, true)
                    .map_err(|_| SAVE_FAILED)?;
                projects::sync_dir(stage.path());
                let checked = read_package(&owner.root, relative, &owner.card, id)?;
                if checked.receipt != receipt {
                    return Err(UNSAFE.into());
                }
                Ok((receipt, checked.receipt_sha))
            })
            .map_err(capture_proof_error)?;
        check_parent(&parent, &parent_stamp)?;
        self.recheck()?;
        Ok(Prepared {
            source: self,
            stage,
            stage_proof,
            parent,
            parent_stamp,
            receipt,
            receipt_sha,
        })
    }
}

fn parent_stamp(path: &Path) -> R<Metadata> {
    let stamp = fs::symlink_metadata(path).map_err(|_| UNSAFE)?;
    if !projects::ordinary(&stamp) || !stamp.is_dir() {
        return Err(UNSAFE.into());
    }
    Ok(stamp)
}

fn check_parent(path: &Path, expected: &Metadata) -> R<()> {
    if !same_object(expected, &parent_stamp(path)?) {
        return Err("Saved viewport captures changed. Check the exact character again.".into());
    }
    Ok(())
}

fn capture_proof_error(error: String) -> String {
    if error == "A verified delivery input changed. Reopen Assembly." {
        UNSAFE.into()
    } else {
        error
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Camera {
    yaw: f32,
    pitch: f32,
    zoom: f32,
    pan: [f32; 2],
    bounds: [[f32; 3]; 2],
}

impl Camera {
    fn from_view(view: raster::View) -> R<Self> {
        let Some((min, max)) = view.frame else {
            return Err("Wait for the framed Material view before saving.".into());
        };
        let camera = Self {
            yaw: view.yaw,
            pitch: view.pitch,
            zoom: view.zoom,
            pan: view.pan.to_array(),
            bounds: [min.to_array(), max.to_array()],
        };
        if view.look != raster::Look::Material || !camera.valid() {
            return Err("Wait for a settled Material viewport before saving.".into());
        }
        Ok(camera)
    }

    fn valid(&self) -> bool {
        self.yaw.is_finite()
            && self.pitch.is_finite()
            && (0.35..=7.).contains(&self.zoom)
            && self.pan.iter().all(|v| v.is_finite() && v.abs() <= 3.)
            && self
                .bounds
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() <= 1e9)
            && self.bounds[0]
                .iter()
                .zip(self.bounds[1])
                .all(|(a, b)| *a <= b)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    format: u32,
    capture: Uuid,
    ordinal: u64,
    project_at_capture: String,
    card: String,
    revision: String,
    slot_at_capture: String,
    width: u32,
    height: u32,
    camera: Camera,
    png_bytes: u64,
    png_sha256: String,
    rgba_sha256: String,
}

impl Receipt {
    fn valid(&self, card: &str, id: Uuid) -> bool {
        self.format == 1
            && self.capture == id
            && !id.is_nil()
            && self.ordinal > 0
            && projects::valid_id(&self.project_at_capture)
            && self.card == card
            && characters::valid_id(card)
            && characters::valid_digest(&self.revision)
            && Slot::parse(&self.slot_at_capture).is_some()
            && dimensions((self.width, self.height)).is_some()
            && self.camera.valid()
            && (1..=MAX_PNG).contains(&self.png_bytes)
            && characters::valid_digest(&self.png_sha256)
            && characters::valid_digest(&self.rgba_sha256)
    }
}

fn dimensions((w, h): (u32, u32)) -> Option<usize> {
    if (1..=MAX_EDGE).contains(&w) && (1..=MAX_EDGE).contains(&h) {
        Some((w as usize) * (h as usize) * 4)
    } else {
        None
    }
}

fn encode(bgra: &[u8], size: (u32, u32)) -> R<(Vec<u8>, Vec<u8>)> {
    if dimensions(size) != Some(bgra.len()) || bgra.chunks_exact(4).any(|p| p[3] != 255) {
        return Err("The viewport buffer is not a supported opaque Material frame.".into());
    }
    // GPUI's cached sprite consumes BGRA. A PNG consumes straight RGBA.
    // Top-left scan order, channels, alpha and pixel size otherwise stay exact.
    let mut rgba = bgra.to_vec();
    for p in rgba.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgba, size.0, size.1, ExtendedColorType::Rgba8)
        .map_err(err)?;
    if png.len() as u64 > MAX_PNG {
        return Err("The viewport capture exceeds its PNG size limit.".into());
    }
    Ok((png, rgba))
}

pub(crate) struct Prepared {
    source: SourceSeal,
    stage: tempfile::TempDir,
    stage_proof: projects::DeliveryReads,
    parent: PathBuf,
    parent_stamp: Metadata,
    receipt: Receipt,
    receipt_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptureProof {
    pub id: Uuid,
    pub receipt_sha256: String,
    pub png_sha256: String,
}

impl CaptureProof {
    pub(crate) fn valid(&self) -> bool {
        !self.id.is_nil()
            && characters::valid_digest(&self.receipt_sha256)
            && characters::valid_digest(&self.png_sha256)
    }
}

impl Prepared {
    pub(crate) fn can_reply_to(&self, owner: &Owner, slot: &str, revision: &str) -> bool {
        &self.source.source.owner == owner
            && self.receipt.slot_at_capture == slot
            && self.receipt.revision == revision
            && self.receipt.png_bytes <= MAX_MCP_PNG
    }

    pub(crate) fn proof(&self) -> CaptureProof {
        CaptureProof {
            id: self.receipt.capture,
            receipt_sha256: self.receipt_sha.clone(),
            png_sha256: self.receipt.png_sha256.clone(),
        }
    }

    // Invoked only inside the still-current GPUI window callback, after its
    // exact painted stamp is compared again. No read/encode on the UI thread.
    pub(crate) fn publish(self) -> R<(u32, u32)> {
        self.publish_checked(|| Ok(()))
    }

    pub(crate) fn publish_checked(self, admit: impl FnOnce() -> R<()>) -> R<(u32, u32)> {
        let owner = &self.source.source.owner;
        let _catalog = projects::lease(&owner.root, ".characters.lock")?;
        self.source.recheck()?;
        self.stage_proof
            .recheck(&self.source.source.owner.root)
            .map_err(|_| UNSAFE)?;
        let to = self.parent.join(name(self.receipt.capture));
        admit()?;
        crate::production::publish_reference_folder_checked(
            self.stage.path(),
            &to,
            &self.parent_stamp,
        )
        .map_err(
            |_| "The capture could not be saved without replacing an existing or changed folder.",
        )?;
        projects::sync_dir(&self.parent);
        Ok((self.receipt.width, self.receipt.height))
    }
}

struct Record {
    path: PathBuf,
    directory: Metadata,
    receipt: Receipt,
    receipt_sha: String,
}

fn checked_directory(root: &Path, rel: &Path) -> R<Metadata> {
    projects::checked(root, rel)
        .map_err(|_| UNSAFE)?
        .filter(|m| m.is_dir())
        .ok_or_else(|| UNSAFE.into())
}

fn package_members(root: &Path, rel: &Path) -> R<Metadata> {
    let before = checked_directory(root, rel)?;
    let mut seen = [false; 2];
    for child in fs::read_dir(root.join(rel)).map_err(|_| UNSAFE)?.take(3) {
        let child = child.map_err(|_| UNSAFE)?;
        let tag = match child.file_name().to_str() {
            Some(FRAME) => &mut seen[0],
            Some(RECEIPT) => &mut seen[1],
            _ => return Err(UNSAFE.into()),
        };
        if *tag || !child.file_type().map_err(|_| UNSAFE)?.is_file() {
            return Err(UNSAFE.into());
        }
        *tag = true;
    }
    if seen != [true, true] {
        return Err(UNSAFE.into());
    }
    Ok(before)
}

fn check_package_directory(root: &Path, rel: &Path, before: &Metadata) -> R<()> {
    if !same_object(before, &checked_directory(root, rel)?) {
        return Err(UNSAFE.into());
    }
    Ok(())
}

fn read_file(root: &Path, rel: &Path, cap: u64) -> R<Vec<u8>> {
    let file = projects::open_regular_member(root, rel).map_err(|_| UNSAFE)?;
    let len = file.metadata().map_err(|_| UNSAFE)?.len();
    if len == 0 || len > cap {
        return Err(UNSAFE.into());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNSAFE)?;
    if bytes.len() as u64 != len {
        return Err(UNSAFE.into());
    }
    Ok(bytes)
}

fn read_receipt(root: &Path, path: &Path, card: &str, id: Uuid) -> R<Record> {
    let directory = package_members(root, path)?;
    let raw = read_file(root, &path.join(RECEIPT), MAX_RECEIPT)?;
    let receipt: Receipt = serde_json::from_slice(&raw).map_err(|_| UNSAFE)?;
    if !receipt.valid(card, id) {
        return Err(UNSAFE.into());
    }
    check_package_directory(root, path, &directory)?;
    Ok(Record {
        path: path.to_owned(),
        directory,
        receipt,
        receipt_sha: sha(&raw),
    })
}

fn read_package(root: &Path, path: &Path, card: &str, id: Uuid) -> R<Record> {
    read_package_bytes(root, path, card, id, MAX_PNG, None).map(|(record, _)| record)
}

fn read_package_bytes(
    root: &Path,
    path: &Path,
    card: &str,
    id: Uuid,
    png_limit: u64,
    expected_png: Option<&str>,
) -> R<(Record, Vec<u8>)> {
    let row = read_receipt(root, path, card, id)?;
    let r = &row.receipt;
    if expected_png.is_some_and(|expected| expected != r.png_sha256) {
        return Err("The saved capture does not match the expected PNG SHA-256.".into());
    }
    if r.png_bytes > png_limit {
        return Err("The saved capture exceeds the 12 MiB local MCP image limit.".into());
    }
    let png = read_file(root, &path.join(FRAME), png_limit)?;
    if png.len() as u64 != r.png_bytes || sha(&png) != r.png_sha256 {
        return Err(UNSAFE.into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(&png), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(r.width);
    limits.max_image_height = Some(r.height);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| UNSAFE)?;
    let Some(rgba) = decoded.as_rgba8() else {
        return Err(UNSAFE.into());
    };
    if rgba.dimensions() != (r.width, r.height)
        || sha(rgba.as_raw()) != r.rgba_sha256
        || rgba.pixels().any(|p| p[3] != 255)
    {
        return Err(UNSAFE.into());
    }
    check_package_directory(root, path, &row.directory)?;
    Ok((row, png))
}

fn packages(root: &Path, card: &str) -> R<Vec<(Uuid, PathBuf)>> {
    if !characters::valid_id(card) {
        return Err(UNSAFE.into());
    }
    let relative = folder(card);
    match projects::checked(root, &relative).map_err(|_| UNSAFE)? {
        None => return Ok(vec![]),
        Some(meta) if meta.is_dir() => (),
        _ => return Err(UNSAFE.into()),
    }
    let mut found = Vec::new();
    for (index, child) in fs::read_dir(root.join(&relative))
        .map_err(|_| UNSAFE)?
        .enumerate()
    {
        if index >= MAX_CARD_CHILDREN {
            return Err("The character storage has too many entries to check safely.".into());
        }
        let child = child.map_err(|_| UNSAFE)?;
        let label = child.file_name();
        if let Some(label) = label.to_str().filter(|name| name.starts_with(PREFIX)) {
            let id = parse_name(label).ok_or(UNSAFE)?;
            if found.len() >= MAX_CAPTURES || !child.file_type().map_err(|_| UNSAFE)?.is_dir() {
                return Err(UNSAFE.into());
            }
            found.push((id, relative.join(name(id))));
        }
    }
    Ok(found)
}

fn all_receipts(root: &Path, card: &str) -> R<Vec<Record>> {
    let mut seen = std::collections::BTreeSet::new();
    packages(root, card)?
        .into_iter()
        .map(|(id, dir)| {
            let record = read_receipt(root, &dir, card, id)?;
            if !seen.insert(record.receipt.ordinal) {
                return Err(UNSAFE.into());
            }
            Ok(record)
        })
        .collect()
}

pub(crate) fn backup_files(root: &Path, card: &str) -> R<Vec<(PathBuf, String)>> {
    let rows = all_receipts(root, card)?;
    let mut paths = Vec::with_capacity(rows.len() * 2);
    for record in rows {
        let image = record.path.join(FRAME);
        if member_stamp(root, &image).map_err(|_| UNSAFE)?.len() != record.receipt.png_bytes {
            return Err(UNSAFE.into());
        }
        // Backup/restore streams these exact expected hashes. Decoding all
        // historical PNGs on every Project::open would be unnecessary.
        paths.push((record.path.join(RECEIPT), record.receipt_sha));
        paths.push((image, record.receipt.png_sha256));
    }
    Ok(paths)
}

pub(crate) struct Opened {
    owner: Owner,
    id: Uuid,
    stamp: projects::DeliveryReads,
    parent: Metadata,
    receipt_sha: String,
}

pub(crate) fn latest(owner: Owner) -> R<Opened> {
    verify_capture(owner, Target::Latest, MAX_PNG).map(|(opened, _, _)| opened)
}

enum Target<'a> {
    Latest,
    Exact { id: Uuid, expected_png: &'a str },
}

fn verify_capture(
    owner: Owner,
    target: Target<'_>,
    png_limit: u64,
) -> R<(Opened, Receipt, Vec<u8>)> {
    owner.check()?;
    let folder = owner.root.join(owner.folder());
    let parent = projects::checked(&owner.root, &owner.folder())
        .map_err(|_| UNSAFE)?
        .ok_or(NO_CAPTURES)?;
    if !parent.is_dir() {
        return Err(UNSAFE.into());
    }
    let ((row, png), stamp) = projects::capture_project_reads(&owner.root, || {
        // Pin the live project/card as well as both saved members. The
        // original project and slot in the receipt are historical data only.
        owner.check()?;
        match target {
            Target::Latest => {
                let last = all_receipts(&owner.root, &owner.card)?
                    .into_iter()
                    .max_by_key(|r| r.receipt.ordinal)
                    .ok_or(NO_CAPTURES)?;
                let (checked, png) = read_package_bytes(
                    &owner.root,
                    &last.path,
                    &owner.card,
                    last.receipt.capture,
                    png_limit,
                    None,
                )?;
                if last.receipt_sha != checked.receipt_sha {
                    return Err(UNSAFE.into());
                }
                Ok((checked, png))
            }
            Target::Exact { id, expected_png } => read_package_bytes(
                &owner.root,
                &owner.folder().join(name(id)),
                &owner.card,
                id,
                png_limit,
                Some(expected_png),
            ),
        }
    })
    .map_err(capture_proof_error)?;
    check_parent(&folder, &parent)?;
    Ok((
        Opened {
            owner,
            id: row.receipt.capture,
            stamp,
            parent,
            receipt_sha: row.receipt_sha,
        },
        row.receipt,
        png,
    ))
}

impl Opened {
    pub(crate) fn recheck(&self) -> R<()> {
        self.stamp.recheck(&self.owner.root).map_err(|_| UNSAFE)?;
        check_parent(&self.owner.root.join(self.owner.folder()), &self.parent)
    }

    pub(crate) fn path_for_dispatch(&self) -> R<PathBuf> {
        self.recheck()?;
        Ok(self
            .owner
            .root
            .join(self.owner.folder())
            .join(name(self.id))
            .join(FRAME))
    }
}

// Only the already reserved capture ID is admissible. This does not inspect
// the latest row, nor does a saved historical receipt authorize a live view.
pub(crate) fn verify_reservation(
    owner: Owner,
    slot: &str,
    revision: &str,
    expected: &CaptureProof,
) -> R<Option<Opened>> {
    owner.check()?;
    if !expected.valid() || Slot::parse(slot).is_none() || !characters::valid_digest(revision) {
        return Err(UNSAFE.into());
    }
    let path = owner.folder().join(name(expected.id));
    if projects::checked(&owner.root, &path)
        .map_err(|_| UNSAFE)?
        .is_none()
    {
        return Ok(None);
    }
    let project = owner.project.clone();
    let (opened, receipt, _) = verify_capture(
        owner,
        Target::Exact {
            id: expected.id,
            expected_png: &expected.png_sha256,
        },
        MAX_MCP_PNG,
    )?;
    if opened.receipt_sha != expected.receipt_sha256
        || receipt.project_at_capture != project
        || receipt.slot_at_capture != slot
        || receipt.revision != revision
    {
        return Err(UNSAFE.into());
    }
    Ok(Some(opened))
}

pub(crate) struct McpCapture {
    proof: Opened,
    receipt: Receipt,
    png: Option<Vec<u8>>,
}

pub(crate) fn verify_for_mcp(owner: Owner, exact: Option<(&str, &str)>) -> R<McpCapture> {
    let target = match exact {
        None => Target::Latest,
        Some((id, expected_png)) => {
            let id = parse_id(id).ok_or("Pass a canonical saved capture ID.")?;
            if !characters::valid_digest(expected_png) {
                return Err("Pass the exact lowercase 64-character PNG SHA-256.".into());
            }
            Target::Exact { id, expected_png }
        }
    };
    let (proof, receipt, png) = verify_capture(owner, target, MAX_MCP_PNG).map_err(|error| {
        if error == STALE {
            "The scoped project or Character card could not be verified.".into()
        } else {
            error
        }
    })?;
    Ok(McpCapture {
        proof,
        receipt,
        png: exact.is_some().then_some(png),
    })
}

impl McpCapture {
    pub(crate) fn metadata(&self) -> serde_json::Value {
        let origin = &self.receipt;
        serde_json::json!({
            "scope":"savedCharacterViewportCapture",
            "projectId":self.proof.owner.project,
            "characterId":self.proof.owner.card,
            "captureId":origin.capture,
            "ordinal":origin.ordinal,
            "width":origin.width,
            "height":origin.height,
            "pngBytes":origin.png_bytes,
            "pngSha256":origin.png_sha256,
            "mimeType":"image/png",
            "origin":{
                "projectId":origin.project_at_capture,
                "slot":origin.slot_at_capture,
                "revisionSha256":origin.revision,
            },
        })
    }

    pub(crate) fn png(&self) -> Option<&[u8]> {
        self.png.as_deref()
    }

    pub(crate) fn recheck(&self) -> R<()> {
        self.proof.recheck()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{assets_catalog::tests::triangle, workspace::Review};
    use glam::{Vec2, Vec3};

    const BGRA: [u8; 16] = [
        2, 3, 240, 255, 220, 4, 7, 255, 8, 201, 9, 255, 21, 22, 23, 255,
    ];
    const RGBA: [u8; 16] = [
        240, 3, 2, 255, 7, 4, 220, 255, 9, 201, 8, 255, 23, 22, 21, 255,
    ];

    fn view() -> raster::View {
        raster::View {
            look: raster::Look::Material,
            yaw: 0.2,
            pitch: -0.3,
            zoom: 1.2,
            pan: Vec2::new(-0.1, 0.05),
            frame: Some((Vec3::new(0., 0., 0.), Vec3::new(1., 1., 0.1))),
        }
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        lib: projects::Library,
        project: projects::Project,
        source: Source,
        model: glb::Scene,
        decoy: String,
    }

    fn seed() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("data"));
        let project = lib.create("Example capture project").unwrap();
        let root = &project.root;
        let cat = characters::Catalog::open(root)
            .unwrap()
            .create(root, "Same name")
            .unwrap()
            .create(root, "Same name")
            .unwrap();
        let a = &cat.entries[0];
        let b = &cat.entries[1];
        let bytes = triangle(1.);
        let (review, slot) = Review::default()
            .stage(&a.path(root), "same.glb", &bytes)
            .unwrap();
        Review::default()
            .stage(&b.path(root), "same.glb", &bytes)
            .unwrap();
        let revision = review.current.unwrap();
        let model = glb::parse_staged_bytes("same.glb".into(), bytes).unwrap();
        let source = Source {
            owner: Owner {
                root: root.clone(),
                project: project.info.id.clone(),
                card: a.id.clone(),
            },
            revision,
            slot,
        };
        Fixture {
            _temp: temp,
            lib,
            project,
            model,
            source,
            decoy: b.id.clone(),
        }
    }

    fn prepared(f: &Fixture) -> Prepared {
        f.source
            .clone()
            .seal()
            .unwrap()
            .prepare(&f.model, &BGRA, (2, 2), view())
            .unwrap()
    }

    fn saved_paths(f: &Fixture) -> Vec<(Uuid, PathBuf)> {
        packages(&f.source.owner.root, &f.source.owner.card).unwrap()
    }

    fn no_stages(f: &Fixture) -> bool {
        fs::read_dir(f.source.owner.root.join(f.source.owner.folder()))
            .unwrap()
            .all(|e| {
                !e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".viewer-capture-stage-")
            })
    }

    #[test]
    fn png_uses_the_exact_bgra_scan_order_and_only_swaps_red_and_blue() {
        let (png, rgba) = encode(&BGRA, (2, 2)).unwrap();
        assert_eq!(rgba, RGBA);
        let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.as_raw(), &RGBA);
        assert!(encode(&BGRA, (1, 2)).is_err());
        let mut wrong = BGRA;
        wrong[7] = 0;
        assert!(encode(&wrong, (2, 2)).is_err());
    }

    #[test]
    fn save_is_atomic_historical_exact_and_portable_without_advancing_review() {
        let f = seed();
        let owner = &f.source.owner;
        let folder = owner.root.join(owner.folder());
        let index = fs::read(folder.join(crate::workspace::INDEX)).unwrap();
        let catalog = fs::read(owner.root.join(characters::INDEX)).unwrap();
        assert!(latest(owner.clone()).is_err());
        let one = prepared(&f);
        // The two independently verified outputs are still private.
        assert!(saved_paths(&f).is_empty());
        assert_eq!(one.publish().unwrap(), (2, 2));
        let older = latest(owner.clone()).unwrap();
        let old_path = older.path_for_dispatch().unwrap();
        let two = prepared(&f);
        assert_eq!(two.receipt.ordinal, 2);
        let latest_id = two.receipt.capture;
        two.publish().unwrap();
        assert!(
            older.path_for_dispatch().is_err(),
            "a pending latest Open cannot substitute an earlier receipt"
        );
        let fresh = latest(owner.clone()).unwrap().path_for_dispatch().unwrap();
        assert_ne!(old_path, fresh);
        assert_eq!(fresh, folder.join(name(latest_id)).join(FRAME));
        assert_eq!(fs::read(&fresh).unwrap(), fs::read(&old_path).unwrap());
        assert!(
            latest(Owner {
                card: f.decoy.clone(),
                ..owner.clone()
            })
            .is_err()
        );
        let archive = f.lib.backup(&f.project, None).unwrap();
        let clone = f.lib.restore(&archive).unwrap();
        let foreign = Owner {
            root: clone.root.clone(),
            ..owner.clone()
        };
        assert!(latest(foreign.clone()).is_err());
        let bound = Owner {
            project: clone.info.id,
            ..foreign
        };
        let clone_png = latest(bound.clone()).unwrap().path_for_dispatch().unwrap();
        assert_eq!(fs::read(&fresh).unwrap(), fs::read(&clone_png).unwrap());
        let proof = clone_png.with_file_name(RECEIPT);
        let receipt_bytes = fs::read(&proof).unwrap();
        assert_eq!(
            receipt_bytes,
            fs::read(fresh.with_file_name(RECEIPT)).unwrap()
        );
        let archive_proof: Receipt = serde_json::from_slice(&receipt_bytes).unwrap();
        assert_eq!(archive_proof.project_at_capture, owner.project);
        let source = Source {
            owner: bound.clone(),
            ..f.source.clone()
        };
        let new = source
            .seal()
            .unwrap()
            .prepare(&f.model, &BGRA, (2, 2), view())
            .unwrap();
        assert_eq!(new.receipt.project_at_capture, bound.project);
        assert_eq!(new.receipt.ordinal, 3);
        new.publish().unwrap();
        assert_eq!(receipt_bytes, fs::read(&proof).unwrap());

        assert_eq!(
            fs::read(folder.join(crate::workspace::INDEX)).unwrap(),
            index
        );
        assert_eq!(
            fs::read(owner.root.join(characters::INDEX)).unwrap(),
            catalog
        );
        assert!(no_stages(&f));
    }

    #[test]
    fn stale_and_damaged_latest_refuse_without_overwrite_or_fallback() {
        let f = seed();
        let root = &f.source.owner.root;
        let dir = root.join(f.source.owner.folder());
        let source = f.source.revision.path(&dir);
        let before = fs::read(&source).unwrap();
        let live = f.source.clone().seal().unwrap();
        let saved = source.with_extension("held");
        fs::rename(&source, &saved).unwrap();
        fs::write(&source, &before).unwrap();
        assert!(live.prepare(&f.model, &BGRA, (2, 2), view()).is_err());
        assert!(saved_paths(&f).is_empty() && no_stages(&f));
        fs::remove_file(saved).unwrap();
        let staged = prepared(&f);
        let mut wrong = before.clone();
        *wrong.last_mut().unwrap() ^= 1;
        fs::write(&source, wrong).unwrap();
        assert!(staged.publish().is_err());
        assert!(saved_paths(&f).is_empty() && no_stages(&f));
        fs::write(&source, before).unwrap();

        prepared(&f).publish().unwrap();
        prepared(&f).publish().unwrap();
        let open = latest(f.source.owner.clone()).unwrap();
        let path = open.path_for_dispatch().unwrap();
        let image = fs::read(&path).unwrap();
        let receipt = path.with_file_name(RECEIPT);
        let raw = fs::read(&receipt).unwrap();
        fs::write(&path, b"bad").unwrap();
        assert!(open.path_for_dispatch().is_err());
        assert!(latest(f.source.owner.clone()).is_err());
        fs::write(&path, image).unwrap();
        fs::write(&receipt, b"{malformed").unwrap();
        assert!(latest(f.source.owner.clone()).is_err());
        fs::write(&receipt, raw).unwrap();

        let target = prepared(&f);
        let conflict = target.parent.join(name(target.receipt.capture));
        fs::create_dir(&conflict).unwrap();
        fs::write(conflict.join(FRAME), b"foreign sentinel").unwrap();
        assert!(target.publish().is_err());
        assert_eq!(fs::read(conflict.join(FRAME)).unwrap(), b"foreign sentinel");
        assert!(no_stages(&f));
    }
}
