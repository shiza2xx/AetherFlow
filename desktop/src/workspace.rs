//! Isolated, single-model review workspace. Does not read the Electron app's data.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) mod checkpoints;
pub(crate) mod manual_versions;
pub(crate) mod static_transform;
pub(crate) mod static_join;
pub(crate) const INDEX: &str = "review.json";
pub(crate) const ARCHIVE_LIMIT: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Current,
    Candidate,
    Previous,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub current: Option<Revision>,
    pub candidate: Option<Revision>,
    pub previous: Option<Revision>,
    // Newest displaced Previous first. Keep only the model identity and name;
    // no workflow approval or job provenance is implied by an archive entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archived: Vec<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    checkpoints: Vec<checkpoints::Checkpoint>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub name: String,
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prop_return: Option<PropReturn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_edit: Option<TextureEdit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_edit: Option<GeometryEdit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) manual_version: Option<manual_versions::ManualVersion>,
}

/// A manual association, not a claim about the software that produced the GLB.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropReturn {
    pub project_id: String,
    pub asset_id: String,
    pub job_id: String,
    pub source_sha256: String,
    pub baseline_sha256: String,
}

impl PropReturn {
    fn valid(&self) -> bool {
        crate::projects::valid_id(&self.project_id)
            && crate::assets_catalog::valid_id(&self.asset_id)
            && crate::asset_jobs::valid_id(&self.job_id)
            && crate::characters::valid_digest(&self.source_sha256)
            && crate::characters::valid_digest(&self.baseline_sha256)
    }
}

/// Provenance of one verified packed Base Color or Normal replacement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureEdit {
    pub asset_id: String,
    pub baseline_sha256: String,
    pub working_blend_sha256: String,
    pub audit_sha256: String,
    pub material: String,
    pub material_index: usize,
    pub channel: crate::workbench::MapRole,
    pub image_index: usize,
    pub tex_coord: u32,
    pub original_image_sha256: String,
    pub edited_image_sha256: String,
    pub changed_pixels: usize,
}

impl TextureEdit {
    fn valid(&self) -> bool {
        crate::assets_catalog::valid_id(&self.asset_id)
            && [
                &self.baseline_sha256,
                &self.working_blend_sha256,
                &self.audit_sha256,
                &self.original_image_sha256,
                &self.edited_image_sha256,
            ]
            .into_iter()
            .all(|sha| crate::characters::valid_digest(sha))
            && !self.material.trim().is_empty()
            && self.material.chars().count() <= 96
            && !self.material.chars().any(char::is_control)
            && self.material_index < 4096
            && self.image_index < 64
            && self.tex_coord == 0
            && self.original_image_sha256 != self.edited_image_sha256
            && (1..=16_777_216).contains(&self.changed_pixels)
    }
}

/// Provenance of a position-only return from an independently checked BLEND.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeometryEdit {
    pub asset_id: String,
    pub baseline_sha256: String,
    pub working_blend_sha256: String,
    pub audit_sha256: String,
    pub object: String,
    pub changed_vertices: u64,
}

impl GeometryEdit {
    fn valid(&self) -> bool {
        crate::assets_catalog::valid_id(&self.asset_id)
            && [
                &self.baseline_sha256,
                &self.working_blend_sha256,
                &self.audit_sha256,
            ]
            .into_iter()
            .all(|sha| crate::characters::valid_digest(sha))
            && !self.object.trim().is_empty()
            && self.object.len() <= 255
            && !self.object.chars().any(char::is_control)
            && (1..=750_000).contains(&self.changed_vertices)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    review: Review,
}

pub fn default_root() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("AetherFlowNative").join("Review"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(".local/share"))
            })
            .map(|p| p.join("aetherflow-native/review"))
    }
}

impl Slot {
    pub fn label(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Candidate => "candidate",
            Self::Previous => "previous",
        }
    }
    pub(crate) fn parse(t: &str) -> Option<Self> {
        match t {
            "current" => Some(Self::Current),
            "candidate" => Some(Self::Candidate),
            "previous" => Some(Self::Previous),
            _ => None,
        }
    }
}

