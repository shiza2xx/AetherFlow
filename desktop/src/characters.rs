//! The native character catalog. Every card owns a separate review workspace.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

pub(crate) mod lifecycle;
mod source_add;
pub(crate) use source_add::{GallerySourceAdd, add_gallery_source};

pub(crate) const INDEX: &str = "characters.json";
const MAX_INDEX: u64 = 512 * 1024;
const MAX_IMAGE: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    References,
    Model,
    Review,
    Export,
}
impl Stage {
    pub const WORKFLOW: [Self; 3] = [Self::References, Self::Model, Self::Review];
    pub fn label(self) -> &'static str {
        match self {
            Self::References => "01  References",
            Self::Model => "02  Model",
            Self::Review => "03  Review",
            Self::Export => "04  Export",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub name: String,
    id: String,
    extension: String,
}
impl Reference {
    pub fn source(&self, dir: &Path) -> PathBuf {
        dir.join("references")
            .join(format!("{}.{}", self.id, self.extension))
    }
    pub fn digest(&self) -> &str {
        &self.id
    }
    pub fn thumb(&self, dir: &Path) -> PathBuf {
        dir.join("references")
            .join(format!("{}.preview.png", self.id))
    }
    fn valid(&self) -> bool {
        valid_digest(&self.id)
            && matches!(self.extension.as_str(), "png" | "jpg" | "webp" | "gif")
            && valid_label(&self.name, 160)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exported {
    pub revision: String,
    pub filename: String,
}

/// Durable idempotency receipt for the two-manifest Planner handoff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlannerOrigin {
    pub project_id: String,
    pub task_id: crate::plan::Id,
    pub concept_id: String,
    pub image_sha256: String,
    pub preview_sha256: String,
    pub requested_name: String,
}
impl PlannerOrigin {
    fn valid(&self) -> bool {
        crate::projects::valid_id(&self.project_id)
            && self.task_id > 0
            && crate::gallery::valid_concept_id(&self.concept_id)
            && valid_digest(&self.image_sha256)
            && valid_digest(&self.preview_sha256)
            && valid_label(&self.requested_name, 64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Character {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_create_key: Option<String>,
    pub stage: Stage,
    pub references: Vec<Reference>,
    pub exported: Option<Exported>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) planner_origin: Option<PlannerOrigin>,
    #[serde(default, skip_serializing_if = "lifecycle::Lifecycle::initial")]
    lifecycle: lifecycle::Lifecycle,
}
impl Character {
    pub(crate) fn generation(&self) -> u64 { self.lifecycle.generation() }

    pub fn is_approved(&self, review: &crate::workspace::Review) -> bool {
        review.candidate.is_none()
            && review.current.as_ref().is_some_and(|r| {
                self.approved.as_deref() == Some(r.id())
                    || self
                        .exported
                        .as_ref()
                        .is_some_and(|old| old.revision == r.id())
            })
    }
    pub fn export_ready(&self, review: &crate::workspace::Review) -> bool {
        !self.references.is_empty() && self.is_approved(review)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        root.join("characters").join(&self.id)
    }
    pub fn preview_path(&self, root: &Path, revision: &str) -> PathBuf {
        self.path(root).join(format!("preview-{revision}.png"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub active: Option<String>,
    pub entries: Vec<Character>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    catalog: Catalog,
}

fn valid_description(s: &str) -> bool {
    s.encode_utf16().count() <= 4000
        && !s.chars().any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
}

pub fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn valid_label(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= limit && !s.chars().any(|c| c.is_control())
}
pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("character-")
        .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Resolve an explicit local card ID without accepting paths or names.
pub(crate) fn check_link_target(root: &Path, id: &str) -> Result<Catalog, String> {
    if !valid_id(id) {
        return Err("Provide an exact character card ID.".into());
    }
    let file = crate::projects::open_regular_member(root, Path::new(INDEX))?;
    let catalog = Catalog::from_stream(file)?;
    if catalog.get(id).is_none() {
        return Err(if catalog.entry(id).is_some() {
            "Character is archived. Restore it before editing."
        } else {
            "Character no longer exists in this project."
        }
        .into());
    }
    let dir = Path::new("characters").join(id);
    if !crate::projects::checked(root, &dir)?.is_some_and(|m| m.is_dir()) {
        return Err("The linked character folder is missing.".into());
    }
    Ok(catalog)
}

/// Used with the producer's lease held. Lifecycle commits hold the same
/// producer leases, so an active card cannot become archived mid-commit.
pub(crate) fn require_active_managed_folder(dir: &Path) -> Result<(), String> {
    let Some(parent) = dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|x| x == "characters"))
    else {
        return Ok(());
    };
    let Some(root) = parent.parent() else {
        return Ok(());
    };
    if crate::projects::checked(root, Path::new(crate::projects::PROJECT))?.is_none() {
        // Standalone/test workspaces have no native project lifecycle.
        return Ok(());
    }
    let id = dir
        .file_name()
        .and_then(|id| id.to_str())
        .ok_or("Invalid character folder.")?;
    check_link_target(root, id)?;
    Ok(())
}

impl Catalog {
    pub fn open(root: &Path) -> Result<Self, String> {
        let file = match File::open(root.join(INDEX)) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Cannot open character catalog: {e}")),
        };
        Self::from_stream(file)
    }

    pub(crate) fn from_stream(file: impl Read) -> Result<Self, String> {
        let mut bytes = Vec::new();
        file.take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read character catalog: {e}"))?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Character catalog exceeds its current size limit.".into());
        }
        let m: Manifest = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Cannot read character catalog: {e}"))?;
        if m.format != 1 {
            return Err("Unsupported character catalog format.".into());
        }
        let mut ids = std::collections::HashSet::new();
        let mut planner_origins = std::collections::HashSet::new();
        let mut create_keys = std::collections::HashSet::new();
        for c in &m.catalog.entries {
            if !valid_id(&c.id)
                || !ids.insert(&c.id)
                || !valid_label(&c.name, 64)
                || c.description.as_deref().is_some_and(|s| !valid_description(s))
                || c.native_create_key.as_deref().is_some_and(|key| {
                    !valid_digest(key) || !create_keys.insert(key) || c.planner_origin.is_some()
                })
                || !c.lifecycle.valid()
                || c.references.len() > 40
                || !c.references.iter().all(Reference::valid)
                || c.approved.as_ref().is_some_and(|id| !valid_digest(id))
                || c.planner_origin.as_ref().is_some_and(|origin| {
                    !origin.valid() || !planner_origins.insert(origin.task_id)
                })
                || c.exported
                    .as_ref()
                    .is_some_and(|e| !valid_digest(&e.revision) || !valid_label(&e.filename, 160))
            {
                return Err("Invalid character catalog entry.".into());
            }
        }
        if m.catalog
            .active
            .as_ref()
            .is_some_and(|id| m.catalog.get(id).is_none())
        {
            return Err("Character catalog points to a missing or archived card.".into());
        }
        Ok(m.catalog)
    }
    pub fn get(&self, id: &str) -> Option<&Character> {
        self.entry(id).filter(|c| !c.lifecycle.archived())
    }
    pub(crate) fn archived_entries(&self) -> impl Iterator<Item = &Character> {
        self.entries.iter().filter(|c| c.lifecycle.archived())
    }

