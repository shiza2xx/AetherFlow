//! Exact parent of a returned Depth version. This records custody, not a
//! renderer result or an extra human approval. Old unbound views stay readable.
use super::{manual_view_prompts::ViewPromptScope, staged_return::Scope, *};
use crate::{projects, viewer_inspect::same_object};
use std::fs::Metadata;

#[cfg(test)]
#[path = "view_pairing_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::{appearance_history_fixture, character_mesh_inbox_fixture, empty_view_replay_fixture};

pub(super) const PARENT_REQUIRED: &str =
    "Import the matching Color view first, then import its Depth map.";
pub(super) const PARENT_UNVERIFIED: &str =
    "The exact matching Color file is missing, unsafe or changed. Check it before importing Depth.";
pub(super) const PARENT_DRIFT: &str =
    "The exact matching Color file changed during verification. Reopen the view.";
const VIEW_UNVERIFIED: &str = "The exact saved view file is missing, unsafe or changed.";
pub(super) const SOURCE_UNVERIFIED: &str =
    "The exact saved Character source artwork could not be verified. Reopen Source artwork.";

/// Character Source may be GIF (unlike manual prompts). Check its saved
/// native originals without importing, decoding or narrowing formats.
pub(super) fn verified_view_sources(
    scope: &Scope<'_>,
    character: &str,
    expected: &[String],
) -> R<projects::DeliveryReads> {
    let (_, capture) = projects::capture_project_reads(scope.root, || {
        let catalog =
            projects::open_regular_member(scope.root, Path::new(crate::characters::INDEX))
                .and_then(crate::characters::Catalog::from_stream)?;
        let card = catalog.get(character).ok_or(SOURCE_UNVERIFIED)?;
        if expected.is_empty()
            || !card
                .references
                .iter()
                .map(|r| r.digest())
                .eq(expected.iter().map(String::as_str))
        {
            return Err(SOURCE_UNVERIFIED.into());
        }
        for reference in &card.references {
            let path = reference.source(&scope.folder);
            let relative = path
                .strip_prefix(scope.root)
                .map_err(|_| SOURCE_UNVERIFIED)?;
            let file = projects::open_regular_member(scope.root, relative)?;
            let bytes = file.metadata().map_err(|_| SOURCE_UNVERIFIED)?.len();
            if !(1..=MAX_IMAGE).contains(&bytes)
                || projects::stream(file, io::sink(), bytes)?.1 != reference.digest()
            {
                return Err(SOURCE_UNVERIFIED.into());
            }
        }
        Ok(())
    })
    .map_err(|_| SOURCE_UNVERIFIED)?;
    Ok(capture)
}

pub(super) fn recheck_view_sources(scope: &Scope<'_>, sealed: &projects::DeliveryReads) -> R<()> {
    sealed
        .recheck(scope.root)
        .map_err(|_| SOURCE_UNVERIFIED.into())
}

pub(super) fn color_for_depth(slot: Slot) -> Option<Slot> {
    match slot {
        Slot::View(part, face, true) => Some(Slot::View(part, face, false)),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DepthParent {
    pub(super) depth_sha256: String,
    pub(super) color_version: usize,
    pub(super) color_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DepthViewKey {
    pub(crate) slot: Slot,
    pub(crate) version: usize,
    sha256: String,
    parent: Option<DepthParent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DepthPairState {
    MissingDepth,
    Unbound,
    MissingColor,
    EarlierColor,
    Matched,
}

impl DepthPairState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::MissingDepth => "No Depth map. Import one after its matching Color.",
            Self::Unbound => {
                "Color pairing was never recorded. Re-import this map against the current Color."
            }
            Self::MissingColor => {
                "The matching Color is not current. Import it first, then re-import Depth."
            }
            Self::EarlierColor => {
                "This Depth belongs to an earlier Color version. Import Depth against the current Color."
            }
            Self::Matched => "Paired with the current Color version. Files are checked before use.",
        }
    }

    pub(super) fn code(self) -> &'static str {
        match self {
            Self::MissingDepth => "missing",
            Self::Unbound => "depthParentUnbound",
            Self::MissingColor => "depthParentMissing",
            Self::EarlierColor => "depthParentChanged",
            Self::Matched => "matched",
        }
    }
}