const SELECTION: &str = "review-selection";

pub fn remember_selection(
    root: &Path,
    selection: Option<(Slot, &Revision)>,
) -> std::io::Result<()> {
    if !root.join(INDEX).is_file() {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    match selection {
        Some((slot, r)) => writeln!(file, "{} {}", slot.label(), r.id)?,
        None => writeln!(file, "none")?,
    };
    file.persist(root.join(SELECTION)).map_err(|e| e.error)?;
    Ok(())
}

pub fn stored_selection(root: &Path, state: &Review) -> Option<(Slot, Revision)> {
    let default = || state.current.clone().map(|r| (Slot::Current, r));
    let Ok(f) = File::open(root.join(SELECTION)) else {
        return default();
    };
    let mut s = String::new();
    if f.take(256).read_to_string(&mut s).is_err() {
        return default();
    }
    if s.trim() == "none" {
        return None;
    }
    let Some((slot, id)) = s.trim().split_once(' ') else {
        return default();
    };
    let Some(slot) = Slot::parse(slot) else {
        return default();
    };
    state
        .get(slot)
        .filter(|r| r.id() == id)
        .cloned()
        .map(|r| (slot, r))
        .or_else(default)
}

impl Review {
    pub fn get(&self, slot: Slot) -> Option<&Revision> {
        match slot {
            Slot::Current => self.current.as_ref(),
            Slot::Candidate => self.candidate.as_ref(),
            Slot::Previous => self.previous.as_ref(),
        }
    }

    pub(crate) fn archived(&self) -> &[Revision] {
        &self.archived
    }

    pub(crate) fn checkpoints(&self) -> &[checkpoints::Checkpoint] {
        &self.checkpoints
    }

    pub fn open(root: &Path) -> Result<Self, String> {
        let index = root.join(INDEX);
        let file = match File::open(index) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Cannot open review workspace: {e}")),
        };
        Self::from_stream(file)
    }

    pub(crate) fn from_stream(file: impl Read) -> Result<Self, String> {
        let mut bytes = Vec::new();
        file.take(32 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read review workspace: {e}"))?;
        if bytes.len() > 32 * 1024 {
            return Err("Review index is too large.".into());
        }
        let m: Manifest =
            serde_json::from_slice(&bytes).map_err(|e| format!("Cannot read review index: {e}"))?;
        if m.format != 1
            || (m.review.current.is_none()
                && (m.review.candidate.is_some()
                    || m.review.previous.is_some()
                    || !m.review.archived.is_empty()))
        {
            return Err("Unsupported review index format or missing current revision.".into());
        }
        let visible = [&m.review.current, &m.review.previous]
            .into_iter()
            .flatten()
            .map(|r| r.id());
        let mut known = visible.collect::<HashSet<_>>();
        if m.review.archived.len() > ARCHIVE_LIMIT
            || m.review
                .archived
                .iter()
                .any(|r| r.prop_return.is_some() || !known.insert(r.id()))
        {
            return Err("Invalid or duplicate archived Review revision.".into());
        }
        for r in [&m.review.current, &m.review.candidate, &m.review.previous]
            .into_iter()
            .flatten()
            .chain(&m.review.archived)
        {
            if r.name.is_empty()
                || r.name.chars().count() > 160
                || r.name.chars().any(|c| c.is_control())
                || r.id.len() != 64
                || !r
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                || r.prop_return
                    .as_ref()
                    .is_some_and(|p| !p.valid() || p.baseline_sha256 == r.id)
                || r.texture_edit.as_ref().is_some_and(|p| {
                    !p.valid() || p.baseline_sha256 == r.id || r.prop_return.is_some()
                })
                || r.geometry_edit.as_ref().is_some_and(|p| {
                    !p.valid()
                        || p.baseline_sha256 == r.id
                        || r.prop_return.is_some()
                        || r.texture_edit.is_some()
                })
                || r.manual_version.as_ref().is_some_and(|p|
                    !p.valid() || p.baseline_sha256==r.id
                    || p.fbx_source.as_ref().is_some_and(|f|f.model_sha256!=r.id)
                    || p.obj_source.as_ref().is_some_and(|o|o.model_sha256!=r.id)
                    || p.gltf_source.as_ref().is_some_and(|o|o.model_sha256!=r.id)
                    || p.zip_source.as_ref().is_some_and(|z|z.model_sha256!=r.id)
                    || r.prop_return.is_some() || r.texture_edit.is_some() || r.geometry_edit.is_some())
            {
                return Err("Invalid revision in the review index.".into());
            }
        }
        if let Some(origin) = m
            .review
            .candidate
            .as_ref()
            .and_then(|r| r.prop_return.as_ref())
            && !m
                .review
                .current
                .as_ref()
                .is_some_and(|cur| cur.id() == origin.baseline_sha256)
        {
            return Err("Manual prop Candidate does not match the saved Current baseline.".into());
        }
        if m.review.candidate.as_ref().and_then(|r|r.manual_version.as_ref())
            .is_some_and(|p|m.review.current.as_ref().is_none_or(|cur|cur.id()!=p.baseline_sha256)) {
            return Err("The registered manual Candidate has a different saved Current parent.".into());
        }
        let mut pinned = HashSet::new();
        if m.review.checkpoints.len()>checkpoints::MAX_CHECKPOINTS || m.review.checkpoints.iter().any(|r|
            !r.valid(m.review.card_epoch()) || !pinned.insert(&r.id))
        {
            return Err("Invalid or duplicate exact review checkpoints.".into());
        }
        // An archived texture version may be offered again against a different
        // live Current. Only a *new* texture submission requires the approved
        // baseline to equal Current; its historical ancestry stays with it.
        Ok(m.review)
    }

    pub fn stage(&self, root: &Path, name: &str, bytes: &[u8]) -> Result<(Self, Slot), String> {
        let id = format!("{:x}", Sha256::digest(bytes));
        if let Some(current) = self.current.as_ref().filter(|r| r.id == id) {
            let _lock = self.lock(root)?;
            current.store(root, bytes)?;
            return Ok((self.clone(), Slot::Current));
        }
        if self.candidate.is_some() {
            return Err("Resolve the pending candidate before importing another.".into());
        }
        let mut updated = self.clone();
        let name: String = name.chars().filter(|c| !c.is_control()).take(160).collect();
        let revision = Revision {
            name: if name.is_empty() {
                "Model.glb".into()
            } else {
                name
            },
            id,
            prop_return: None,
            texture_edit: None,
            geometry_edit: None,
            manual_version: None,
        };
        let slot = if updated.current.is_none() {
            updated.current = Some(revision.clone());
            Slot::Current
        } else {
            updated.candidate = Some(revision.clone());
            Slot::Candidate
        };
        let lock = self.lock(root)?;
        revision.store(root, bytes)?;
        updated.write(root)?;
        drop(lock);
        Ok((updated, slot))
    }

    pub(crate) fn stage_prop_candidate(
        &self,
        root: &Path,
        name: &str,
        bytes: &[u8],
        origin: PropReturn,
    ) -> Result<Self, String> {
        if !origin.valid() || root.file_name().and_then(|n| n.to_str()) != Some(&origin.asset_id) {
            return Err("The job does not belong to this prop workspace.".into());
        }
        crate::asset_jobs::check_baseline(self, &origin.baseline_sha256)?;
        let id = format!("{:x}", Sha256::digest(bytes));
        if id == origin.baseline_sha256 {
            return Err("The returned GLB is identical to Current.".into());
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(160).collect();
        let revision = Revision {
            id,
            name: if name.trim().is_empty() {
                "Model.glb".into()
            } else {
                name
            },
            prop_return: Some(origin),
            texture_edit: None,
            geometry_edit: None,
            manual_version: None,
        };
        let _lock = self.lock(root)?;
        if let Some(metadata) = crate::projects::checked(root, Path::new("objects"))?
            && !metadata.is_dir()
        {
            return Err("Review objects must be stored in a regular directory.".into());
        }
        let relative = Path::new("objects").join(format!("{}.glb", revision.id));
        if crate::projects::checked(root, &relative)?.is_some() {
            let existing = crate::projects::open_regular_member(root, &relative)?;
            let len = existing.metadata().map_err(|e| e.to_string())?.len();
            if len != bytes.len() as u64
                || crate::projects::stream(existing, std::io::sink(), len)?.1 != revision.id
            {
                return Err("The saved GLB object does not match its checksum.".into());
            }
        } else {
            revision.store(root, bytes)?;
        }
        let mut next = self.clone();
        next.candidate = Some(revision);
        // Blob publication precedes a single manifest commit. An interruption
        // can leave an unused blob, never a Candidate without its source link.
        next.write(root)?;
        Ok(next)
    }

    /// Caller holds the exact asset's catalog and review guards.
    pub(crate) fn stage_texture_candidate_locked(
        &self,
        root: &Path,
        bytes: &[u8],
        origin: TextureEdit,
    ) -> Result<Self, String> {
        if !origin.valid()
            || root.file_name().and_then(|n| n.to_str()) != Some(&origin.asset_id)
            || self.candidate.is_some()
            || self
                .current
                .as_ref()
                .is_none_or(|r| r.id() != origin.baseline_sha256)
        {
            return Err(
                "Texture return requires this exact Current and an empty Candidate slot.".into(),
            );
        }
        let id = format!("{:x}", Sha256::digest(bytes));
        if id == origin.baseline_sha256 {
            return Err("The texture Candidate is identical to Current.".into());
        }
        let revision = Revision {
            id,
            name: format!("{} · texture edit.glb", origin.material),
            prop_return: None,
            texture_edit: Some(origin),
            geometry_edit: None,
            manual_version: None,
        };
        self.stage_audited_candidate_locked(root, bytes, revision)
    }

    pub(crate) fn stage_geometry_candidate_locked(
        &self,
        root: &Path,
        bytes: &[u8],
        origin: GeometryEdit,
    ) -> Result<Self, String> {
        if !origin.valid()
            || root.file_name().and_then(|n| n.to_str()) != Some(&origin.asset_id)
            || self.candidate.is_some()
            || self
                .current
                .as_ref()
                .is_none_or(|r| r.id() != origin.baseline_sha256)
        {
            return Err(
                "Geometry return requires this exact Current and an empty Candidate slot.".into(),
            );
        }
        let id = format!("{:x}", Sha256::digest(bytes));
        if id == origin.baseline_sha256 {
            return Err("The geometry Candidate is identical to Current.".into());
        }
        let name = format!(
            "{} · geometry edit.glb",
            origin.object.chars().take(128).collect::<String>()
        );
        self.stage_audited_candidate_locked(
            root,
            bytes,
            Revision {
                id,
                name,
                prop_return: None,
                texture_edit: None,
                geometry_edit: Some(origin),
                manual_version: None,
            },
        )
    }

    fn stage_audited_candidate_locked(
        &self,
        root: &Path,
        bytes: &[u8],
        revision: Revision,
    ) -> Result<Self, String> {
        if let Some(metadata) = crate::projects::checked(root, Path::new("objects"))?
            && !metadata.is_dir()
        {
            return Err("Review objects must be stored in a regular directory.".into());
        }
        let relative = revision.path(Path::new(""));
        if crate::projects::checked(root, &relative)?.is_some() {
            let file = crate::projects::open_regular_member(root, &relative)?;
            let len = file.metadata().map_err(|e| e.to_string())?.len();
            if len != bytes.len() as u64
                || crate::projects::stream(file, std::io::sink(), len)?.1 != revision.id
            {
                return Err("The saved audited GLB does not match its checksum.".into());
            }
        } else {
            revision.store(root, bytes)?;
        }
        let mut next = self.clone();
        next.candidate = Some(revision);
        next.write(root)?;
        Ok(next)
    }

    pub(crate) fn stage_archived(
        &self,
        project: &crate::projects::Project,
        card_id: &str,
        folder: &Path,
        expected_sha: &str,
    ) -> Result<(Self, crate::glb::Scene), String> {
        if self.candidate.is_some() {
            return Err("Resolve the pending candidate first.".into());
        }
        let rev = self
            .archived
            .iter()
            .find(|r| r.id() == expected_sha)
            .ok_or("That version is no longer in this archive.")?;
        let root = &project.root;
        let check_scope =
            || crate::viewer_inspect::check_card_path(root, &project.info.id, card_id, folder);
        check_scope()?;
        let relative = folder
            .strip_prefix(root)
            .map_err(|_| "Review card is outside the project.")?;
        let read_live = || {
            Self::from_stream(crate::projects::open_regular_member(
                root,
                &relative.join(INDEX),
            )?)
        };
        if read_live()? != *self {
            return Err("Review changed. Open the archive again.".into());
        }
        let object = rev.path(relative);
        let open = || {
            crate::projects::open_regular_member(root, &object)
                .map_err(|_| "Cannot open the archived GLB as a regular project file.")
        };
        let file = open()?;
        let stamp = file
            .metadata()
            .map_err(|_| "Cannot read the archived GLB metadata.")?;
        let mut scene = crate::glb::load_verified_stream(
            PathBuf::from("Archived model.glb"),
            file,
            expected_sha,
        )?;
        scene.name = rev.display_name().into();
        let _lock = self.lock(folder)?;
        check_scope()?;
        if read_live()? != *self
            || !crate::viewer_inspect::same_object(
                &stamp,
                &open()?
                    .metadata()
                    .map_err(|_| "Cannot recheck the archived GLB metadata.")?,
            )
        {
            return Err("Review or archived GLB changed during verification.".into());
        }
        let mut next = self.clone();
        next.candidate = Some(rev.clone());
        next.write(folder)?;
        Ok((next, scene))
    }

    pub fn accept(&self, root: &Path) -> Result<Self, String> {
        let mut state = self.clone();
        let candidate = state.candidate.take().ok_or("No pending candidate.")?;
        let _lock = self.lock(root)?;
        candidate.verify_file(root)?;
        let displaced = state.previous.take();
        state.previous = state.current.replace(candidate);
        let visible = |id: &str| {
            [&state.current, &state.previous]
                .into_iter()
                .flatten()
                .any(|r| r.id() == id)
        };
        // Re-importing a previously accepted hash must not create duplicates.
        state.archived.retain(|r| !visible(r.id()));
        if let Some(mut old) = displaced.filter(|r| !visible(r.id())) {
            let stream = crate::projects::open_regular_member(root, &old.path(Path::new("")))
                .map_err(|_| "Cannot open the Previous GLB for archiving.")?;
            let len = stream
                .metadata()
                .map_err(|_| "Cannot read the Previous GLB size.")?
                .len();
            if len == 0
                || len > crate::glb::MAX_FILE
                || crate::projects::stream(stream, std::io::sink(), len)
                    .map_err(|_| "Cannot verify the Previous GLB for archiving.")?
                    .1
                    != old.id
            {
                return Err("Cannot archive Previous: its saved GLB does not match.".into());
            }
            old.prop_return = None;
            state.archived.insert(0, old);
            state.archived.truncate(ARCHIVE_LIMIT);
        }
        state.write(root)?;
        Ok(state)
    }

    pub fn keep(&self, root: &Path) -> Result<Self, String> {
        let mut state = self.clone();
        state.candidate.take().ok_or("No pending candidate.")?;
        state.commit_from(root, self)
    }

    pub fn restore(&self, root: &Path) -> Result<Self, String> {
        let mut state = self.clone();
        if state.candidate.is_some() {
            return Err("Resolve the pending candidate before restoring.".into());
        }
        let previous = state.previous.as_ref().ok_or("No previous version.")?;
        previous.verify_file(root)?;
        std::mem::swap(&mut state.previous, &mut state.current);
        state.commit_from(root, self)
    }

    pub(crate) fn lease(root: &Path) -> Result<File, String> {
        fs::create_dir_all(root).map_err(|e| format!("Cannot create review workspace: {e}"))?;
        crate::projects::lease(root, ".review.lock")
    }

    pub(crate) fn lock(&self, root: &Path) -> Result<File, String> {
        let lock = Self::lease(root)?;
        crate::characters::require_active_managed_folder(root)?;
        if Self::open(root)? != *self {
            return Err(
                "Review workspace changed in another instance. Restart before saving.".into(),
            );
        }
        Ok(lock)
    }

    pub(crate) fn card_epoch(&self) -> u64 {
        self.card_epoch.unwrap_or(0)
    }

    /// The caller holds the Review lease and the card is still archived.
    pub(crate) fn rearm_archived_card(root: &Path, generation: u64) -> Result<(), String> {
        if crate::projects::checked(root, Path::new(INDEX))?.is_some_and(|m| !m.is_file()) {
            return Err("Archived Review index is unsafe.".into());
        }
        let mut review = Self::open(root)?;
        if review.card_epoch() > generation {
            return Err("Archived Review generation does not match the card.".into());
        }
        if review.card_epoch() != generation {
            review.card_epoch = Some(generation);
            review.write(root)?;
        }
        Ok(())
    }

    fn commit_from(self, root: &Path, previous: &Self) -> Result<Self, String> {
        let _lock = previous.lock(root)?;
        self.write(root)?;
        Ok(self)
    }

    fn write(&self, root: &Path) -> Result<(), String> {
        let write = || -> std::io::Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(root)?;
            serde_json::to_writer_pretty(
                file.as_file_mut(),
                &Manifest {
                    format: 1,
                    review: self.clone(),
                },
            )?;
            file.as_file_mut().write_all(b"\n")?;
            file.as_file().sync_all()?;
            file.persist(root.join(INDEX)).map_err(|e| e.error)?;
            #[cfg(unix)]
            {
                let _ = File::open(root).and_then(|d| d.sync_all());
            }
            Ok(())
        };
        write().map_err(|e| format!("Cannot save review index: {e}"))
    }
}

impl Revision {
    pub(crate) fn display_name(&self) -> &str {
        if self.name.contains(['/', '\\', ':']) || matches!(self.name.as_str(), "." | "..") {
            "Model.glb"
        } else {
            &self.name
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn verify_data(&self, bytes: &[u8]) -> bool {
        format!("{:x}", Sha256::digest(bytes)) == self.id
    }
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join("objects").join(format!("{}.glb", self.id))
    }

    fn verify_file(&self, root: &Path) -> Result<(), String> {
        let file =
            File::open(self.path(root)).map_err(|e| format!("Cannot open stored GLB: {e}"))?;
        let mut d = Sha256::new();
        let mut reader = BufReader::new(file);
        std::io::copy(&mut reader, &mut d).map_err(|e| format!("Cannot check stored GLB: {e}"))?;
        if format!("{:x}", d.finalize()) != self.id {
            return Err("Stored GLB does not match its saved revision.".into());
        }
        Ok(())
    }

    fn store(&self, root: &Path, bytes: &[u8]) -> Result<(), String> {
        let dir = root.join("objects");
        fs::create_dir_all(&dir).map_err(|e| format!("Cannot create model storage: {e}"))?;
        let dest = self.path(root);
        if dest.exists() {
            return self.verify_file(root);
        }
        let mut file = tempfile::NamedTempFile::new_in(&dir)
            .map_err(|e| format!("Cannot prepare GLB copy: {e}"))?;
        file.write_all(bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|e| format!("Cannot write GLB copy: {e}"))?;
        file.persist_noclobber(dest)
            .map_err(|e| format!("Cannot publish GLB copy: {e}"))?;
        #[cfg(unix)]
        {
            let _ = File::open(dir).and_then(|d| d.sync_all());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage_accept_reopen_restore_preserves_both_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let (one, slot) = Review::default().stage(p, "R16.glb", b"old").unwrap();
        assert!(slot == Slot::Current);
        let (two, slot) = one.stage(p, "Candidate.glb", b"new").unwrap();
        assert!(slot == Slot::Candidate);
        assert_eq!(two.current, one.current);
        assert!(two.stage(p, "Another.glb", b"another").is_err());
        let next = Review::open(p).unwrap().accept(p).unwrap();
        let saved = Review::open(p).unwrap();
        assert_eq!(next, saved);
        assert!(saved.candidate.is_none());
        assert_eq!(
            fs::read(saved.previous.as_ref().unwrap().path(p)).unwrap(),
            b"old"
        );
        assert_eq!(
            fs::read(saved.current.as_ref().unwrap().path(p)).unwrap(),
            b"new"
        );
        let restored = saved.restore(p).unwrap();
        assert_eq!(restored.current, one.current);
        assert_eq!(restored.previous, next.current);
    }
    #[test]
    fn keeping_current_does_not_replace_or_delete() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let (one, _) = Review::default().stage(p, "R16.glb", b"old").unwrap();
        let (same, slot) = one.stage(p, "same.glb", b"old").unwrap();
        assert_eq!(same, one);
        assert!(slot == Slot::Current);
        let (two, _) = one.stage(p, "Candidate.glb", b"new").unwrap();
        let candidate = two.candidate.as_ref().unwrap().path(p);
        assert_eq!(two.keep(p).unwrap(), one);
        assert!(candidate.is_file());
    }
    #[test]
    fn archive_is_bounded_and_reimporting_a_digest_keeps_one_accepted_binding() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let names = (0..ARCHIVE_LIMIT + 5)
            .map(|i| format!("version {i}"))
            .collect::<Vec<_>>();
        let mut state = Review::default()
            .stage(p, "Model.glb", names[0].as_bytes())
            .unwrap()
            .0;
        let evicted = state.current.as_ref().unwrap().clone();
        assert!(
            !fs::read_to_string(p.join(INDEX))
                .unwrap()
                .contains(r#""archived""#)
        );
        for name in &names[1..] {
            state = state
                .stage(p, "Model.glb", name.as_bytes())
                .unwrap()
                .0
                .accept(p)
                .unwrap();
        }
        let saved = Review::open(p).unwrap();
        assert_eq!(saved.archived.len(), ARCHIVE_LIMIT);
        assert!(saved.archived.iter().all(|r| r.id() != evicted.id()));
        assert!(evicted.path(p).is_file()); // retention never cleans up blobs
        let recalled = saved.archived[0].clone();
        let bytes = fs::read(recalled.path(p)).unwrap();
        let old_previous = saved.previous.as_ref().unwrap().clone();
        let pending = saved.stage(p, "Reimport.glb", &bytes).unwrap().0;
        assert_eq!(pending.archived, saved.archived); // it was already accepted
        let accepted = pending.accept(p).unwrap();
        assert_eq!(accepted.current.as_ref().unwrap().id(), recalled.id());
        assert_eq!(accepted.archived.len(), ARCHIVE_LIMIT);
        assert_eq!(accepted.archived[0].id(), old_previous.id());
        assert!(accepted.archived.iter().all(|r| r.id() != recalled.id()));
        assert_eq!(Review::open(p).unwrap(), accepted);
        assert_eq!(accepted.restore(p).unwrap().archived, accepted.archived);
    }

    #[test]
    fn archived_candidate_checks_exact_card_and_bytes_without_modifying_other_slots() {
        use crate::assets_catalog::{Catalog, Kind, tests::triangle};
        let tmp = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(tmp.path().join("app"));
        let project = lib.create("Archive").unwrap();
        let (catalog, a) = Catalog::default()
            .add(&project.root, "One.glb", Kind::Modular, &triangle(1.))
            .unwrap();
        let (catalog, _) = catalog
            .add(&project.root, "Two.glb", Kind::Modular, &triangle(2.))
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let b = a
            .stage(&folder, "B.glb", &triangle(2.))
            .unwrap()
            .0
            .accept(&folder)
            .unwrap();
        let c = b
            .stage(&folder, "C.glb", &triangle(3.))
            .unwrap()
            .0
            .accept(&folder)
            .unwrap();
        let original = &c.archived()[0];
        let file = original.path(&folder);
        let bytes = fs::read(&file).unwrap();
        let saved = fs::read(folder.join(INDEX)).unwrap();
        assert!(
            c.stage_archived(&project, &catalog.entries[1].id, &folder, original.id())
                .is_err()
        );
        assert!(
            c.stage_archived(
                &project,
                &card.id,
                &folder,
                c.previous.as_ref().unwrap().id()
            )
            .is_err()
        );
        fs::write(&file, b"broken").unwrap();
        assert!(
            c.stage_archived(&project, &card.id, &folder, original.id())
                .is_err()
        );
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(), saved);
        fs::write(&file, &bytes).unwrap();
        let (staged, preview) = c
            .stage_archived(&project, &card.id, &folder, original.id())
            .unwrap();
        assert_eq!(preview.bytes.as_ref(), &bytes);
        assert_eq!(staged.candidate.as_ref(), Some(original));
        assert_eq!(staged.current, c.current);
        assert_eq!(staged.previous, c.previous);
        assert_eq!(staged.archived, c.archived);
        assert_eq!(fs::read(file).unwrap(), bytes);
        assert_eq!(Review::open(&folder).unwrap(), staged);
        assert!(
            c.stage_archived(&project, &card.id, &folder, original.id())
                .is_err()
        );
        assert!(
            staged
                .stage_archived(&project, &card.id, &folder, original.id())
                .is_err()
        );
        assert_eq!(staged.keep(&folder).unwrap(), c);
        let (staged, _) = c
            .stage_archived(&project, &card.id, &folder, original.id())
            .unwrap();
        let accepted = staged.accept(&folder).unwrap();
        assert_eq!(accepted.current.as_ref(), Some(original));
        assert_eq!(accepted.previous, c.current);
        assert_eq!(accepted.archived[0].id(), c.previous.as_ref().unwrap().id());
        assert_eq!(accepted.archived.len(), 1);
    }

    #[test]
    fn refusing_a_corrupt_previous_keeps_the_candidate_and_archive_atomic() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let first = Review::default().stage(p, "First.glb", b"first").unwrap().0;
        let second = first
            .stage(p, "Second.glb", b"second")
            .unwrap()
            .0
            .accept(p)
            .unwrap();
        let pending = second.stage(p, "Third.glb", b"third").unwrap().0;
        let old = pending.previous.as_ref().unwrap().path(p);
        fs::write(&old, b"First").unwrap();
        let before = fs::read(p.join(INDEX)).unwrap();
        assert!(
            pending
                .accept(p)
                .unwrap_err()
                .contains("Cannot archive Previous")
        );
        assert_eq!(fs::read(p.join(INDEX)).unwrap(), before);
        assert_eq!(Review::open(p).unwrap(), pending);
        fs::write(&old, b"first").unwrap();
        assert_eq!(pending.accept(p).unwrap().archived[0].path(p), old);
    }

    #[test]
    fn stale_editor_and_corrupt_candidate_cannot_overwrite_index() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let stale = Review::open(p).unwrap();
        let (one, _) = stale.stage(p, "R16.glb", b"old").unwrap();
        assert!(stale.stage(p, "Other.glb", b"something else").is_err());
        let (two, _) = one.stage(p, "Candidate.glb", b"new").unwrap();
        fs::write(two.candidate.as_ref().unwrap().path(p), b"broken").unwrap();
        assert!(two.accept(p).is_err());
        assert_eq!(Review::open(p).unwrap(), two);
    }
}