    pub(crate) fn active_entries(&self) -> impl Iterator<Item = &Character> {
        self.entries.iter().filter(|c| !c.lifecycle.archived())
    }

    pub fn selected(&self) -> Option<&Character> {
        self.active.as_deref().and_then(|id| self.get(id))
    }

    fn lock(&self, root: &Path) -> Result<File, String> {
        fs::create_dir_all(root).map_err(|e| format!("Cannot create character catalog: {e}"))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(".characters.lock"))
            .map_err(|e| format!("Cannot open catalog lock: {e}"))?;
        lock.try_lock()
            .map_err(|e| format!("Character catalog is busy: {e}"))?;
        if Self::open(root)? != *self {
            return Err("Character catalog changed in another instance. Reopen AetherFlow.".into());
        }
        Ok(lock)
    }

    fn write(&self, root: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&Manifest {
            format: 1,
            catalog: self.clone(),
        })
        .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Character catalog exceeds its current size limit.".into());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(root)
            .map_err(|e| format!("Cannot prepare catalog save: {e}"))?;
        tmp.write_all(&bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| format!("Cannot write catalog: {e}"))?;
        tmp.persist(root.join(INDEX))
            .map_err(|e| format!("Cannot publish catalog: {}", e.error))?;
        #[cfg(unix)]
        {
            let _ = File::open(root).and_then(|d| d.sync_all());
        }
        Ok(())
    }