impl Route {
    pub(super) fn validate_depth_parents(&self) -> R<()> {
        for (key, rows) in &self.depth_parents {
            let Some(color) = slot_for(key).and_then(color_for_depth) else {
                return Err("A saved Depth pairing names an invalid slot.".into());
            };
            if rows.is_empty()
                || rows.iter().any(|(&depth_version, parent)| {
                    self.items
                        .get(key)
                        .and_then(|v| v.get(depth_version))
                        .is_none_or(|a| a.sha256 != parent.depth_sha256)
                        || self
                            .items
                            .get(&color.key())
                            .and_then(|v| v.get(parent.color_version))
                            .is_none_or(|a| a.sha256 != parent.color_sha256)
                })
            {
                return Err(
                    "A saved Depth pairing does not match its immutable view versions.".into(),
                );
            }
        }
        Ok(())
    }

    pub(super) fn current_view(&self, slot: Slot) -> Option<(usize, &Artifact)> {
        Some((
            self.items.get(&slot.key())?.len().checked_sub(1)?,
            self.get(slot)?,
        ))
    }

    pub(super) fn depth_parent(&self, slot: Slot, version: usize) -> Option<&DepthParent> {
        self.depth_parents.get(&slot.key())?.get(&version)
    }

    pub(crate) fn depth_view_key(&self, slot: Slot, index: Option<usize>) -> Option<DepthViewKey> {
        color_for_depth(slot)?;
        let (version, artifact) = if let Some(index) = index {
            (index, self.items.get(&slot.key())?.get(index)?)
        } else {
            self.current_view(slot)?
        };
        Some(DepthViewKey {
            slot,
            version,
            sha256: artifact.sha256.clone(),
            parent: self.depth_parent(slot, version).cloned(),
        })
    }

    pub(crate) fn depth_pair_state(&self, slot: Slot, index: Option<usize>) -> DepthPairState {
        self.depth_view_key(slot, index)
            .map_or(DepthPairState::MissingDepth, |key| {
                self.depth_key_state(&key)
            })
    }

    fn depth_key_state(&self, key: &DepthViewKey) -> DepthPairState {
        let Some(known) = &key.parent else {
            return DepthPairState::Unbound;
        };
        let Some((version, color)) = color_for_depth(key.slot).and_then(|s| self.current_view(s))
        else {
            return DepthPairState::MissingColor;
        };
        if version == known.color_version && color.sha256 == known.color_sha256 {
            DepthPairState::Matched
        } else {
            DepthPairState::EarlierColor
        }
    }

    pub(crate) fn depth_review_blocker(&self) -> Option<String> {
        slots(1)
            .into_iter()
            .filter(|&s| color_for_depth(s).is_some())
            .find_map(|slot| {
                let state = self.depth_pair_state(slot, None);
                (state != DepthPairState::Matched)
                    .then(|| format!("{}: {}", slot.key(), state.label()))
            })
    }

    pub(super) fn require_depth_review(&self) -> R<()> {
        if let Some(problem) = self.depth_review_blocker() {
            return Err(format!(
                "{problem} Reopen Color and depth views to fix this pair."
            ));
        }
        Ok(())
    }

    pub(super) fn verified_depth_views(&self, dir: &Path) -> R<Vec<ViewStamp>> {
        self.require_depth_review()?;
        slots(1)
            .into_iter()
            .map(|slot| {
                let a = self
                    .get(slot)
                    .ok_or_else(|| format!("Missing {}.", slot.key()))?;
                verify_view(dir, a).map_err(|_| {
                    format!(
                        "{} could not be verified. Check the saved Color and Depth in Views.",
                        slot.key()
                    )
                })
            })
            .collect()
    }