    fn replace(self, previous: &Self, root: &Path) -> Result<Self, String> {
        if self == *previous {
            return Ok(self);
        }
        let _lock = previous.lock(root)?;
        self.write(root)?;
        Ok(self)
    }

    pub fn create(&self, root: &Path, name: &str) -> Result<Self, String> {
        let name = name.trim();
        if !valid_label(name, 64) {
            return Err("Use a character name of 1–64 visible characters.".into());
        }
        let _lock = self.lock(root)?;
        self.append_empty(root, name, None, None, true).map(|(next, _)| next)
    }

    /// The project-wide MCP session can file a card but never select it.
    /// The saved receipt and card are one atomic index replacement.
    pub(crate) fn create_scoped(
        root: &Path,
        expected_project: &str,
        name: &str,
        description: Option<&str>,
        receipt: &str,
    ) -> Result<(Character, bool), String> {
        let name = name.trim();
        if !valid_label(name, 64) {
            return Err("Use a character name of 1–64 visible characters.".into());
        }
        if description.is_some_and(|s| !valid_description(s)) {
            return Err("Use a description of at most 4000 UTF-16 units without unsupported control characters.".into());
        }
        if !valid_digest(receipt) {
            return Err("Invalid Character creation receipt.".into());
        }
        let description = description.filter(|s| !s.is_empty());
        let (resolved, info) = crate::projects::inspect_project(root)?;
        if resolved != root || info.id != expected_project {
            return Err("The requested project does not match this session.".into());
        }
        let folder = Path::new("characters");
        if crate::projects::checked(root, folder)?.is_some_and(|m| !m.is_dir()) {
            return Err("Character storage is not a regular directory.".into());
        }
        let index = Path::new(INDEX);
        if crate::projects::checked(root, index)?.is_some_and(|m| !m.is_file()) {
            return Err("Character catalog is not a regular file.".into());
        }
        let _lock = crate::projects::lease(root, ".characters.lock")?;
        let (current_root, info) = crate::projects::inspect_project(root)?;
        if current_root != root || info.id != expected_project {
            return Err("The requested project does not match this session.".into());
        }
        let catalog = match crate::projects::checked(root, index)? {
            Some(_) => Self::from_stream(crate::projects::open_regular_member(root, index)?)?,
            None => Self::default(),
        };
        if let Some(card) = catalog.entries.iter().find(|c| c.native_create_key.as_deref() == Some(receipt)) {
            if card.name != name || card.description.as_deref() != description {
                return Err("This creation key already belongs to different Character inputs.".into());
            }
            if card.lifecycle.archived() {
                return Err("This creation key belongs to an archived Character. Restore it rather than creating a duplicate.".into());
            }
            if !crate::projects::checked(root, &folder.join(&card.id))?.is_some_and(|m| m.is_dir()) {
                return Err("The existing Character folder is missing or unsafe.".into());
            }
            return Ok((card.clone(), false));
        }
        let (_, card) = catalog.append_empty(root, name, description, Some(receipt), false)?;
        Ok((card, true))
    }

    fn append_empty(
        &self,
        root: &Path,
        name: &str,
        description: Option<&str>,
        receipt: Option<&str>,
        select: bool,
    ) -> Result<(Self, Character), String> {
        if self.entries.len() >= 200 {
            return Err("This catalog can contain up to 200 characters.".into());
        }
        let storage = Path::new("characters");
        let folder = root.join(storage);
        match crate::projects::checked(root, storage)? {
            Some(meta) if meta.is_dir() => (),
            Some(_) => return Err("Character storage is not a regular directory.".into()),
            None => fs::create_dir(&folder).map_err(|e| format!("Cannot create character storage: {e}"))?,
        }
        let dir = tempfile::Builder::new()
            .prefix("character-")
            .rand_bytes(6)
            .tempdir_in(&folder)
            .map_err(|e| format!("Cannot create character: {e}"))?;
        let id = dir.path().file_name().and_then(|x| x.to_str())
            .filter(|id| valid_id(id))
            .ok_or("Cannot create character ID.")?.to_owned();
        if self.entry(&id).is_some() {
            return Err("Character ID is already in use. Retry creation.".into());
        }
        let mut next = self.clone();
        if select {
            next.active = Some(id.clone());
        }
        let card = Character {
            id,
            name: name.to_owned(),
            description: description.map(str::to_owned),
            native_create_key: receipt.map(str::to_owned),
            stage: Stage::References,
            references: vec![],
            exported: None,
            approved: None,
            planner_origin: None,
            lifecycle: Default::default(),
        };
        next.entries.push(card.clone());
        #[cfg(unix)]
        File::open(&folder).and_then(|f| f.sync_all())
            .map_err(|_| "Cannot finish preparing Character storage.")?;
        next.write(root)?;
        let _ = dir.keep();
        Ok((next, card))
    }

    pub fn select(&self, root: &Path, id: &str) -> Result<Self, String> {
        let item = self.get(id).ok_or("That character does not exist.")?;
        if !item.path(root).is_dir() {
            return Err("That character's local model folder is missing.".into());
        }
        let mut next = self.clone();
        next.active = Some(id.to_owned());
        next.replace(self, root)
    }

    pub fn stage(&self, root: &Path, id: &str, stage: Stage) -> Result<Self, String> {
        let mut next = self.clone();
        next.entries
            .iter_mut()
            .find(|c| c.id == id && !c.lifecycle.archived())
            .ok_or("That character does not exist or is archived.")?
            .stage = stage;
        next.replace(self, root)
    }

    pub fn approve(&self, root: &Path, id: &str, revision: &str) -> Result<Self, String> {
        if !valid_digest(revision) {
            return Err("Invalid revision for approval.".into());
        }
        let mut next = self.clone();
        let card = next
            .entries
            .iter_mut()
            .find(|c| c.id == id && !c.lifecycle.archived())
            .ok_or("That character does not exist or is archived.")?;
        card.approved = Some(revision.to_owned());
        next.replace(self, root)
    }

    pub fn mark_export(
        &self,
        root: &Path,
        id: &str,
        revision: &str,
        filename: &str,
    ) -> Result<Self, String> {
        let mut next = self.clone();
        let c = next
            .entries
            .iter_mut()
            .find(|c| c.id == id && !c.lifecycle.archived())
            .ok_or("That character does not exist or is archived.")?;
        c.exported = Some(Exported {
            revision: revision.to_owned(),
            filename: filename
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect(),
        });
        next.replace(self, root)
    }

    pub(crate) fn planner_card_for(&self, task_id: crate::plan::Id) -> Option<&Character> {
        self.entries.iter().find(|c| {
            c.planner_origin
                .as_ref()
                .is_some_and(|p| p.task_id == task_id)
        })
    }