    pub(super) fn advance_view_review_locked(
        &self,
        dir: &Path,
        admit: impl FnOnce() -> R<()>,
    ) -> R<Self> {
        if !matches!(self.completed, 1 | 2) {
            return Err("Open the exact Color and Depth review stage.".into());
        }
        let files = self.verified_depth_views(dir)?;
        if Self::open(dir)? != *self {
            return Err("Production changed. Reopen Views before approving.".into());
        }
        for stamp in files {
            stamp
                .recheck(dir)
                .map_err(|_| "A Color or Depth file changed during review. Reopen Views.")?;
        }
        admit()?;
        let mut next = self.clone();
        next.completed += 1;
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn parent_for_import(
        &self,
        slot: Slot,
        depth: &Artifact,
    ) -> R<(DepthParent, &Artifact)> {
        let (color_version, color) = color_for_depth(slot)
            .and_then(|color| self.current_view(color))
            .ok_or(PARENT_REQUIRED)?;
        Ok((
            DepthParent {
                depth_sha256: depth.sha256.clone(),
                color_version,
                color_sha256: color.sha256.clone(),
            },
            color,
        ))
    }

    /// Called with the same route/catalog guards as the existing view writers.
    /// Validate every relationship before publishing either member of a pair.
    pub(super) fn record_depth_ingest_set(
        &self,
        dir: &Path,
        inputs: &[(Slot, &Artifact, &[u8])],
    ) -> R<Self> {
        self.record_depth_ingest_set_checked(dir, inputs, || Ok(()))
    }

    pub(super) fn record_depth_ingest_set_checked(
        &self,
        dir: &Path,
        inputs: &[(Slot, &Artifact, &[u8])],
        admit: impl FnOnce() -> R<()>,
    ) -> R<Self> {
        self.record_depth_ingest_set_with_receipt(dir, inputs, None, admit)
    }

    pub(super) fn record_depth_ingest_set_with_receipt(
        &self,
        dir: &Path,
        inputs: &[(Slot, &Artifact, &[u8])],
        receipt: Option<super::mesh_pair_return::Receipt>,
        admit: impl FnOnce() -> R<()>,
    ) -> R<Self> {
        self.record_view_ingest_with_notes(dir,inputs,receipt,&[],admit)
    }

    pub(super) fn record_view_ingest_with_notes(
        &self,dir:&Path,inputs:&[(Slot,&Artifact,&[u8])],
        receipt:Option<super::mesh_pair_return::Receipt>, notes:&[(Slot,&str)],
        admit:impl FnOnce()->R<()>,
    )->R<Self>{
        let mut unique = std::collections::BTreeSet::new();
        for &(slot, a, bytes) in inputs {
            self.check_stage(slot)?;
            if !matches!(slot, Slot::View(..)) || !unique.insert(slot.key()) || !a.matches(bytes) {
                return Err("Expected distinct, checked Character view inputs.".into());
            }
        }
        let mut next = self.clone();
        let mut writes: Vec<(Slot, &Artifact, &[u8])> = Vec::new();
        let mut old_parents = Vec::new();
        let mut new_parents = Vec::new();
        for &(slot, a, raw) in inputs
            .iter()
            .filter(|(s, _, _)| color_for_depth(*s).is_none())
            .chain(
                inputs
                    .iter()
                    .filter(|(s, _, _)| color_for_depth(*s).is_some()),
            )
        {
            let key = slot.key();
            let parent = if let Some(color_slot) = color_for_depth(slot) {
                let (parent, color) = next.parent_for_import(slot, a)?;
                if let Some((_, incoming, _)) =
                    writes.iter().copied().find(|(s, _, _)| *s == color_slot)
                {
                    if incoming != color {
                        return Err(PARENT_UNVERIFIED.into());
                    }
                    new_parents.push(color.clone());
                } else {
                    old_parents.push(verify_view(dir, color).map_err(|_| PARENT_UNVERIFIED)?);
                }
                Some(parent)
            } else {
                None
            };
            if next.current_view(slot).is_some_and(|(version, saved)| {
                saved.sha256 == a.sha256
                    && parent
                        .as_ref()
                        .is_none_or(|pin| next.depth_parent(slot, version) == Some(pin))
            }) {
                continue;
            }
            let versions = next.items.entry(key.clone()).or_default();
            if versions.len() >= 8 {
                return Err("This slot already has eight immutable revisions.".into());
            }
            let version = versions.len();
            versions.push(a.clone());
            if let Some(parent) = parent {
                next.depth_parents
                    .entry(key)
                    .or_default()
                    .insert(version, parent);
            }
            if let Some((_,text))=notes.iter().find(|(noted,_)|*noted==slot) {
                let target=if color_for_depth(slot).is_some(){&mut next.depth_revision_notes}
                    else{&mut next.color_reconstruction_notes};
                target.entry(slot.key()).or_default().insert(version,(*text).to_owned());
            }
            writes.push((slot, a, raw));
        }
        let recheck_parents = || {
            old_parents
                .iter()
                .try_for_each(|seal| seal.recheck(dir).map_err(|_| PARENT_DRIFT.to_owned()))
        };
        recheck_parents()?;
        if notes.iter().any(|(slot,_)|!writes.iter().any(|(s,..)| s==slot)) {
            return Err("An image note requires a new exact version.".into());
        }
        if writes.is_empty() {
            // Identical Depth replay is a no-op only under its original
            // exact current Color; the reused file must still match.
            for &(slot, artifact, _) in inputs {
                if color_for_depth(slot).is_some() {
                    verify_view(dir, artifact)?;
                }
            }
            admit()?;
            return Ok(next);
        }
        if self.revision == u64::MAX {
            return Err("Production revision limit reached.".into());
        }
        next.validate()?;
        let mut staged = DepthWrites::new(dir)?;
        for (_, artifact, bytes) in writes {
            staged.store(artifact, bytes)?;
        }
        for parent in &new_parents {
            // Verify the prospective pinned Color through its actual managed
            // content address too, not just the inbox buffer.
            staged.verify(parent).map_err(|_| PARENT_UNVERIFIED)?;
        }
        if Self::open(dir)? != *self {
            return Err("Production changed. Reload before saving.".into());
        }
        staged.recheck()?;
        recheck_parents()?;
        admit()?;
        if receipt.is_some() {
            next.view_batch_receipt = receipt;
        }
        next.save(dir)?;
        staged.keep();
        Ok(next)
    }

    pub(super) fn restorable_depth_parent(
        &self,
        dir: &Path,
        slot: Slot,
        version: usize,
    ) -> R<(DepthParent, ViewStamp)> {
        let key = self
            .depth_view_key(slot, Some(version))
            .ok_or("The exact saved Depth version is no longer available.")?;
        let state = self.depth_key_state(&key);
        if state != DepthPairState::Matched {
            return Err(format!("Cannot restore this Depth. {}", state.label()));
        }
        let color_slot = color_for_depth(slot).ok_or(PARENT_REQUIRED)?;
        let color = self.get(color_slot).ok_or(PARENT_REQUIRED)?;
        let stamp = verify_view(dir, color).map_err(|_| PARENT_UNVERIFIED)?;
        Ok((key.parent.ok_or(PARENT_REQUIRED)?, stamp))
    }
}

/// A repeat check follows exactly the managed file that supplied this proof.
#[derive(Clone)]
pub(super) struct ViewStamp {
    member: PathBuf,
    stamp: Metadata,
}

impl ViewStamp {
    pub(super) fn recheck(&self, dir: &Path) -> R<()> {
        let file = projects::open_regular_member(dir, &self.member).map_err(|_| VIEW_UNVERIFIED)?;
        if !same_object(&self.stamp, &file.metadata().map_err(|_| VIEW_UNVERIFIED)?) {
            return Err(VIEW_UNVERIFIED.into());
        }
        Ok(())
    }
}

fn verified_view_bytes(dir: &Path, artifact: &Artifact, out: impl Write) -> R<ViewStamp> {
    let absolute = artifact.path(dir);
    let member = absolute.strip_prefix(dir).map_err(|_| VIEW_UNVERIFIED)?;
    let file = projects::open_regular_member(dir, member).map_err(|_| VIEW_UNVERIFIED)?;
    let stamp = file.metadata().map_err(|_| VIEW_UNVERIFIED)?;
    if artifact.bytes > MAX_IMAGE
        || stamp.len() != artifact.bytes
        || projects::stream(file, out, artifact.bytes)
            .map_err(|_| VIEW_UNVERIFIED)?
            .1
            != artifact.sha256
    {
        return Err(VIEW_UNVERIFIED.into());
    }
    let seal = ViewStamp {
        member: member.into(),
        stamp,
    };
    seal.recheck(dir)?;
    Ok(seal)
}

pub(super) fn verify_view(dir: &Path, artifact: &Artifact) -> R<ViewStamp> {
    verified_view_bytes(dir, artifact, io::sink())
}

/// Only a batch that registers new Depth uses this small rollback scope.
/// Never remove an existing content address, even when two slots share it.
pub(super) struct DepthWrites<'a> {
    dir: &'a Path,
    store: PathBuf,
    directory: Option<Metadata>,
    created: Vec<ViewStamp>,
    verified: Vec<ViewStamp>,
    kept: bool,
}