    /// Publish the new character only after its verified reference is present.
    /// The receipt lives in this same atomic manifest: a retry can recover the
    /// exact card even if saving the separate Planner board was interrupted.
    pub(crate) fn create_planned(
        &self,
        root: &Path,
        origin: PlannerOrigin,
        source: &crate::gallery::AssetReference,
        select: bool,
    ) -> Result<(Self, String, bool), String> {
        if !origin.valid() {
            return Err("Use a character name of 1–64 visible characters.".into());
        }
        if origin.concept_id != source.concept_id
            || origin.image_sha256 != source.image.sha256
            || origin.preview_sha256 != source.preview_sha256
        {
            return Err("The verified source does not match the confirmed creation.".into());
        }
        if let Some(card) = self.planner_card_for(origin.task_id) {
            if card.planner_origin.as_ref() != Some(&origin) {
                return Err("A character was already created for this task with different inputs. Link that card explicitly; no new card was created.".into());
            }
            let id = card.id.clone();
            let (catalog, _) = self.adopt_planner_source(root, &id, source, false, select)?;
            return Ok((catalog, id, false));
        }
        let bytes = verified_gallery_bytes(root, source)?;
        let (reference, bytes, thumb) = decode_reference(bytes, &source.image.name)?;
        if reference.digest() != origin.image_sha256
            || reference.extension != source.image.extension
        {
            return Err("The transferred bytes do not match the verified Gallery source.".into());
        }

        let _lock = self.lock(root)?;
        if self.entries.len() >= 200 {
            return Err("This catalog can contain up to 200 characters.".into());
        }
        let folder = root.join("characters");
        if let Some(meta) = crate::projects::checked(root, Path::new("characters"))? {
            if !meta.is_dir() {
                return Err("Character storage is not a regular directory.".into());
            }
        } else {
            fs::create_dir(&folder).map_err(|e| e.to_string())?;
        }
        let dir = tempfile::Builder::new()
            .prefix("character-")
            .rand_bytes(6)
            .tempdir_in(&folder)
            .map_err(|e| format!("Cannot prepare a new character: {e}"))?;
        let id = dir
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|id| valid_id(id))
            .ok_or("Cannot create character ID.")?
            .to_owned();
        fs::create_dir(dir.path().join("references")).map_err(|e| e.to_string())?;
        persist_new(&reference.source(dir.path()), &bytes)?;
        save_preview(&reference.thumb(dir.path()), &thumb)?;
        #[cfg(unix)]
        for path in [
            dir.path().join("references"),
            dir.path().to_path_buf(),
            folder,
        ] {
            File::open(path)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
        }
        let mut next = self.clone();
        if select {
            next.active = Some(id.clone());
        }
        next.entries.push(Character {
            id: id.clone(),
            name: origin.requested_name.clone(),
            description: None,
            native_create_key: None,
            stage: Stage::References,
            references: vec![reference],
            exported: None,
            approved: None,
            planner_origin: Some(origin),
            lifecycle: Default::default(),
        });
        next.write(root)?;
        let _ = dir.keep();
        Ok((next, id, true))
    }

    /// One manifest commit adopts the exact verified original. A GUI handoff
    /// also selects the card; an MCP handoff leaves selection alone.
    pub(crate) fn adopt_planner_source(
        &self,
        root: &Path,
        id: &str,
        source: &crate::gallery::AssetReference,
        allow_new: bool,
        select: bool,
    ) -> Result<(Self, bool), String> {
        let _lock = self.lock(root)?;
        let mut next = self.clone();
        let card = next
            .entries
            .iter_mut()
            .find(|c| c.id == id && !c.lifecycle.archived())
            .ok_or("The linked character is missing or archived.")?;
        let rel = Path::new("characters").join(id).join("references");
        let dir = root.join(&rel);
        let bytes = verified_gallery_bytes(root, source)?;
        let len = bytes.len() as u64;
        let digest = source.image.sha256.clone();
        let mut added = false;
        if let Some(existing) = card.references.iter().find(|r| r.digest() == digest) {
            let existing_path = existing.source(&card.path(root));
            let f = crate::projects::open_regular_member(
                root,
                existing_path
                    .strip_prefix(root)
                    .map_err(|_| "Invalid character reference path.")?,
            )?;
            let n = f.metadata().map_err(|e| e.to_string())?.len();
            if n != len || crate::projects::stream(f, std::io::sink(), n)?.1 != digest {
                return Err(
                    "The character's existing reference does not match the saved hash.".into(),
                );
            }
        } else {
            if !allow_new {
                return Err("The production route already uses a different source. No references were changed.".into());
            }
            if card.references.len() >= 40 {
                return Err("Up to 40 references per character are supported.".into());
            }
            let (reference, bytes, thumb) = decode_reference(bytes, &source.image.name)?;
            if reference.digest() != digest || reference.extension != source.image.extension {
                return Err(
                    "The transferred bytes do not match the verified Gallery source.".into(),
                );
            }
            let original = reference.source(&card.path(root));
            let preview = reference.thumb(&card.path(root));
            if let Some(meta) = crate::projects::checked(root, &rel)? {
                if !meta.is_dir() {
                    return Err(
                        "Character references must be stored in a regular directory.".into(),
                    );
                }
            } else {
                fs::create_dir(&dir).map_err(|e| format!("Cannot create reference folder: {e}"))?;
            }
            persist_new(&original, &bytes)?;
            let f = crate::projects::open_regular_member(
                root,
                original
                    .strip_prefix(root)
                    .map_err(|_| "Invalid character reference path.")?,
            )?;
            let n = f.metadata().map_err(|e| e.to_string())?.len();
            if n != len || crate::projects::stream(f, std::io::sink(), n)?.1 != digest {
                return Err(
                    "Existing character storage does not match the verified source bytes.".into(),
                );
            }
            let preview_member = preview
                .strip_prefix(root)
                .map_err(|_| "Invalid preview path.")?;
            crate::projects::checked(root, preview_member)?;
            save_preview(&preview, &thumb)?;
            crate::projects::open_regular_member(root, preview_member)?;
            card.references.push(reference);
            added = true;
        }
        if select {
            next.active = Some(id.to_owned());
        }
        if next != *self {
            next.write(root)?;
        }
        Ok((next, added))
    }

    pub fn import_reference(&self, root: &Path, id: &str, path: &Path) -> Result<Self, String> {
        let mut next = self.clone();
        let c = next
            .entries
            .iter_mut()
            .find(|c| c.id == id && !c.lifecycle.archived())
            .ok_or("That character does not exist or is archived.")?;
        if c.references.len() >= 40 {
            return Err("Up to 40 references per character are supported.".into());
        }
        let folder = c.path(root).join("references");
        let (reference, bytes, thumb) = read_reference(path)?;
        if c.references.iter().any(|r| r.id == reference.id) {
            return Ok(next);
        }
        let _lock = self.lock(root)?;
        fs::create_dir_all(&folder).map_err(|e| format!("Cannot create reference folder: {e}"))?;
        persist_new(
            &folder.join(format!("{}.{}", reference.id, reference.extension)),
            &bytes,
        )?;
        save_preview(&reference.thumb(&c.path(root)), &thumb)?;
        c.references.push(reference);
        next.write(root)?;
        Ok(next)
    }
}