impl<'a> DepthWrites<'a> {
    pub(super) fn new(dir: &'a Path) -> R<Self> {
        let store = dir.join(FILES);
        let directory = match fs::create_dir(&store) {
            Ok(()) => Some(fs::symlink_metadata(&store).map_err(err)?),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
            Err(error) => return Err(err(error)),
        };
        let out = Self {
            dir,
            store,
            directory,
            created: Vec::new(),
            verified: Vec::new(),
            kept: false,
        };
        owned_dir(&out.store, false)?;
        Ok(out)
    }

    pub(super) fn store(&mut self, artifact: &Artifact, bytes: &[u8]) -> R<()> {
        let dest = artifact.path(self.dir);
        let member = dest.strip_prefix(self.dir).map_err(err)?;
        if projects::checked(self.dir, member)?.is_none() {
            let root = owned_dir(&self.store, false)?;
            let mut temporary = tempfile::NamedTempFile::new_in(root).map_err(err)?;
            temporary
                .write_all(bytes)
                .and_then(|_| temporary.as_file().sync_all())
                .map_err(err)?;
            let file = temporary.persist_noclobber(&dest).map_err(err)?;
            self.created.push(ViewStamp {
                member: member.into(),
                stamp: file.metadata().map_err(err)?,
            });
            sync_dir(&self.store);
        }
        self.verify(artifact)
    }

    pub(super) fn verify(&mut self, artifact: &Artifact) -> R<()> {
        self.verified.push(verify_view(self.dir, artifact)?);
        Ok(())
    }

    pub(super) fn recheck(&self) -> R<()> {
        self.verified
            .iter()
            .try_for_each(|seal| seal.recheck(self.dir))
    }

    pub(super) fn keep(mut self) {
        self.kept = true;
    }
}

fn same_identity(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }
    #[cfg(not(unix))]
    {
        a.created().is_ok_and(|time| b.created().ok() == Some(time))
    }
}

impl Drop for DepthWrites<'_> {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        for created in &self.created {
            if projects::open_regular_member(self.dir, &created.member)
                .ok()
                .and_then(|f| f.metadata().ok())
                .is_some_and(|now| same_identity(&created.stamp, &now))
            {
                let _ = fs::remove_file(self.dir.join(&created.member));
            }
        }
        if self.directory.as_ref().is_some_and(|old| {
            projects::checked(self.dir, Path::new(FILES))
                .ok()
                .flatten()
                .is_some_and(|now| now.is_dir() && same_identity(old, &now))
        }) {
            let _ = fs::remove_dir(&self.store);
        }
        sync_dir(self.dir);
    }
}

pub(crate) struct DepthPreview {
    pub(crate) depth: image::RgbaImage,
    pub(crate) color: Option<image::RgbaImage>,
    pub(crate) status: String,
    pub(crate) color_version: Option<usize>,
}

fn thumbnail(dir: &Path, slot: Slot, artifact: &Artifact) -> R<(image::RgbaImage, ViewStamp)> {
    let mut raw = Vec::new();
    let stamp = verified_view_bytes(dir, artifact, &mut raw)?;
    let (format, pixels) = decode_image(&raw).map_err(|_| VIEW_UNVERIFIED)?;
    if format != artifact.extension {
        return Err(VIEW_UNVERIFIED.into());
    }
    if color_for_depth(slot).is_some() {
        validate_depth_pixels(&pixels)?;
    }
    Ok((pixels.thumbnail(768, 768).into_rgba8(), stamp))
}