fn verified_gallery_bytes(
    root: &Path,
    source: &crate::gallery::AssetReference,
) -> Result<Vec<u8>, String> {
    let path = source.image.path(root);
    let source_member = path
        .strip_prefix(root)
        .map_err(|_| "Invalid Gallery source path.")?;
    let file = crate::projects::open_regular_member(root, source_member)?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len > MAX_IMAGE {
        return Err("Character source images must be under 32 MiB.".into());
    }
    let mut bytes = vec![];
    let (_, digest) = crate::projects::stream(file, &mut bytes, len)?;
    if digest != source.image.sha256 {
        return Err("The original changed before transfer. Verify the source again.".into());
    }
    Ok(bytes)
}

fn read_reference(path: &Path) -> Result<(Reference, Vec<u8>, image::RgbaImage), String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("Cannot find reference: {e}"))?;
    let file = File::open(&path).map_err(|e| format!("Cannot open reference: {e}"))?;
    let m = file
        .metadata()
        .map_err(|e| format!("Cannot inspect reference: {e}"))?;
    if !m.is_file() || m.len() > MAX_IMAGE {
        return Err("Select a regular PNG, JPEG, WebP or GIF under 32 MiB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read reference: {e}"))?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err("Reference is too large.".into());
    }
    decode_reference(
        bytes,
        &path.file_name().unwrap_or_default().to_string_lossy(),
    )
}

/// Decode one checked managed original with the normal native Source limits.
/// A GIF uses its first frame; the optional cached thumbnail is not authority.
pub(crate) fn reference_preview(bytes: Vec<u8>, expected: &Reference) -> Result<image::RgbaImage, String> {
    let (decoded, _, pixels) = decode_reference(bytes, &expected.name)?;
    if &decoded != expected {
        return Err("The exact reference file changed.".into());
    }
    Ok(pixels)
}

fn decode_reference(
    bytes: Vec<u8>,
    label: &str,
) -> Result<(Reference, Vec<u8>, image::RgbaImage), String> {
    let format = image::guess_format(&bytes).map_err(|_| "Unknown reference format.")?;
    let extension = match format {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Gif => "gif",
        _ => return Err("Reference must be PNG, JPEG, WebP or GIF.".into()),
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let thumb = reader
        .decode()
        .map_err(|e| format!("Invalid reference image: {e}"))?
        .thumbnail(640, 640)
        .into_rgba8();
    let name: String = label
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let reference = Reference {
        name: if name.trim().is_empty() {
            format!("Reference.{extension}")
        } else {
            name
        },
        id: format!("{:x}", Sha256::digest(&bytes)),
        extension: extension.into(),
    };
    Ok((reference, bytes, thumb))
}

fn persist_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.is_file() {
        return Ok(());
    }
    let parent = path.parent().ok_or("No destination directory.")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists && path.is_file() => Ok(()),
        Err(e) => Err(e.error.to_string()),
    }
}