impl ViewPromptScope {
    /// Both images are the checked bytes of exactly this selected version.
    /// A stale/unbound map can be seen but can never substitute its parent.
    pub(crate) fn preview_depth_pair(
        &self,
        key: &DepthViewKey,
        history: bool,
    ) -> R<(DepthPreview, (File, File))> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let color_slot = color_for_depth(key.slot).ok_or("Choose one exact Depth view.")?;
        if self.texture_group.is_some()
            || if history {
                route.view_history(key.slot).all(|(i, _)| i != key.version)
                    || route.depth_view_key(key.slot, Some(key.version)).as_ref() != Some(key)
            } else {
                route.completed < 1 || route.depth_view_key(key.slot, None).as_ref() != Some(key)
            }
        {
            return Err("The selected Depth version changed. Reopen the view.".into());
        }
        let artifact = &route.items[&key.slot.key()][key.version];
        let (depth, depth_stamp) = thumbnail(&scope.folder, key.slot, artifact)?;
        let mut color = key.parent.as_ref().and_then(|parent| {
            let record = route
                .items
                .get(&color_slot.key())?
                .get(parent.color_version)?;
            (record.sha256 == parent.color_sha256)
                .then(|| thumbnail(&scope.folder, color_slot, record).ok())
                .flatten()
        });
        let locks = scope.lock_for_commit(&route)?;
        let sources = verified_view_sources(&scope, &self.card, &self.source)?;
        depth_stamp.recheck(&scope.folder)?;
        if color
            .as_ref()
            .is_some_and(|(_, pin)| pin.recheck(&scope.folder).is_err())
        {
            color = None;
        }
        recheck_view_sources(&scope, &sources)?;
        let relation = route.depth_key_state(key);
        let status = match (relation, color.is_some(), key.parent.is_some()) {
            (DepthPairState::Matched, true, _) => "Exact current Color and Depth bytes verified.",
            (_, false, true) => "Read-only Depth. Its recorded Color file could not be verified.",
            (state, _, _) => state.label(),
        };
        Ok((
            DepthPreview {
                depth,
                color: color.map(|(pixels, _)| pixels),
                status: status.into(),
                color_version: key.parent.as_ref().map(|parent| parent.color_version),
            },
            locks,
        ))
    }

    pub(crate) fn import_scoped_depth(&self, shown: &Route, slot: Slot, path: &Path) -> R<Route> {
        if color_for_depth(slot).is_none() || self.texture_group.is_some() {
            return Err("Choose an exact Depth view in the active stage.".into());
        }
        let scope = self.scope()?;
        let route = scope.load()?;
        if route != *shown {
            return Err("The Color or Depth selection changed. Reopen the view.".into());
        }
        route.check_stage(slot)?;
        let file = marked(path).map_err(|_| "Choose one regular local Depth image.")?;
        let stamp = file
            .metadata()
            .map_err(|_| "Cannot check the selected Depth image.")?;
        let (artifact, bytes) = Route::prepare_ingest(slot, path, file, Some(stamp.len()), None)?;
        let _locks = scope.lock_for_commit(&route)?;
        let sources = verified_view_sources(&scope, &self.card, &self.source)?;
        let recheck_input = || -> R<()> {
            let after = marked(path)
                .and_then(|f| f.metadata().map_err(err))
                .map_err(|_| "The selected Depth image changed during import.")?;
            if !same_object(&stamp, &after) {
                return Err("The selected Depth image changed during import.".into());
            }
            Ok(())
        };
        recheck_input()?;
        route.record_depth_ingest_set_checked(&scope.folder, &[(slot, &artifact, &bytes)], || {
            recheck_input()?;
            recheck_view_sources(&scope, &sources)
        })
    }

    pub(crate) fn advance_scoped_views(&self, shown: &Route) -> R<Route> {
        let scope = self.scope()?;
        let route = scope.load()?;
        if route != *shown || self.texture_group.is_some() {
            return Err("The selected Character views changed. Reopen the review.".into());
        }
        let _locks = scope.lock_for_commit(&route)?;
        let sources = verified_view_sources(&scope, &self.card, &self.source)?;
        route.advance_view_review_locked(&scope.folder, || recheck_view_sources(&scope, &sources))
    }

    pub(crate) fn materialize_depth_handoff(
        &self,
        shown: &Route,
        path: &Path,
    ) -> R<(Route, PathBuf)> {
        let scope = self.scope()?;
        let route = scope.load()?;
        if route != *shown || route.completed != 3 || self.texture_group.is_some() {
            return Err("The selected mesh handoff changed. Reopen it.".into());
        }
        let _locks = scope.lock_for_commit(&route)?;
        let sources = verified_view_sources(&scope, &self.card, &self.source)?;
        route.early_handoff_locked(&scope.folder, path, || {
            recheck_view_sources(&scope, &sources)
        })
    }
}