fn preview_png(image: &image::RgbaImage) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

pub fn save_preview(path: &Path, image: &image::RgbaImage) -> Result<(), String> {
    if path.is_file() {
        return Ok(());
    }
    persist_new(path, &preview_png(image)?)
}

/// Summaries are only metadata; the heavy GLB and decoded maps remain in the selected review window.
pub type ReviewIndex = std::collections::HashMap<String, crate::workspace::Review>;
pub fn summaries(c: &Catalog, root: &Path) -> ReviewIndex {
    c.active_entries()
        .filter_map(|ch| {
            crate::workspace::Review::open(&ch.path(root))
                .ok()
                .map(|r| (ch.id.clone(), r))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cards_keep_independent_reviews_stages_and_selection() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let one = Catalog::default().create(p, "R16").unwrap();
        let a = one.selected().unwrap().clone();
        let (ra, _) = crate::workspace::Review::default()
            .stage(&a.path(p), "R16.glb", b"native-test-fixture")
            .unwrap();
        let (ra, _) = ra
            .stage(&a.path(p), "Draft.glb", b"some-other-fixture")
            .unwrap();
        let two = one
            .stage(p, &a.id, Stage::Review)
            .unwrap()
            .create(p, "Knight")
            .unwrap();
        let b = two.selected().unwrap().clone();
        let (rb, _) = crate::workspace::Review::default()
            .stage(&b.path(p), "Knight.glb", b"knight")
            .unwrap();
        let _two = two
            .mark_export(
                p,
                &b.id,
                rb.current.as_ref().unwrap().id(),
                "Knight-export.glb",
            )
            .unwrap();
        let reopened = Catalog::open(p).unwrap();
        assert_eq!(reopened.selected().unwrap().stage, Stage::References);
        let reopened = reopened.select(p, &a.id).unwrap();
        assert_eq!(reopened.selected().unwrap().stage, Stage::Review);
        assert!(reopened.selected().unwrap().exported.is_none());
        let index = summaries(&reopened, p);
        assert_eq!(index[&a.id], ra);
        assert_eq!(index[&b.id], rb);
        assert!(index[&a.id].candidate.is_some() && index[&b.id].candidate.is_none());
    }
    #[test]
    fn export_requires_the_reviewed_exact_revision_and_references() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let cat = Catalog::default().create(p, "R16").unwrap();
        let c = cat.selected().unwrap();
        let (first, _) = crate::workspace::Review::default()
            .stage(&c.path(p), "R16.glb", b"old")
            .unwrap();
        let rev = first.current.as_ref().unwrap();
        let source = p.join("ref.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([90, 120, 60, 255]))
            .save(&source)
            .unwrap();
        let with_reference = cat.import_reference(p, &c.id, &source).unwrap();
        assert!(!with_reference.selected().unwrap().export_ready(&first));
        let approved = with_reference.approve(p, &c.id, rev.id()).unwrap();
        assert!(approved.selected().unwrap().export_ready(&first));
        let mut without_reference = approved.selected().unwrap().clone();
        without_reference.references.clear();
        assert!(!without_reference.export_ready(&first));
        let (pending, _) = first.stage(&c.path(p), "R17.glb", b"new").unwrap();
        assert!(!approved.selected().unwrap().export_ready(&pending));
        let newer = pending.accept(&c.path(p)).unwrap();
        assert!(!approved.selected().unwrap().export_ready(&newer));
        let newer_accepted = approved
            .approve(p, &c.id, newer.current.as_ref().unwrap().id())
            .unwrap();
        assert!(newer_accepted.selected().unwrap().export_ready(&newer));
    }

    #[test]
    fn references_are_copied_and_deduplicated_per_card() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let cat = Catalog::default().create(p, "R16").unwrap();
        let c = cat.selected().unwrap();
        let source = p.join("reference.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([90, 120, 60, 255]))
            .save(&source)
            .unwrap();
        let next = cat.import_reference(p, &c.id, &source).unwrap();
        assert_eq!(next.import_reference(p, &c.id, &source).unwrap(), next);
        assert_eq!(next.selected().unwrap().references.len(), 1);
        assert!(
            next.selected().unwrap().references[0]
                .thumb(&c.path(p))
                .is_file()
        );
        assert_eq!(Catalog::open(p).unwrap(), next);
    }
}
