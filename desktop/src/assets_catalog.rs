//! Independent prop and modular-piece cards over the native GLB review store.
use crate::{
    character_ui::save_model_snapshot, characters::valid_digest, gallery::AssetReference, glb,
    workspace::Review,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(crate) mod registration;

pub(crate) const INDEX: &str = "assets.json";
const MAX_INDEX: u64 = 512 * 1024;
const MAX_ENTRIES: usize = 200;
const MAX_REFERENCES: usize = 40;
pub const MAX_BATCH: usize = 16;
pub(crate) const SOURCES: &str = "sources";
const MAX_BATCH_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Prop,
    Modular,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Prop => "PROP",
            Self::Modular => "MODULAR",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FbxImport {
    pub original: String,
    pub source_sha256: String,
    pub source_bytes: u64,
    pub model_sha256: String,
    pub model_bytes: u64,
}
impl FbxImport {
    pub(crate) fn valid(&self) -> bool {
        (40..=crate::production::STATIC_FBX_BYTES).contains(&self.source_bytes)
            && (1..=384 * 1024 * 1024).contains(&self.model_bytes)
            && valid_digest(&self.source_sha256)
            && valid_digest(&self.model_sha256)
            && !self.original.is_empty()
            && self.original.len() <= 160
            && !self
                .original
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
            && matches!(Path::new(&self.original).extension().and_then(|e|e.to_str()),Some(ext) if ext.eq_ignore_ascii_case("fbx"))
    }
    pub fn source_path(&self, card: &Path) -> PathBuf {
        card.join(SOURCES)
            .join(format!("{}.fbx", self.source_sha256))
    }
    pub fn model_path(&self, card: &Path) -> PathBuf {
        card.join("objects")
            .join(format!("{}.glb", self.model_sha256))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObjImport {
    pub original: String,
    pub originals: Vec<crate::production::Artifact>,
    pub model_sha256: String,
    pub model_bytes: u64,
}
impl ObjImport {
    pub(crate) fn valid(&self) -> bool {
        (1..=384 * 1024 * 1024).contains(&self.model_bytes)
            && valid_digest(&self.model_sha256)
            && crate::production::valid_obj_originals(&self.originals)
            && self
                .originals
                .iter()
                .any(|a| a.extension == "obj" && a.original == self.original)
    }
    pub fn path_for(card: &Path, a: &crate::production::Artifact) -> PathBuf {
        card.join(SOURCES)
            .join(format!("{}.{}", a.sha256, a.extension))
    }
    pub fn model_path(&self, card: &Path) -> PathBuf {
        card.join("objects")
            .join(format!("{}.glb", self.model_sha256))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GltfImport {
    pub original: String,
    pub originals: Vec<crate::production::Artifact>,
    pub model_sha256: String,
    pub model_bytes: u64,
}
impl GltfImport {
    pub(crate) fn valid(&self) -> bool {
        (1..=384 * 1024 * 1024).contains(&self.model_bytes)
            && valid_digest(&self.model_sha256)
            && crate::production::valid_asset_gltf_originals(&self.originals, &self.original)
    }
    pub(crate) fn path_for(card: &Path, file: &crate::production::Artifact) -> PathBuf {
        card.join(SOURCES).join(format!("{}.{}", file.sha256, file.extension))
    }
    pub(crate) fn model_path(&self, card: &Path) -> PathBuf {
        card.join("objects").join(format!("{}.glb", self.model_sha256))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ZipImport {
    pub entry: String,
    pub archive_sha256: String,
    pub archive_bytes: u64,
    pub member_sha256: String,
    pub member_bytes: u64,
    pub model_sha256: String,
    pub model_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obj_originals: Vec<crate::production::Artifact>,
}

impl ZipImport {
    pub(crate) fn valid(&self) -> bool {
        (22..=crate::production::ASSET_ZIP_BYTES).contains(&self.archive_bytes)
            && (1..=384 * 1024 * 1024).contains(&self.model_bytes)
            && [
                &self.archive_sha256,
                &self.member_sha256,
                &self.model_sha256,
            ]
            .iter()
            .all(|sha| valid_digest(sha))
            && match crate::production::asset_zip_model_format(&self.entry) {
                Some("FBX") => {
                    self.obj_originals.is_empty()
                        && (40..=crate::production::STATIC_FBX_BYTES).contains(&self.member_bytes)
                }
                Some("GLB") => {
                    self.obj_originals.is_empty()
                        && self.member_bytes == self.model_bytes
                        && self.member_bytes <= crate::production::ASSET_ZIP_BYTES
                        && self.member_sha256 == self.model_sha256
                }
                Some("OBJ") => {
                    let name = self.entry.rsplit('/').next().unwrap_or(&self.entry);
                    crate::production::valid_obj_originals(&self.obj_originals)
                        && self.obj_originals.iter().any(|a| {
                            a.extension == "obj"
                                && a.original == name
                                && a.sha256 == self.member_sha256
                                && a.bytes == self.member_bytes
                        })
                        && self.obj_originals.iter().all(|a| {
                            crate::production::asset_zip_obj_original(&self.entry, &a.original)
                        })
                }
                _ => false,
            }
    }

    pub fn archive_path(&self, card: &Path) -> PathBuf {
        card.join(SOURCES)
            .join(format!("{}.zip", self.archive_sha256))
    }

    pub fn fbx_path(&self, card: &Path) -> Option<PathBuf> {
        (crate::production::asset_zip_model_format(&self.entry) == Some("FBX")).then(|| {
            card.join(SOURCES)
                .join(format!("{}.fbx", self.member_sha256))
        })
    }

    pub fn model_path(&self, card: &Path) -> PathBuf {
        card.join("objects")
            .join(format!("{}.glb", self.model_sha256))
    }
}

fn save_source(path: &Path, bytes: &[u8]) -> Result<(), String> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
        .map_err(|e| e.to_string())
}

enum SourceSnapshot {
    Fbx(crate::production::FbxSourceSnapshot),
    Obj(crate::production::ObjSourceSnapshot),
    Gltf(crate::production::AssetGltfSnapshot),
    Zip(crate::production::AssetZipSnapshot),
}
enum SourceCheck {
    Fbx(crate::production::FbxSourceSnapshot),
    Obj(String, crate::production::ObjSourceCheck),
    Gltf(String, crate::production::AssetGltfSnapshot),
    Zip(String, crate::production::AssetZipCheck),
}
impl SourceCheck {
    fn check(&self) -> Result<(), String> {
        let (original, result) = match self {
            Self::Fbx(s) => (&s.original.original, s.check_source()),
            Self::Obj(name, s) => (name, s.check()),
            Self::Gltf(name, s) => (name, s.check_input_members()),
            Self::Zip(name, s) => (name, s.check()),
        };
        result.map_err(|e| format!("{original}: {e} Nothing was imported."))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_batch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fbx_import: Option<FbxImport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) obj_import: Option<ObjImport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) gltf_import: Option<GltfImport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) zip_import: Option<ZipImport>,
    approved: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gallery_references: Vec<AssetReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prop_jobs: Vec<crate::asset_jobs::Job>,
}

impl Asset {
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join("assets").join(&self.id)
    }

    pub fn preview_path(&self, root: &Path, revision: &str) -> PathBuf {
        self.path(root).join(format!("preview-{revision}.png"))
    }

    pub fn export_ready(&self, review: &Review) -> bool {
        review.candidate.is_none()
            && review
                .current
                .as_ref()
                .is_some_and(|r| self.approved.as_deref() == Some(r.id()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAsset {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
}

impl PendingAsset {
    fn has_extension(&self, kind: &str) -> bool {
        self.path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case(kind))
    }
    pub fn from_path(path: PathBuf, kind: Kind) -> Result<Self, String> {
        Self::from_scoped_path(path, kind, false)
    }
    fn from_scoped_path(path: PathBuf, kind: Kind, scoped: bool) -> Result<Self, String> {
        if !path.is_absolute()
            || !path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                ["glb", "fbx", "obj", "zip"]
                    .iter()
                    .any(|ext| e.eq_ignore_ascii_case(ext)) || (scoped && e.eq_ignore_ascii_case("gltf"))
            })
        {
            return Err("Choose absolute paths to GLB, binary FBX, OBJ or ZIP files.".into());
        }
        let name: String = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        Ok(Self {
            path,
            kind,
            name: if name.trim().is_empty() {
                "Untitled asset".into()
            } else {
                name
            },
        })
    }

    pub fn rename(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if !valid_name(name) {
            return Err(
                "Enter an asset name of 1–64 characters, without control characters.".into(),
            );
        }
        self.name = name.to_owned();
        Ok(())
    }
}

fn valid_name(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 64 && !s.chars().any(|c| c.is_control())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub active: Option<String>,
    pub entries: Vec<Asset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prop_batches: Vec<crate::prop_batches::Batch>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    registered_imports: BTreeMap<String, registration::Receipt>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    catalog: Catalog,
}

pub type ReviewIndex = HashMap<String, Review>;

pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("asset-")
        .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl Catalog {
    pub fn open(root: &Path) -> Result<Self, String> {
        let file = match File::open(root.join(INDEX)) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Cannot open asset catalog: {e}")),
        };
        Self::from_stream(file)
    }

    pub(crate) fn from_stream(file: impl Read) -> Result<Self, String> {
        let mut bytes = Vec::new();
        file.take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read asset catalog: {e}"))?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Asset catalog exceeds its size limit.".into());
        }
        let m: Manifest = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Cannot read asset catalog: {e}"))?;
        let mut ids = HashSet::new();
        if m.format != 1
            || m.catalog.entries.len() > MAX_ENTRIES
            || m.catalog.prop_batches.len() > crate::prop_batches::MAX_BATCHES
            || {
                let mut ids = HashSet::new();
                m.catalog
                    .prop_batches
                    .iter()
                    .any(|b| !b.valid() || !ids.insert(&b.id))
            }
            || m.catalog.entries.iter().any(|a| {
                !valid_id(&a.id)
                    || !ids.insert(&a.id)
                    || !valid_name(&a.name)
                    || a.import_batch.as_deref().is_some_and(|id| !valid_id(id))
                    || a.fbx_import.as_ref().is_some_and(|origin| !origin.valid())
                    || a.obj_import.as_ref().is_some_and(|origin| !origin.valid())
                    || a.gltf_import.as_ref().is_some_and(|origin| !origin.valid())
                    || a.zip_import.as_ref().is_some_and(|origin| !origin.valid())
                    || [
                        a.fbx_import.is_some(),
                        a.obj_import.is_some(),
                        a.gltf_import.is_some(),
                        a.zip_import.is_some(),
                    ]
                    .into_iter()
                    .filter(|x| *x)
                    .count()
                        > 1
                    || a.approved.as_ref().is_some_and(|id| !valid_digest(id))
                    || a.prop_jobs.len() > crate::asset_jobs::MAX_JOBS
                    || {
                        let mut seen = HashSet::new();
                        a.prop_jobs.iter().any(|j| {
                            !j.valid()
                                || !seen.insert(&j.id)
                                || !a.gallery_references.contains(&j.reference)
                        })
                    }
                    || a.gallery_references.len() > MAX_REFERENCES
                    || {
                        let mut seen = HashSet::new();
                        a.gallery_references
                            .iter()
                            .any(|r| !r.valid() || !seen.insert(&r.image.sha256))
                    }
            })
            || {
                let mut receipts=HashSet::new();
                m.catalog.registered_imports.len()>MAX_ENTRIES
                    || m.catalog.registered_imports.iter().any(|(key,r)|
                        !valid_digest(key) || !r.valid() || !ids.contains(&r.asset_id)
                            || !receipts.insert(&r.asset_id))
            }
            || m.catalog
                .active
                .as_ref()
                .is_some_and(|id| !ids.contains(id))
        {
            return Err("Invalid asset catalog.".into());
        }
        Ok(m.catalog)
    }

    pub fn get(&self, id: &str) -> Option<&Asset> {
        self.entries.iter().find(|a| a.id == id)
    }

    pub fn selected(&self) -> Option<&Asset> {
        self.active.as_deref().and_then(|id| self.get(id))
    }

    pub fn summaries(&self, root: &Path) -> ReviewIndex {
        self.entries
            .iter()
            .filter_map(|a| Review::open(&a.path(root)).ok().map(|r| (a.id.clone(), r)))
            .collect()
    }

    pub(crate) fn lock(&self, root: &Path) -> Result<File, String> {
        fs::create_dir_all(root).map_err(|e| format!("Cannot create asset catalog: {e}"))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(".assets.lock"))
            .map_err(|e| format!("Cannot open asset catalog lock: {e}"))?;
        lock.try_lock()
            .map_err(|e| format!("Asset catalog is busy: {e}"))?;
        if Self::open(root)? != *self {
            return Err("Asset catalog changed in another instance. Reopen AetherFlow.".into());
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
            return Err("Asset catalog exceeds its size limit.".into());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(root)
            .map_err(|e| format!("Cannot prepare asset catalog save: {e}"))?;
        tmp.write_all(&bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| format!("Cannot write asset catalog: {e}"))?;
        tmp.persist(root.join(INDEX))
            .map_err(|e| format!("Cannot publish asset catalog: {}", e.error))?;
        #[cfg(unix)]
        let _ = File::open(root).and_then(|d| d.sync_all());
        Ok(())
    }

    fn edit(
        &self,
        root: &Path,
        change: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut next = self.clone();
        change(&mut next)?;
        if next != *self {
            let _lock = self.lock(root)?;
            next.write(root)?;
        }
        Ok(next)
    }

    // Minimal catalog harness for tests that focus on revision state.
    #[cfg(test)]
    pub fn add(
        &self,
        root: &Path,
        filename: &str,
        kind: Kind,
        bytes: &[u8],
    ) -> Result<(Self, Review), String> {
        if self.entries.len() >= MAX_ENTRIES {
            return Err("This catalog can contain up to 200 assets.".into());
        }
        let _lock = self.lock(root)?;
        let folder = root.join("assets");
        fs::create_dir_all(&folder).map_err(|e| format!("Cannot create asset storage: {e}"))?;
        let dir = tempfile::Builder::new()
            .prefix("asset-")
            .rand_bytes(6)
            .tempdir_in(&folder)
            .map_err(|e| format!("Cannot create asset: {e}"))?;
        let id = dir
            .path()
            .file_name()
            .and_then(|x| x.to_str())
            .filter(|id| valid_id(id))
            .ok_or("Cannot create asset ID.")?
            .to_owned();
        let name: String = Path::new(filename)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let (review, _) = Review::default().stage(dir.path(), filename, bytes)?;
        let mut next = self.clone();
        next.active = Some(id.clone());
        next.entries.push(Asset {
            id,
            name: if name.trim().is_empty() {
                "Untitled asset".into()
            } else {
                name
            },
            kind,
            import_batch: None,
            fbx_import: None,
            obj_import: None,
            gltf_import: None,
            zip_import: None,
            approved: None,
            gallery_references: Vec::new(),
            prop_jobs: Vec::new(),
        });
        next.write(root)?;
        let _ = dir.keep();
        Ok((next, review))
    }

    /// Publish into the catalog only after all inputs and previews are staged.
    /// Temporary asset folders have no index entry and are not backed up.
    pub fn import_batch(
        &self,
        root: &Path,
        entries: &[PendingAsset],
    ) -> Result<(Self, ReviewIndex), String> {
        self.import_batch_scoped(root,entries,None)
    }

    fn import_batch_scoped(
        &self,root:&Path,entries:&[PendingAsset],mut pin:Option<registration::Pin>,
    )->Result<(Self,ReviewIndex),String> {
        if pin.is_some() && entries.len()!=1 {
            return Err("Register one exact initial inbox model at a time.".into());
        }
        if entries.is_empty()
            || entries.len() > MAX_BATCH
            || self.entries.len() + entries.len() > MAX_ENTRIES
        {
            return Err(format!(
                "Choose 1–{MAX_BATCH} files, within the 200-card project limit."
            ));
        }
        let _lock = if pin.is_some() {
            let lock=crate::projects::lease(root,".assets.lock")?;
            if registration::open_catalog(root)?!=*self {
                return Err("The Asset catalog changed before registration.".into());
            }
            lock
        } else {self.lock(root)?};
        let folder = root.join("assets");
        match fs::symlink_metadata(&folder) {
            Ok(m) if m.is_dir() && crate::projects::ordinary(&m) => (),
            Ok(_) => return Err("Asset storage is not a regular project directory.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&folder).map_err(|e| format!("Cannot create asset storage: {e}"))?
            }
            Err(e) => return Err(e.to_string()),
        }
        let mut digests = HashSet::new();
        for a in &self.entries {
            let r = if pin.is_some() {crate::viewer_inspect::review(root,&a.path(root))?}
                else {Review::open(&a.path(root))?};
            if pin.is_some() {digests.extend(r.archived().iter().map(|rev|rev.id().to_owned()));}
            for rev in [r.current, r.candidate, r.previous].into_iter().flatten() {
                digests.insert(rev.id().to_owned());
            }
        }

        let mut next = self.clone();
        let mut dirs = Vec::new();
        let mut reviews = ReviewIndex::new();
        let mut total = 0u64;
        let mut batch = None;
        let mut sources_checks = Vec::new();
        for entry in entries {
            let name = &entry.name;
            let file = (|| {
                if !valid_name(name) {
                    return Err("Invalid asset name.".to_string());
                }
                PendingAsset::from_scoped_path(entry.path.clone(), entry.kind, pin.is_some())?;
                let prepared=pin.as_mut().and_then(registration::Pin::take_prepared);
                let (model, snapshot) = if let Some((scene, snapshot))=prepared {
                    total += match snapshot.as_ref() {
                        Some(SourceSnapshot::Zip(source)) => source.bytes().len() as u64
                            + source.fbx.as_ref().map_or(0, |bytes| bytes.len() as u64)
                            + source.obj.as_ref().map_or(0, |obj| obj.encoded_size()),
                        Some(SourceSnapshot::Fbx(source)) => source.original.bytes,
                        Some(SourceSnapshot::Obj(source)) => source.encoded_size(),
                        Some(SourceSnapshot::Gltf(source)) => source.originals().map(|(a, _)| a.bytes).sum(),
                        None => 0,
                    };
                    (scene, snapshot)
                } else if pin.is_some() {
                    return Err("The immutable staged model is missing.".into());
                } else if entry.has_extension("fbx") {
                    let source = crate::production::FbxSourceSnapshot::from_path(
                        &entry.path,
                        MAX_BATCH_BYTES - total,
                    )?;
                    let model = source.scene()?;
                    total += source.original.bytes;
                    (model, Some(SourceSnapshot::Fbx(source)))
                } else if entry.has_extension("obj") {
                    let source = crate::production::ObjSourceSnapshot::from_path(
                        &entry.path,
                        MAX_BATCH_BYTES - total,
                    )?;
                    let model = source.scene()?;
                    total += source.encoded_size();
                    (model, Some(SourceSnapshot::Obj(source)))
                } else if entry.has_extension("zip") {
                    let (source, model) = crate::production::AssetZipSnapshot::from_path(
                        &entry.path,
                        MAX_BATCH_BYTES - total,
                    )?;
                    total += source.bytes().len() as u64
                        + source.fbx.as_ref().map_or(0, |bytes| bytes.len() as u64)
                        + source.obj.as_ref().map_or(0, |obj| obj.encoded_size());
                    (model, Some(SourceSnapshot::Zip(source)))
                } else {
                    let m = fs::symlink_metadata(&entry.path).map_err(|e| e.to_string())?;
                    if !m.is_file() || !crate::projects::ordinary(&m) {
                        return Err("Select a regular GLB file, not a link.".into());
                    }
                    let input = File::open(&entry.path).map_err(|e| e.to_string())?;
                    if total.saturating_add(input.metadata().map_err(|e| e.to_string())?.len())
                        > MAX_BATCH_BYTES
                    {
                        return Err(
                            "The combined imported and derived asset files exceed 1 GiB.".into(),
                        );
                    }
                    (glb::load_stream(entry.path.clone(), input, None)?, None)
                };
                total = total.saturating_add(model.bytes.len() as u64);
                if total > MAX_BATCH_BYTES {
                    return Err(
                        "The combined imported and derived asset files exceed 1 GiB.".into(),
                    );
                }
                if !digests.insert(format!("{:x}", Sha256::digest(&*model.bytes))) {
                    return Err(
                        "Duplicate GLB bytes in this queue or in an existing asset revision."
                            .into(),
                    );
                }
                let dir = tempfile::Builder::new()
                    .prefix("asset-")
                    .rand_bytes(6)
                    .tempdir_in(&folder)
                    .map_err(|e| format!("Cannot stage asset: {e}"))?;
                let id = dir
                    .path()
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_id(s))
                    .ok_or("Cannot create asset ID.")?
                    .to_owned();
                let (review, _) = Review::default().stage(dir.path(), &model.name, &model.bytes)?;
                let current = review.current.as_ref().ok_or("Missing staged GLB.")?;
                let preview = dir.path().join(format!("preview-{}.png", current.id()));
                save_model_snapshot(&model, &preview)?;
                let sources = dir.path().join(SOURCES);
                let mut fbx_import = None;
                let mut obj_import = None;
                let mut gltf_import = None;
                let mut zip_import = None;
                if snapshot.is_some() {
                    fs::create_dir(&sources).map_err(|e| e.to_string())?;
                }
                match snapshot {
                    Some(SourceSnapshot::Fbx(source)) => {
                        let origin = FbxImport {
                            original: source.original.original.clone(),
                            source_sha256: source.original.sha256.clone(),
                            source_bytes: source.original.bytes,
                            model_sha256: current.id().into(),
                            model_bytes: model.bytes.len() as u64,
                        };
                        if !origin.valid() {
                            return Err("Invalid asset FBX provenance.".into());
                        }
                        source.copy_original(&origin.source_path(dir.path()))?;
                        sources_checks.push(SourceCheck::Fbx(source));
                        fbx_import = Some(origin);
                    }
                    Some(SourceSnapshot::Obj(source)) => {
                        let origin = ObjImport {
                            original: source.name().into(),
                            originals: source.originals().map(|(a, _)| a.clone()).collect(),
                            model_sha256: current.id().into(),
                            model_bytes: model.bytes.len() as u64,
                        };
                        if !origin.valid() {
                            return Err("Invalid asset OBJ provenance.".into());
                        }
                        let mut written = HashSet::new();
                        for (a, bytes) in source.originals() {
                            let path = ObjImport::path_for(dir.path(), a);
                            if written.insert(path.clone()) {
                                OpenOptions::new()
                                    .create_new(true)
                                    .write(true)
                                    .open(path)
                                    .and_then(|mut f| {
                                        f.write_all(bytes)?;
                                        f.sync_all()
                                    })
                                    .map_err(|e| e.to_string())?;
                            }
                        }
                        sources_checks.push(SourceCheck::Obj(
                            origin.original.clone(),
                            source.into_source_check(),
                        ));
                        obj_import = Some(origin);
                    }
                    Some(SourceSnapshot::Gltf(source)) => {
                        let origin = GltfImport {
                            original: entry.path.file_name().and_then(|name| name.to_str())
                                .ok_or("Missing glTF name.")?.to_owned(),
                            originals: source.originals().map(|(a, _)| a.clone()).collect(),
                            model_sha256: current.id().into(),
                            model_bytes: model.bytes.len() as u64,
                        };
                        if !origin.valid() {
                            return Err("Invalid asset glTF provenance.".into());
                        }
                        let mut written = HashSet::new();
                        for (a, bytes) in source.originals() {
                            let path = GltfImport::path_for(dir.path(), a);
                            if written.insert(path.clone()) {
                                save_source(&path, bytes)?;
                            }
                        }
                        sources_checks.push(SourceCheck::Gltf(origin.original.clone(), source));
                        gltf_import = Some(origin);
                    }
                    Some(SourceSnapshot::Zip(source)) => {
                        let origin = ZipImport {
                            entry: source.entry.clone(),
                            archive_sha256: source.archive_sha256.clone(),
                            archive_bytes: source.bytes().len() as u64,
                            member_sha256: source.member_sha256.clone(),
                            member_bytes: source.member_bytes,
                            model_sha256: current.id().into(),
                            model_bytes: model.bytes.len() as u64,
                            obj_originals: source.obj.as_ref().map_or_else(Vec::new, |obj| {
                                obj.originals().map(|(a, _)| a.clone()).collect()
                            }),
                        };
                        if !origin.valid() {
                            return Err("Invalid asset ZIP provenance.".into());
                        }
                        save_source(&origin.archive_path(dir.path()), source.bytes())?;
                        if let Some(raw) = source.fbx.as_ref() {
                            save_source(
                                &origin.fbx_path(dir.path()).ok_or("Missing FBX entry.")?,
                                raw,
                            )?;
                        }
                        if let Some(obj) = source.obj.as_ref() {
                            let mut written = HashSet::new();
                            for (a, bytes) in obj.originals() {
                                let path = ObjImport::path_for(dir.path(), a);
                                if written.insert(path.clone()) {
                                    save_source(&path, bytes)?;
                                }
                            }
                        }
                        sources_checks
                            .push(SourceCheck::Zip(entry.name.clone(), source.into_check()));
                        zip_import = Some(origin);
                    }
                    None => (),
                }
                #[cfg(unix)]
                if fbx_import.is_some() || obj_import.is_some() || gltf_import.is_some() || zip_import.is_some() {
                    File::open(&sources)
                        .and_then(|f| f.sync_all())
                        .map_err(|e| e.to_string())?;
                }
                #[cfg(unix)]
                File::open(dir.path())
                    .and_then(|f| f.sync_all())
                    .map_err(|e| e.to_string())?;
                Ok((id, dir, review, fbx_import, obj_import, gltf_import, zip_import))
            })()
            .map_err(|e: String| format!("{name}: {e} Nothing was imported."))?;
            let (id, dir, review, fbx_import, obj_import, gltf_import, zip_import) = file;
            if entries.len() > 1 && batch.is_none() {
                batch = Some(id.clone());
            }
            if let Some(p)=&pin {
                if review.current.as_ref().is_none_or(|r|r.id()!=p.original_sha256)
                    || next.registered_imports.insert(p.key.clone(),registration::Receipt{
                        asset_id:id.clone(),request_sha256:p.request_sha256.clone(),original_sha256:p.original_sha256.clone()
                    }).is_some() {
                    return Err("The initial Asset digest or registration key changed.".into());
                }
            } else if reviews.is_empty() {
                next.active = Some(id.clone());
            }
            next.entries.push(Asset {
                id: id.clone(),
                name: name.clone(),
                kind: entry.kind,
                import_batch: batch.clone(),
                fbx_import,
                obj_import,
                gltf_import,
                zip_import,
                approved: None,
                gallery_references: Vec::new(),
                prop_jobs: Vec::new(),
            });
            reviews.insert(id, review);
            dirs.push(dir);
        }
        #[cfg(unix)]
        File::open(&folder)
            .and_then(|f| f.sync_all())
            .map_err(|e| format!("Cannot sync staged assets: {e}"))?;
        for source in &sources_checks {
            source.check()?;
        }
        if let Some(pin)=&pin {
            let (actual,info)=crate::projects::inspect_project(root)?;
            if actual!=root || info.id!=pin.project_id || registration::open_catalog(root)?!=*self {
                return Err("The project or Asset catalog changed before publication.".into());
            }
        }
        next.write(root)?;
        for dir in dirs {
            let _ = dir.keep();
        }
        Ok((next, reviews))
    }

    pub(crate) fn attach_gallery_reference(
        &self,
        root: &Path,
        id: &str,
        reference: AssetReference,
    ) -> Result<(Self, bool), String> {
        // Check the snapshot even for a duplicate-only action.
        let _lock = self.lock(root)?;
        let existing = self
            .get(id)
            .ok_or("Asset does not exist in this project.")?;
        if !crate::projects::checked(root, &Path::new("assets").join(&existing.id))?
            .is_some_and(|m| m.is_dir())
        {
            return Err("The asset's model folder is missing.".into());
        }
        if !reference.valid() {
            return Err("Invalid managed Gallery reference.".into());
        }
        if let Some(old) = existing
            .gallery_references
            .iter()
            .find(|r| r.image.sha256 == reference.image.sha256)
        {
            if old.preview_sha256 != reference.preview_sha256
                || old.image.extension != reference.image.extension
            {
                return Err(
                    "The saved reference files no longer match their recorded checksums.".into(),
                );
            }
            return Ok((self.clone(), false));
        }
        if existing.gallery_references.len() >= MAX_REFERENCES {
            return Err("An asset can have up to 40 Gallery references.".into());
        }
        let mut next = self.clone();
        let card = next
            .entries
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or("Asset is missing.")?;
        card.gallery_references.push(reference);
        next.write(root)?;
        Ok((next, true))
    }

    pub(crate) fn start_prop_job(
        &self,
        root: &Path,
        asset: &str,
        reference: &AssetReference,
        baseline: &str,
        title: &str,
        goal: &str,
    ) -> Result<(Self, String), String> {
        use crate::asset_jobs::{self, Job};
        let _lock = self.lock(root)?;
        let a = self.get(asset).ok_or("Target asset no longer exists.")?;
        if a.kind != Kind::Prop || !a.gallery_references.contains(reference) {
            return Err("Choose an existing prop with the selected Gallery reference.".into());
        }
        let review = asset_jobs::load_review(root, asset)?;
        let _review_lock = review.lock(&a.path(root))?;
        asset_jobs::check_baseline(&review, baseline)?;
        asset_jobs::verify_target_bytes(root, asset, baseline)?;
        asset_jobs::check_reference(root, reference)?;
        let title = title.trim();
        let goal = goal.trim();
        if let Some(job) = a.prop_jobs.iter().find(|j| {
            j.title == title
                && j.goal == goal
                && j.reference == *reference
                && j.baseline_sha256 == baseline
        }) {
            return Ok((self.clone(), job.id.clone()));
        }
        if a.prop_jobs.len() >= asset_jobs::MAX_JOBS {
            return Err("This prop card has reached the 16-job limit.".into());
        }
        let job = Job::create(root, title, goal, reference.clone(), baseline.into())?;
        if a.prop_jobs.iter().any(|j| j.id == job.id) {
            return Err("Could not allocate a unique job ID. Try again.".into());
        }
        let id = job.id.clone();
        let mut next = self.clone();
        next.entries
            .iter_mut()
            .find(|a| a.id == asset)
            .ok_or("Target asset no longer exists.")?
            .prop_jobs
            .push(job);
        next.write(root)?;
        Ok((next, id))
    }

    pub fn new_prop_batch(&self, root: &Path, name: &str) -> Result<(Self, String), String> {
        if self.prop_batches.len() >= crate::prop_batches::MAX_BATCHES {
            return Err("The project has reached the prop batch limit.".into());
        }
        let batch = crate::prop_batches::Batch::new(root, name)?;
        let id = batch.id.clone();
        let next = self.edit(root, |next| {
            if next.prop_batches.iter().any(|b| b.id == id) {
                return Err("Could not allocate a unique batch ID.".into());
            }
            next.prop_batches.push(batch);
            Ok(())
        })?;
        Ok((next, id))
    }

    pub fn toggle_prop_batch_member(
        &self,
        root: &Path,
        id: &str,
        member: crate::prop_batches::Member,
    ) -> Result<Self, String> {
        self.edit(root, |next| {
            let b = next
                .prop_batches
                .iter_mut()
                .find(|b| b.id == id)
                .ok_or("The prop batch no longer exists.")?;
            if let Some(index) = b.members.iter().position(|m| m == &member) {
                b.members.remove(index);
                return Ok(());
            }
            if b.members.len() >= crate::prop_batches::MAX_MEMBERS {
                return Err("This prop batch already contains 8 jobs.".into());
            }
            if b.members.iter().any(|m| m.asset_id == member.asset_id) {
                return Err(
                    "Remove the other job for this card before adding a replacement.".into(),
                );
            }
            member.resolve(self)?;
            b.members.push(member);
            Ok(())
        })
    }

    pub fn select(&self, root: &Path, id: &str) -> Result<Self, String> {
        let asset = self.get(id).ok_or("Asset does not exist.")?;
        if !asset.path(root).is_dir() {
            return Err("The asset's model folder is missing.".into());
        }
        self.edit(root, |next| {
            next.active = Some(id.to_owned());
            Ok(())
        })
    }

    pub fn set_kind(&self, root: &Path, id: &str, kind: Kind) -> Result<Self, String> {
        self.edit(root, |next| {
            next.entries
                .iter_mut()
                .find(|a| a.id == id)
                .ok_or("Asset does not exist.")?
                .kind = kind;
            Ok(())
        })
    }

    pub fn approve(&self, root: &Path, id: &str, revision: &str) -> Result<Self, String> {
        let asset = self.get(id).ok_or("Asset does not exist.")?;
        let latest = Review::open(&asset.path(root))?;
        if latest.candidate.is_some()
            || !latest.current.as_ref().is_some_and(|r| r.id() == revision)
        {
            return Err("The review changed before approval. Reopen Current and try again.".into());
        }
        self.edit(root, |next| {
            next.entries
                .iter_mut()
                .find(|a| a.id == id)
                .ok_or("Asset does not exist.")?
                .approved = Some(revision.to_owned());
            Ok(())
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::workspace::Slot;

    pub(crate) fn triangle(w: f32) -> Vec<u8> {
        let doc = serde_json::json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
            "nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3",
              "min":[0,0,0],"max":[w,1,0]}]
        });
        let mut j = serde_json::to_vec(&doc).unwrap();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let mut out = b"glTF".to_vec();
        let size = (12 + 8 + j.len() + 8 + 36) as u32;
        for n in [2, size, j.len() as u32, 0x4e4f534a] {
            out.extend(n.to_le_bytes());
        }
        out.extend(&j);
        out.extend(36u32.to_le_bytes());
        out.extend(0x004e4942u32.to_le_bytes());
        for v in [0., 0., 0., w, 0., 0., 0., 1., 0.] {
            out.extend(v.to_le_bytes());
        }
        out
    }

    pub(crate) fn input(base: &Path, file: &str, data: &[u8], kind: Kind) -> PendingAsset {
        let p = base.join(file);
        fs::write(&p, data).unwrap();
        PendingAsset::from_path(p, kind).unwrap()
    }

    #[test]
    fn batch_rolls_back_after_a_good_model_when_later_input_or_digest_fails() {
        let t = tempfile::tempdir().unwrap();
        let a = input(t.path(), "first.glb", &triangle(1.), Kind::Prop);
        let b = input(t.path(), "duplicate.glb", &triangle(1.), Kind::Modular);
        let bad = input(t.path(), "broken.glb", b"glTF", Kind::Modular);
        let root = t.path().join("project");
        fs::create_dir(&root).unwrap();

        for (next, message) in [(bad, "broken:"), (b, "Duplicate GLB")] {
            let failure = Catalog::default()
                .import_batch(&root, &[a.clone(), next])
                .unwrap_err();
            assert!(failure.contains(message), "{failure}");
            assert!(failure.contains("Nothing was imported."));
            assert!(!root.join(INDEX).exists());
            assert_eq!(fs::read_dir(root.join("assets")).unwrap().count(), 0);
        }
        assert!(PendingAsset::from_path(PathBuf::from("a.glb"), Kind::Prop).is_err());
    }

    #[test]
    fn batch_survives_backup_with_distinct_reviews_and_rejects_stale_or_existing_bytes() {
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Asset batch").unwrap();
        let mut a = input(t.path(), "Lantern.glb", &triangle(1.), Kind::Prop);
        a.rename("Лампа").unwrap();
        assert!(
            a.rename(
                "foo
bar"
            )
            .is_err()
        );
        let b = input(t.path(), "Arch.glb", &triangle(2.), Kind::Modular);
        let root = &project.root;
        let (catalog, reviews) = Catalog::default()
            .import_batch(root, &[a.clone(), b.clone()])
            .unwrap();
        assert_eq!(catalog.selected().unwrap().name, "Лампа");
        let (first, second) = (&catalog.entries[0], &catalog.entries[1]);
        assert_eq!(first.import_batch, second.import_batch);
        assert!(first.import_batch.is_some());
        assert_eq!((first.kind, second.kind), (Kind::Prop, Kind::Modular));
        assert_eq!(fs::read_dir(root.join("assets")).unwrap().count(), 2);

        for (asset, from) in [(first, &a), (second, &b)] {
            let revision = reviews[&asset.id].current.as_ref().unwrap();
            assert!(asset.preview_path(root, revision.id()).exists());
            assert_eq!(
                fs::read(revision.path(&asset.path(root))).unwrap(),
                fs::read(&from.path).unwrap()
            );
            assert!(!asset.export_ready(&reviews[&asset.id]));
        }
        let c = input(t.path(), "New.glb", &triangle(3.), Kind::Prop);
        assert!(
            Catalog::default()
                .import_batch(root, std::slice::from_ref(&c))
                .unwrap_err()
                .contains("changed")
        );
        assert!(
            catalog
                .import_batch(root, &[c, b])
                .unwrap_err()
                .contains("Duplicate GLB")
        );
        assert_eq!(Catalog::open(root).unwrap(), catalog);
        assert_eq!(fs::read_dir(root.join("assets")).unwrap().count(), 2);
        let revision = reviews[&second.id].current.as_ref().unwrap();
        let approved = catalog.approve(root, &second.id, revision.id()).unwrap();
        let (changed, slot) = reviews[&first.id]
            .stage(&first.path(root), "Rev.glb", &triangle(4.))
            .unwrap();
        assert!(slot == Slot::Candidate);
        let backup = lib.backup(&project, None).unwrap();
        let restore = lib.restore(&backup).unwrap();
        let reopened = Catalog::open(&restore.root).unwrap();
        assert_eq!(reopened, approved);
        let states = reopened.summaries(&restore.root);
        assert_eq!(states[&first.id], changed);
        assert_eq!(states[&second.id], reviews[&second.id]);
        assert!(reopened.entries[1].export_ready(&states[&second.id]));
        assert_eq!(
            fs::read(revision.path(&second.path(&restore.root))).unwrap(),
            triangle(2.)
        );
    }

    #[test]
    fn asset_fbx_mixed_batch_does_not_publish_when_fbx_is_invalid() {
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("FBX rejection").unwrap();
        let glb = input(t.path(), "valid.glb", &triangle(1.), Kind::Prop);
        let invalid = input(
            t.path(),
            "not binary.FBX",
            b"; FBX ASCII sample that never enters the Blender worker",
            Kind::Modular,
        );
        let batch = Catalog::default().import_batch(&project.root, &[glb.clone(), invalid.clone()]);
        let failure = batch.unwrap_err();
        assert!(
            failure.contains("ASCII FBX") && failure.contains("Nothing was imported."),
            "{failure}"
        );
        assert_eq!(Catalog::open(&project.root).unwrap(), Catalog::default());
        assert_eq!(
            fs::read_dir(project.root.join("assets")).unwrap().count(),
            0
        );
        #[cfg(unix)]
        {
            let alias = t.path().join("link.fbx");
            std::os::unix::fs::symlink(&invalid.path, &alias).unwrap();
            let link = PendingAsset::from_path(alias, Kind::Prop).unwrap();
            assert!(
                Catalog::default()
                    .import_batch(&project.root, &[glb, link])
                    .unwrap_err()
                    .contains("not a link")
            );
            assert_eq!(
                fs::read_dir(project.root.join("assets")).unwrap().count(),
                0
            );
        }
    }

    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        futures_lite::future::block_on(async {
            let mut writer = async_zip::base::write::ZipFileWriter::new(Vec::new());
            for (name, bytes) in files {
                writer
                    .write_entry_whole(
                        async_zip::ZipEntryBuilder::new(
                            (*name).into(),
                            async_zip::Compression::Stored,
                        ),
                        bytes,
                    )
                    .await
                    .unwrap();
            }
            writer.close().await.unwrap()
        })
    }


    #[test]
    fn register_exact_model_zip_preserves_archive_selection_and_replay() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Pinned ZIP registration").unwrap();
        let (initial, _) = Catalog::default()
            .add(&project.root, "Existing.glb", Kind::Prop, &triangle(1.))
            .unwrap();
        let selection = initial.active.clone();
        let inbox = project.root.join("production-model-inbox");
        fs::create_dir(&inbox).unwrap();
        let bytes = triangle(5.);
        let zip = make_zip(&[("nested/mesh.glb", &bytes), ("readme.txt", b"asset")]);
        let path = inbox.join("Shelf.zip");
        fs::write(&path,&zip).unwrap();
        let sha = format!("{:x}", Sha256::digest(&zip));
        let call = |p: &crate::projects::Project, sha: &str, path: &str| {
            crate::project_mcp::register_asset_over_test_stdio(p, json!({
                "projectId":p.info.id,"relativePath":path,"expectedSha256":sha,
                "kind":"modular","idempotencyKey":"register-shelf-archive"
            }))
        };
        let rel = "production-model-inbox/Shelf.zip";
        assert!(call(&project, &"a".repeat(64), rel).is_err());
        assert!(call(&project, &sha, "production-model-inbox/../Shelf.zip").is_err());
        assert_eq!(Catalog::open(&project.root).unwrap(),initial);
        let created = call(&project, &sha, rel).unwrap();
        assert_eq!(created["created"],true);
        let actual = Catalog::open(&project.root).unwrap();
        assert_eq!(actual.active,selection);
        let asset = actual.get(created["assetId"].as_str().unwrap()).unwrap();
        let folder = asset.path(&project.root);
        let review = Review::open(&folder).unwrap();
        let origin = asset.zip_import.as_ref().unwrap();
        assert!(!asset.export_ready(&review));
        assert_eq!(origin.archive_sha256,sha);
        assert_eq!(origin.entry,"nested/mesh.glb");
        assert_eq!(fs::read(origin.archive_path(&folder)).unwrap(),zip);
        assert_eq!(fs::read(origin.model_path(&folder)).unwrap(),bytes);
        fs::remove_file(&path).unwrap();
        let replay = call(&project, &sha, rel).unwrap();
        assert_eq!(replay["replayed"],true);
        assert_eq!(replay["assetId"],created["assetId"]);
        let restored = lib.restore(&lib.backup(&project,None).unwrap()).unwrap();
        assert_eq!(call(&restored,&sha,rel).unwrap()["assetId"],created["assetId"]);
        fs::write(origin.archive_path(&folder), vec![0;zip.len()]).unwrap();
        assert!(call(&project, &sha, rel).is_err());
        assert_eq!(Catalog::open(&project.root).unwrap(),actual);
    }


    #[test]
    fn register_loose_gltf_candidate_preserves_current_and_portable_version_receipt() {
        use serde_json::json;
        let t=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(t.path().join("app"));
        let project=lib.create("glTF Candidate version").unwrap();
        let (catalog,_)=Catalog::default().add(&project.root,"Current.glb",Kind::Prop,&triangle(5.)).unwrap();
        let asset=&catalog.entries[0];
        let id=&asset.id;
        let card=asset.path(&project.root);
        let initial=Review::open(&card).unwrap();
        let current=initial.current.as_ref().unwrap();
        let base=fs::read(current.path(&card)).unwrap();
        let inbox=project.root.join("production-model-inbox");
        fs::create_dir(&inbox).unwrap();
        let source=crate::production::minimal_gltf_bundle(&inbox);
        fs::create_dir(inbox.join("Карты")).unwrap();
        fs::rename(inbox.join("Local maps/red.png"), inbox.join("Карты/Цвет 01.png")).unwrap();
        let mut document: serde_json::Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
        document["images"][0]["uri"]=json!("%D0%9A%D0%B0%D1%80%D1%82%D1%8B/%D0%A6%D0%B2%D0%B5%D1%82%2001.png");
        fs::write(&source,serde_json::to_vec(&document).unwrap()).unwrap();
        let sha=|p:&Path|format!("{:x}",Sha256::digest(fs::read(p).unwrap()));
        let sidecars=["positions.bin","sparse.bin","Карты/Цвет 01.png"];
        let request=json!({"projectId":project.info.id,"id":id,"parentArtifactId":current.id(),
            "relativePath":"production-model-inbox/Sample one.gltf","expectedSha256":sha(&source),
            "expectedSidecars":sidecars.iter().map(|name|
                json!({"relativePath":name,"expectedSha256":sha(&inbox.join(name))})).collect::<Vec<_>>()});
        let call=|p:&crate::projects::Project,args|crate::project_mcp::call_over_test_stdio(p,"artifact_register_version",args);
        let mut wrong=request.clone();wrong["parentArtifactId"]=json!("0".repeat(64));
        assert!(call(&project,wrong).is_err());
        let mut wrong=request.clone();wrong["expectedSidecars"][0]["expectedSha256"]=json!("0".repeat(64));
        assert!(call(&project,wrong).is_err());
        assert_eq!(Review::open(&card).unwrap(),initial);
        assert!(!card.join(SOURCES).exists());
        let created=call(&project,request.clone()).unwrap();
        assert_eq!(created["sourceFormat"],"gltf");
        assert_eq!(created["approved"],false);
        let saved=Review::open(&card).unwrap();
        assert_eq!(saved.current,initial.current);
        let candidate=saved.candidate.as_ref().unwrap();
        let origin=candidate.manual_version.as_ref().unwrap().gltf_source.as_ref().unwrap();
        assert!(origin.originals.iter().any(|a|a.original=="Карты/Цвет 01.png"));
        assert_eq!(created["artifactId"],candidate.id());
        let model=glb::load(&candidate.path(&card)).unwrap();
        assert_eq!(model.images[0].get_pixel(0,0).0,[181,16,24,255]);
        let manifest=|p:&crate::projects::Project|crate::project_mcp::call_over_test_stdio(
            p,"artifact_get_manifest",json!({"projectId":p.info.id,"id":id,"slot":"candidate",
                "artifactId":candidate.id(),"verifyOriginalSource":true}));
        assert_eq!(manifest(&project).unwrap()["verifiedOriginalSource"]["kind"],"loose-gltf");
        for a in &origin.originals {
            assert_eq!(fs::read(GltfImport::path_for(&card,a)).unwrap(),fs::read(inbox.join(&a.original)).unwrap());
        }
        fs::remove_dir_all(&inbox).unwrap();
        assert_eq!(call(&project,request.clone()).unwrap()["idempotent"],true);
        let restored=lib.restore(&lib.backup(&project,None).unwrap()).unwrap();
        let copy=asset.path(&restored.root);
        assert_eq!(Review::open(&copy).unwrap(),saved);
        assert_eq!(fs::read(current.path(&copy)).unwrap(),base);
        assert_ne!(restored.info.id,project.info.id);
        assert!(call(&restored,request.clone()).is_err());
        let mut restored_request=request.clone();
        restored_request["projectId"]=json!(restored.info.id);
        assert_eq!(call(&restored,restored_request).unwrap()["artifactId"],candidate.id());
        assert_eq!(manifest(&restored).unwrap()["verifiedOriginalSource"],manifest(&project).unwrap()["verifiedOriginalSource"]);
        for a in &origin.originals {
            assert_eq!(fs::read(GltfImport::path_for(&copy,a)).unwrap(),fs::read(GltfImport::path_for(&card,a)).unwrap());
        }
        let map=origin.originals.iter().find(|a|a.extension=="png").unwrap();
        fs::write(GltfImport::path_for(&card,map),vec![0;map.bytes as usize]).unwrap();
        assert!(call(&project,request).is_err());
        assert!(manifest(&project).is_err());
        assert_eq!(Review::open(&card).unwrap(),saved);
        assert_eq!(fs::read(current.path(&card)).unwrap(),base);
    }

    #[test]
    fn register_loose_gltf_keeps_exact_sources_in_portable_asset() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Pinned glTF registration").unwrap();
        let (initial, _) = Catalog::default().add(&project.root,"Existing.glb",Kind::Prop,&triangle(5.)).unwrap();
        let inbox = project.root.join("production-model-inbox");
        fs::create_dir(&inbox).unwrap();
        let path = crate::production::minimal_gltf_bundle(&inbox);
        let sha = |p: &Path| format!("{:x}", Sha256::digest(fs::read(p).unwrap()));
        let sidecars = ["positions.bin", "sparse.bin", "Local maps/red.png"];
        let mut expected = std::collections::BTreeMap::new();
        for name in ["Sample one.gltf"].into_iter().chain(sidecars) {
            expected.insert(name, fs::read(inbox.join(name)).unwrap());
        }
        let request = json!({"projectId":project.info.id,
            "relativePath":"production-model-inbox/Sample one.gltf","expectedSha256":sha(&path),
            "kind":"modular","idempotencyKey":"register-exact-gltf-sidecars",
            "expectedSidecars":sidecars.iter().map(|name|json!({"relativePath":name,
                "expectedSha256":sha(&inbox.join(name))})).collect::<Vec<_>>()});
        let call=|p:&crate::projects::Project, args|crate::project_mcp::register_asset_over_test_stdio(p,args);
        let mut wrong=request.clone();wrong["expectedSidecars"][2]["expectedSha256"]=json!("0".repeat(64));
        assert!(call(&project,wrong).is_err());
        let mut missing=request.clone();missing["expectedSidecars"].as_array_mut().unwrap().pop();
        assert!(call(&project,missing).is_err());
        let mut extra=request.clone();
        fs::write(inbox.join("extra.bin"),b"unreferenced").unwrap();
        extra["expectedSidecars"].as_array_mut().unwrap().push(json!({"relativePath":"extra.bin","expectedSha256":sha(&inbox.join("extra.bin"))}));
        assert!(call(&project,extra).is_err());
        assert_eq!(Catalog::open(&project.root).unwrap(),initial);
        let created=call(&project,request.clone()).unwrap();
        assert_eq!(created["created"],true);
        let catalog=Catalog::open(&project.root).unwrap();
        assert_eq!(catalog.active,initial.active);
        let asset=catalog.get(created["assetId"].as_str().unwrap()).unwrap();
        let folder=asset.path(&project.root);
        let origin=asset.gltf_import.as_ref().unwrap();
        assert!(!asset.export_ready(&Review::open(&folder).unwrap()));
        let scene=glb::load(&origin.model_path(&folder)).unwrap();
        assert_eq!(scene.triangles,1);
        assert_eq!(scene.images[0].get_pixel(0,0).0,[181,16,24,255]);
        let check_manifest=|p:&crate::projects::Project|crate::project_mcp::call_over_test_stdio(
            p,"artifact_get_manifest",json!({"projectId":p.info.id,"id":asset.id,"slot":"current",
                "artifactId":origin.model_sha256,"verifyOriginalSource":true}));
        let manifest=check_manifest(&project).unwrap();
        assert_eq!(manifest["verifiedOriginalSource"]["kind"],"loose-gltf");
        assert_eq!(manifest["verifiedOriginalSource"]["files"].as_array().unwrap().len(),4);
        fs::remove_dir_all(&inbox).unwrap();
        assert_eq!(call(&project,request.clone()).unwrap()["replayed"],true);
        let restored=lib.restore(&lib.backup(&project,None).unwrap()).unwrap();
        assert_eq!(Catalog::open(&restored.root).unwrap(),catalog);
        assert_eq!(check_manifest(&restored).unwrap()["verifiedOriginalSource"],manifest["verifiedOriginalSource"]);
        assert_ne!(restored.info.id,project.info.id);
        assert!(call(&restored,request.clone()).is_err());
        let mut restored_request=request.clone();
        restored_request["projectId"]=json!(restored.info.id);
        assert_eq!(call(&restored,restored_request).unwrap()["assetId"],created["assetId"]);
        for source in &origin.originals {
            assert_eq!(fs::read(GltfImport::path_for(&asset.path(&restored.root),source)).unwrap(),expected[source.original.as_str()]);
        }
        let map=origin.originals.iter().find(|a|a.extension=="png").unwrap();
        fs::write(GltfImport::path_for(&folder,map),vec![0;map.bytes as usize]).unwrap();
        assert!(call(&project,request).is_err());
        assert!(check_manifest(&project).is_err());
        assert_eq!(Catalog::open(&project.root).unwrap(),catalog);
    }

    #[test]
    #[ignore = "Requires Blender 5.3 for real FBX export and registration"]
    fn register_exact_binary_fbx_keeps_original_and_derived_model() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Pinned FBX registration").unwrap();
        let (initial, _) = Catalog::default()
            .add(&project.root, "Existing.glb", Kind::Prop, &triangle(1.))
            .unwrap();
        let inbox = project.root.join("production-model-inbox");
        fs::create_dir(&inbox).unwrap();
        let path = inbox.join("Bench.fbx");
        let blender = std::env::var_os("AETHERFLOW_BLENDER").unwrap();
        let fixture = r#"
import bpy, sys
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cube_add()
bpy.context.object.name = "Bench"
mat = bpy.data.materials.new("Bench wood")
mat.use_nodes = True
bpy.context.object.data.materials.append(mat)
bpy.ops.export_scene.fbx(filepath=sys.argv[-1], object_types={'MESH'}, bake_anim=False)
"#;
        let output = std::process::Command::new(blender).args([
            "--background","--factory-startup","--disable-autoexec","--python-expr",fixture,"--"
        ]).arg(&path).output().unwrap();
        assert!(output.status.success() && path.is_file(), "{}", String::from_utf8_lossy(&output.stderr));
        let bytes = fs::read(&path).unwrap();
        let sha = format!("{:x}", Sha256::digest(&bytes));
        let call = |p: &crate::projects::Project, sha: &str| {
            crate::project_mcp::register_asset_over_test_stdio(p, json!({
                "projectId":p.info.id,"relativePath":"production-model-inbox/Bench.fbx","expectedSha256":sha,
                "kind":"prop","idempotencyKey":"register-bench-fbx"
            }))
        };
        assert!(call(&project, &"a".repeat(64)).unwrap_err().contains("SHA-256"));
        assert_eq!(Catalog::open(&project.root).unwrap(),initial);
        let created = call(&project, &sha).unwrap();
        assert_eq!(created["created"],true);
        let actual = Catalog::open(&project.root).unwrap();
        assert_eq!(actual.active,initial.active);
        let asset = actual.get(created["assetId"].as_str().unwrap()).unwrap();
        let folder = asset.path(&project.root);
        let review = Review::open(&folder).unwrap();
        let origin = asset.fbx_import.as_ref().unwrap();
        assert!(!asset.export_ready(&review));
        assert_eq!(origin.source_sha256,sha);
        assert_eq!(fs::read(origin.source_path(&folder)).unwrap(),bytes);
        assert_eq!(glb::load(&origin.model_path(&folder)).unwrap().triangles,12);
        let target=initial.entries.first().unwrap();
        let target_folder=target.path(&project.root);
        let parent=Review::open(&target_folder).unwrap().current.unwrap();
        let as_version=|p:&crate::projects::Project,hash:&str|{
            crate::project_mcp::call_over_test_stdio(p,"artifact_register_version",json!({
                "projectId":p.info.id,"id":target.id,"parentArtifactId":parent.id(),
                "relativePath":"production-model-inbox/Bench.fbx","expectedSha256":hash
            }))
        };
        assert!(as_version(&project,&"a".repeat(64)).unwrap_err().contains("SHA-256"));
        assert!(Review::open(&target_folder).unwrap().candidate.is_none());
        let version=as_version(&project,&sha).unwrap();
        assert_eq!(version["approved"],false);
        assert_eq!(version["sourceSha256"],sha);
        assert_eq!(version["parentArtifactId"],parent.id());
        let current_review=Review::open(&target_folder).unwrap();
        assert_eq!(current_review.current.as_ref().unwrap().id(),parent.id());
        let candidate=current_review.candidate.as_ref().unwrap();
        assert_eq!(candidate.id(),version["artifactId"].as_str().unwrap());
        let inspect=|p:&crate::projects::Project|crate::project_mcp::call_over_test_stdio(
            p,"artifact_get_manifest",json!({"projectId":p.info.id,"id":target.id,
                "slot":"candidate","artifactId":candidate.id(),"verifyOriginalSource":true}));
        assert_eq!(inspect(&project).unwrap()["verifiedOriginalSource"]["files"],json!([{
            "format":"binary-fbx","sha256":sha,"sizeBytes":bytes.len()
        }]));
        let recorded=candidate.manual_version.as_ref().unwrap().fbx_source.as_ref().unwrap();
        assert_eq!(fs::read(recorded.source_path(&target_folder)).unwrap(),bytes);
        let portable=lib.restore(&lib.backup(&project,None).unwrap()).unwrap();
        let restored_target=target.path(&portable.root);
        assert_eq!(fs::read(recorded.source_path(&restored_target)).unwrap(),bytes);
        assert_eq!(as_version(&portable,&sha).unwrap()["idempotent"],true);
        fs::write(recorded.source_path(&restored_target),b"damaged original").unwrap();
        assert!(as_version(&portable,&sha).unwrap_err().contains("bytes have changed"));
        assert!(inspect(&portable).unwrap_err().contains("saved checksum"));
        assert!(Review::open(&restored_target).unwrap().candidate.is_some());
        assert_eq!(Catalog::open(&project.root).unwrap().active,initial.active);
        fs::remove_file(&path).unwrap();
        assert_eq!(as_version(&project,&sha).unwrap()["idempotent"],true);
        current_review.accept(&target_folder).unwrap();
        assert_eq!(call(&project, &sha).unwrap()["replayed"],true);
        let evolved=review.stage(&folder,"Later bench.glb",&triangle(11.)).unwrap().0.accept(&folder).unwrap();
        assert_eq!(evolved.previous.as_ref().unwrap().id(),origin.model_sha256);
        assert_eq!(call(&project, &sha).unwrap()["assetId"],created["assetId"]);
        let restored = lib.restore(&lib.backup(&project,None).unwrap()).unwrap();
        assert_eq!(call(&restored,&sha).unwrap()["assetId"],created["assetId"]);
        let original_model=origin.model_path(&folder);
        let model_bytes=fs::read(&original_model).unwrap();
        let damaged=vec![0;model_bytes.len()];
        fs::write(&original_model, &damaged).unwrap();
        assert!(call(&project, &sha).is_err());
        assert_eq!(fs::read(&original_model).unwrap(),damaged);
        fs::write(&original_model, &model_bytes).unwrap();
        fs::write(origin.source_path(&folder), vec![0;bytes.len()]).unwrap();
        assert!(call(&project, &sha).is_err());
        assert_eq!(Catalog::open(&project.root).unwrap(),actual);
    }


    #[test]
    #[ignore = "Requires Blender 5.3 for real pinned Wavefront conversion"]
    fn register_pinned_obj_with_nested_material_texture_and_portable_replay() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Pinned OBJ registration").unwrap();
        let (initial, _) = Catalog::default()
            .add(&project.root, "Existing.glb", Kind::Prop, &triangle(1.))
            .unwrap();
        let inbox = project.root.join("production-model-inbox");
        fs::create_dir_all(inbox.join("materials/maps")).unwrap();
        let obj = b"mtllib materials/bench.mtl\no Bench\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nusemtl Wood\nf 1/1/1 2/2/1 3/3/1\n";
        let mtl = b"newmtl Wood\nKd 1 1 1\nmap_Kd maps/wood.png\n";
        fs::write(inbox.join("Bench.obj"),obj).unwrap();
        fs::write(inbox.join("materials/bench.mtl"),mtl).unwrap();
        image::save_buffer(inbox.join("materials/maps/wood.png"),&[105,61,39],1,1,image::ColorType::Rgb8).unwrap();
        let png=fs::read(inbox.join("materials/maps/wood.png")).unwrap();
        let sha=|bytes:&[u8]|format!("{:x}",Sha256::digest(bytes));
        let mtl_arg=json!({"relativePath":"materials/bench.mtl","expectedSha256":sha(mtl)});
        let png_arg=json!({"relativePath":"materials/maps/wood.png","expectedSha256":sha(&png)});
        let call = |p: &crate::projects::Project, sidecars: serde_json::Value| {
            crate::project_mcp::register_asset_over_test_stdio(p, json!({
                "projectId":p.info.id,"relativePath":"production-model-inbox/Bench.obj","expectedSha256":sha(obj),
                "kind":"prop","idempotencyKey":"register-bench-obj","expectedSidecars":sidecars
            }))
        };
        assert!(call(&project,json!([mtl_arg.clone()])).unwrap_err().contains("not pinned"));
        assert_eq!(Catalog::open(&project.root).unwrap(),initial);
        let created=call(&project,json!([png_arg.clone(),mtl_arg.clone()])).unwrap();
        assert_eq!(created["created"],true);
        let catalog=Catalog::open(&project.root).unwrap();
        assert_eq!(catalog.active,initial.active);
        let target=catalog.get(initial.active.as_ref().unwrap()).unwrap();
        let target_dir=target.path(&project.root);
        let before=Review::open(&target_dir).unwrap();
        let parent=before.current.as_ref().unwrap().id().to_owned();
        let version=|p:&crate::projects::Project, files:serde_json::Value|{
            crate::project_mcp::call_over_test_stdio(p,"artifact_register_version",json!({
                "projectId":p.info.id,"id":target.id,"parentArtifactId":parent,
                "relativePath":"production-model-inbox/Bench.obj","expectedSha256":sha(obj),"expectedSidecars":files
            }))
        };
        assert!(version(&project,json!([mtl_arg.clone()])).unwrap_err().contains("not pinned"));
        assert_eq!(Review::open(&target_dir).unwrap(),before);
        let receipt=version(&project,json!([mtl_arg.clone(),png_arg.clone()])).unwrap();
        assert_eq!(receipt["approved"],false);
        assert_eq!(receipt["sidecarCount"],2);
        let staged=Review::open(&target_dir).unwrap();
        assert_eq!(staged.current,before.current);
        let candidate=staged.candidate.as_ref().unwrap();
        assert_eq!(candidate.id(),receipt["artifactId"].as_str().unwrap());
        let inspect=|p:&crate::projects::Project|crate::project_mcp::call_over_test_stdio(
            p,"artifact_get_manifest",json!({"projectId":p.info.id,"id":target.id,
                "slot":"candidate","artifactId":candidate.id(),"verifyOriginalSource":true}));
        let evidence=inspect(&project).unwrap();
        assert_eq!(evidence["verifiedOriginalSource"]["kind"],"loose-obj");
        let files=evidence["verifiedOriginalSource"]["files"].as_array().unwrap();
        assert_eq!(files.len(),3);
        assert!(files.contains(&json!({"format":"png","sha256":sha(&png),"sizeBytes":png.len()})));
        let obj_version=candidate.manual_version.as_ref().unwrap().obj_source.as_ref().unwrap();
        assert_eq!(glb::load(&obj_version.model_path(&target_dir)).unwrap().images.len(),1);
        for f in &obj_version.originals {
            assert_eq!(fs::read(ObjImport::path_for(&target_dir,f)).unwrap(),fs::read(inbox.join(&f.original)).unwrap());
        }
        assert_eq!(Catalog::open(&project.root).unwrap(),catalog);
        let asset=catalog.get(created["assetId"].as_str().unwrap()).unwrap();
        let card=asset.path(&project.root);
        let origin=asset.obj_import.as_ref().unwrap();
        let review=Review::open(&card).unwrap();
        assert!(!asset.export_ready(&review));
        assert_eq!(origin.originals.len(),3);
        let model=glb::load(&origin.model_path(&card)).unwrap();
        assert_eq!(model.triangles,1);
        assert_eq!(model.images.len(),1);
        for file in &origin.originals {
            assert_eq!(fs::read(ObjImport::path_for(&card,file)).unwrap(),fs::read(inbox.join(&file.original)).unwrap());
        }
        fs::remove_dir_all(&inbox).unwrap();
        let inputs=json!([mtl_arg,png_arg]);
        assert_eq!(call(&project,inputs.clone()).unwrap()["assetId"],created["assetId"]);
        let restored=lib.restore(&lib.backup(&project,None).unwrap()).unwrap();
        assert_eq!(call(&restored,inputs.clone()).unwrap()["replayed"],true);
        assert_eq!(version(&restored,inputs.clone()).unwrap()["idempotent"],true);
        let restored_target=target.path(&restored.root);
        assert_eq!(Review::open(&restored_target).unwrap(),staged);
        let restored_map=obj_version.originals.iter().find(|f|f.extension=="png").unwrap();
        fs::write(ObjImport::path_for(&restored_target,restored_map),vec![0;png.len()]).unwrap();
        assert!(version(&restored,inputs.clone()).unwrap_err().contains("bytes have changed"));
        assert!(inspect(&restored).unwrap_err().contains("saved checksum"));
        assert_eq!(Review::open(&restored_target).unwrap(),staged);
        assert_eq!(version(&project,inputs.clone()).unwrap()["idempotent"],true);
        let image=origin.originals.iter().find(|f|f.extension=="png").unwrap();
        fs::write(ObjImport::path_for(&card,image),vec![0;png.len()]).unwrap();
        assert!(call(&project,inputs).is_err());
        assert_eq!(Catalog::open(&project.root).unwrap(),catalog);

        // Use a separate Asset and a real nested OBJ archive, including the MTL and texture.
        let zp=lib.create("ZIP OBJ version").unwrap();
        let (zc,zbefore)=Catalog::default().add(&zp.root,"Current.glb",Kind::Prop,&triangle(2.)).unwrap();
        let za=zc.get(zc.active.as_ref().unwrap()).unwrap();
        let zip=make_zip(&[("Delivery/Bench.obj",obj),("Delivery/materials/bench.mtl",mtl),
            ("Delivery/materials/maps/wood.png",&png),("Delivery/credits.txt",b"fixture")]);
        let zip_inbox=zp.root.join("production-model-inbox");
        fs::create_dir_all(&zip_inbox).unwrap();
        let zip_file=zip_inbox.join("Archive.zip");
        fs::write(&zip_file,&zip).unwrap();
        let zip_version=|p:&crate::projects::Project|crate::project_mcp::call_over_test_stdio(
            p,"artifact_register_version",json!({
                "projectId":p.info.id,"id":za.id,"parentArtifactId":zbefore.current.as_ref().unwrap().id(),
                "relativePath":"production-model-inbox/Archive.zip","expectedSha256":sha(&zip)
            }));
        let z=zip_version(&zp).unwrap();
        assert_eq!(z["memberFormat"],"OBJ");
        let saved=Review::open(&za.path(&zp.root)).unwrap();
        assert_eq!(saved.current,zbefore.current);
        let cand=saved.candidate.as_ref().unwrap();
        assert_eq!(cand.id(),z["artifactId"].as_str().unwrap());
        let zorigin=cand.manual_version.as_ref().unwrap().zip_source.as_ref().unwrap();
        assert_eq!(zorigin.obj_originals.len(),3);
        assert_eq!(glb::load(&zorigin.model_path(&za.path(&zp.root))).unwrap().images.len(),1);
        fs::remove_file(&zip_file).unwrap();
        let out=lib.restore(&lib.backup(&zp,None).unwrap()).unwrap();
        assert_eq!(zip_version(&out).unwrap()["idempotent"],true);
        let zp_card=za.path(&out.root);
        assert_eq!(fs::read(zorigin.archive_path(&zp_card)).unwrap(),zip);
        let map=zorigin.obj_originals.iter().find(|f|f.extension=="png").unwrap();
        assert_eq!(fs::read(ObjImport::path_for(&zp_card,map)).unwrap(),png);
        fs::write(ObjImport::path_for(&zp_card,map),vec![0;png.len()]).unwrap();
        assert!(zip_version(&out).unwrap_err().contains("bytes have changed"));
        assert_eq!(Review::open(&zp_card).unwrap(),saved);
    }


    #[test]
    fn archive_version_stdio_preserves_source_and_current(){
        use serde_json::json;
        let t=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(t.path().join("app"));
        let p=lib.create("Asset ZIP version").unwrap();
        let (cat,before)=Catalog::default().add(&p.root,"Current.glb",Kind::Prop,&triangle(1.)).unwrap();
        let asset=cat.get(cat.active.as_ref().unwrap()).unwrap();
        let folder=asset.path(&p.root);
        let parent=before.current.as_ref().unwrap().id();
        let inbox=p.root.join("production-model-inbox");
        fs::create_dir_all(&inbox).unwrap();
        let bytes=triangle(2.);
        let wrong=make_zip(&[("Models/A.glb",&bytes),("Models/B.glb",&bytes)]);
        let zip=make_zip(&[("Models/A.glb",&bytes),("license.txt",b"fixture")]);
        let file=inbox.join("Update.zip");
        let hash=|b:&[u8]|format!("{:x}",Sha256::digest(b));
        let call=|p:&crate::projects::Project,b:&[u8]|crate::project_mcp::call_over_test_stdio(
            p,"artifact_register_version",json!({
                "projectId":p.info.id,"id":asset.id,"parentArtifactId":parent,
                "relativePath":"production-model-inbox/Update.zip","expectedSha256":hash(b)
            }));
        fs::write(&file,&wrong).unwrap();
        assert!(call(&p,&wrong).unwrap_err().contains("exactly one"));
        assert_eq!(Review::open(&folder).unwrap(),before);
        fs::write(&file,&zip).unwrap();
        assert!(call(&p,&wrong).unwrap_err().contains("SHA-256"));
        let result=call(&p,&zip).unwrap();
        assert_eq!(result["sourceSha256"],hash(&zip));
        assert_eq!(result["memberSha256"],hash(&bytes));
        assert_eq!(result["approved"],false);
        let review=Review::open(&folder).unwrap();
        assert_eq!(review.current,before.current);
        let c=review.candidate.as_ref().unwrap();
        let pin=c.manual_version.as_ref().unwrap().zip_source.as_ref().unwrap();
        assert_eq!(fs::read(pin.archive_path(&folder)).unwrap(),zip);
        assert_eq!(fs::read(pin.model_path(&folder)).unwrap(),bytes);
        let manifest=|p:&crate::projects::Project,verify:bool|crate::project_mcp::call_over_test_stdio(
            p,"artifact_get_manifest",json!({"projectId":p.info.id,"id":asset.id,"slot":"candidate",
                "artifactId":c.id(),"verifyOriginalSource":verify}));
        assert!(manifest(&p,false).unwrap().get("verifiedOriginalSource").is_none());
        let verified=manifest(&p,true).unwrap();
        assert_eq!(verified["verifiedOriginalSource"]["kind"],"single-model-zip");
        assert_eq!(verified["verifiedOriginalSource"]["files"],json!([{
            "format":"zip","sha256":hash(&zip),"sizeBytes":zip.len()
        }]));
        assert_eq!(verified["dependencies"][0]["byteVerification"],"notChecked");
        assert!(crate::project_mcp::call_over_test_stdio(&p,"artifact_get_manifest",json!({
            "projectId":p.info.id,"id":asset.id,"slot":"current","artifactId":parent,"verifyOriginalSource":true
        })).unwrap_err().contains("no exact managed"));
        assert_eq!(Catalog::open(&p.root).unwrap(),cat);
        fs::remove_file(&file).unwrap();
        let restored=lib.restore(&lib.backup(&p,None).unwrap()).unwrap();
        let restore_dir=asset.path(&restored.root);
        assert_eq!(call(&restored,&zip).unwrap()["idempotent"],true);
        assert_eq!(Review::open(&restore_dir).unwrap(),review);
        let mut bad=zip.clone();
        bad[0]^=1;
        fs::write(pin.archive_path(&restore_dir),bad).unwrap();
        assert!(call(&restored,&zip).unwrap_err().contains("bytes have changed"));
        assert!(manifest(&restored,true).unwrap_err().contains("saved checksum"));
        assert_eq!(manifest(&restored,false).unwrap()["object"]["byteVerification"],"sha256Matched");
        assert_eq!(Review::open(&restore_dir).unwrap(),review);
    }

    #[test]
    fn asset_zip_single_model_and_crc_failures_are_atomic() {
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Assets ZIP checks").unwrap();
        let valid = input(t.path(), "direct.glb", &triangle(1.), Kind::Modular);
        let glb = triangle(2.);
        let crc_zip = make_zip(&[("model.glb", &glb), ("License.txt", b"UNIQUE-LICENSE")]);
        let mut bad_crc = crc_zip.clone();
        let offset = bad_crc
            .windows(b"UNIQUE-LICENSE".len())
            .position(|v| v == b"UNIQUE-LICENSE")
            .unwrap();
        bad_crc[offset] ^= 1;
        let mut bad_glb_crc = crc_zip.clone();
        let offset = bad_glb_crc.windows(4).position(|v| v == b"glTF").unwrap();
        bad_glb_crc[offset] ^= 1;
        for (bytes, why) in [
            (make_zip(&[("A.glb", &glb), ("empty.OBJ", b"")]), "found 2"),
            (
                make_zip(&[("Models/model.obj", b"v 0 0 0")]),
                "no mesh faces",
            ),
            (make_zip(&[("../outside.GLb", &glb)]), "unsafe"),
            (make_zip(&[("License.txt", b"hello")]), "found 0"),
            (make_zip(&[("Empty.glb", b"")]), "empty"),
            (make_zip(&[("Bad.glb", b"bad")]), "self-contained GLB"),
            (b"not a zip".to_vec(), "archive limit"),
            (bad_crc, "CRC"),
            (bad_glb_crc, "CRC"),
        ] {
            let pending = input(t.path(), "choice.zip", &bytes, Kind::Prop);
            let error = Catalog::default()
                .import_batch(&project.root, &[valid.clone(), pending])
                .unwrap_err();
            assert!(
                error.contains(why) && error.contains("Nothing was imported."),
                "{error}"
            );
            assert_eq!(Catalog::open(&project.root).unwrap(), Catalog::default());
            assert_eq!(
                fs::read_dir(project.root.join("assets")).unwrap().count(),
                0
            );
        }
        let bytes = make_zip(&[
            ("Models/Exact Name.GLB", &glb),
            ("docs/", b""),
            ("docs/License.txt", b"ok"),
        ]);
        let zipped = input(t.path(), "good.zip", &bytes, Kind::Prop);
        let (catalog, _) = Catalog::default()
            .import_batch(&project.root, &[valid, zipped])
            .unwrap();
        let card = &catalog.entries[1];
        let origin = card.zip_import.as_ref().unwrap();
        assert_eq!(origin.entry, "Models/Exact Name.GLB");
        assert_eq!(origin.member_sha256, origin.model_sha256);
        assert!(origin.fbx_path(&card.path(&project.root)).is_none());
        assert_eq!(
            fs::read(origin.archive_path(&card.path(&project.root))).unwrap(),
            bytes
        );
        assert_eq!(
            fs::read(origin.model_path(&card.path(&project.root))).unwrap(),
            glb
        );
    }

    #[test]
    fn asset_zip_obj_resolves_only_exact_archive_paths() {
        let t = tempfile::tempdir().unwrap();
        let geometry = "v 0 0 0
v 1 0 0
v 0 1 0
usemtl M
f 1 2 3
";
        let obj = format!(
            "mtllib Materials/Local.mtl
{geometry}"
        );
        let mtl = b"newmtl M
map_Kd Maps/Map.png
";
        for (files, why) in [
            (
                vec![
                    ("Parts/Body.obj", obj.as_bytes()),
                    ("Parts/Materials/local.mtl", mtl),
                ],
                "missing (case-sensitive): Parts/Materials/Local.mtl",
            ),
            (
                vec![
                    ("Parts/Body.obj", obj.as_bytes()),
                    ("Parts/Materials/Local.mtl", mtl),
                    ("Parts/Materials/Maps/Map.png", b"not a PNG"),
                ],
                "genuine PNG",
            ),
            (
                vec![
                    ("Parts/Body.obj", obj.as_bytes()),
                    ("Parts/Materials", b"ordinary file"),
                    ("Parts/Materials/Local.mtl", mtl),
                ],
                "conflicting file",
            ),
            (
                vec![
                    ("Parts/Body.obj", obj.as_bytes()),
                    ("Parts/materials/Local.mtl", mtl),
                    ("Parts/Materials/Other.txt", b"note"),
                ],
                "letter-case",
            ),
            (
                vec![
                    ("Parts/Body.obj", obj.as_bytes()),
                    ("Parts/Materials/Local.mtl", mtl),
                    ("Parts/Materials/Maps/../Map.png", b"blob"),
                ],
                "unsafe",
            ),
        ] {
            let item = input(t.path(), "Mesh.zip", &make_zip(&files), Kind::Prop);
            let error =
                match crate::production::AssetZipSnapshot::from_path(&item.path, MAX_BATCH_BYTES) {
                    Ok(_) => panic!("Accepted {why}"),
                    Err(error) => error,
                };
            assert!(error.contains(why), "{error}");
        }

        let outside = format!(
            "mtllib ../Elsewhere.mtl
{geometry}"
        );
        let item = input(
            t.path(),
            "Mesh.zip",
            &make_zip(&[
                ("Parts/Body.obj", outside.as_bytes()),
                ("Elsewhere.mtl", mtl),
            ]),
            Kind::Prop,
        );
        assert!(
            matches!(crate::production::AssetZipSnapshot::from_path(&item.path, MAX_BATCH_BYTES),
            Err(error) if error.contains("safe local relative paths"))
        );
    }

    #[test]
    #[ignore = "Requires Blender 5.3 and the nested real OBJ ZIP QA package"]
    fn real_asset_zip_obj_restores_exact_archive_maps_and_glb() {
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_OBJ_ZIP").unwrap());
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Nested OBJ ZIP").unwrap();
        let valid =
            PendingAsset::from_path(fixture.join("Atelier pack.zip"), Kind::Modular).unwrap();
        let broken = PendingAsset::from_path(fixture.join("Missing map.zip"), Kind::Prop).unwrap();
        let glb = input(t.path(), "separate.glb", &triangle(2.), Kind::Prop);
        let err = Catalog::default()
            .import_batch(&project.root, &[glb.clone(), broken])
            .unwrap_err();
        assert!(
            err.contains("missing (case-sensitive)") && err.contains("Nothing was imported."),
            "{err}"
        );
        assert_eq!(Catalog::open(&project.root).unwrap(), Catalog::default());
        let (catalog, reviews) = Catalog::default()
            .import_batch(&project.root, &[valid.clone(), glb])
            .unwrap();
        let a = &catalog.entries[0];
        let origin = a.zip_import.as_ref().unwrap();
        assert_eq!(origin.entry, "Delivery/Mesh/Atelier sample.obj");
        assert_eq!(origin.obj_originals.len(), 9);
        let scene = glb::load(&origin.model_path(&a.path(&project.root))).unwrap();
        assert_eq!(scene.triangles, 75764);
        assert_eq!(scene.images.len(), 7);
        assert!(
            a.preview_path(&project.root, &origin.model_sha256)
                .is_file()
        );
        assert!(!a.export_ready(&reviews[&a.id]));
        let backup = lib.backup(&project, None).unwrap();
        let portable = t.path().join("portable");
        fs::rename(backup, &portable).unwrap();
        let restored = lib.restore(&portable).unwrap();
        assert_eq!(Catalog::open(&restored.root).unwrap(), catalog);
        let card = a.path(&restored.root);
        assert_eq!(
            fs::read(origin.archive_path(&card)).unwrap(),
            fs::read(valid.path).unwrap()
        );
        assert_eq!(
            fs::read(origin.model_path(&card)).unwrap(),
            fs::read(origin.model_path(&a.path(&project.root))).unwrap()
        );
        let mut maps = 0;
        for f in &origin.obj_originals {
            let raw = fs::read(fixture.join("source").join(&f.original)).unwrap();
            assert_eq!(fs::read(ObjImport::path_for(&card, f)).unwrap(), raw);
            assert_eq!(f.bytes, raw.len() as u64);
            assert_eq!(f.sha256, format!("{:x}", Sha256::digest(&raw)));
            if f.extension == "png" {
                assert!(f.original.starts_with("Materials/Textures/"));
                maps += 1;
            }
        }
        assert_eq!(maps, 7);
        let source = origin
            .obj_originals
            .iter()
            .find(|f| f.extension == "png")
            .unwrap();
        let file = ObjImport::path_for(&a.path(&project.root), source);
        let mut bad = fs::read(&file).unwrap();
        bad[0] ^= 1;
        fs::write(file, bad).unwrap();
        assert!(lib.backup(&project, None).is_err());
    }

    #[test]
    #[ignore = "Requires Blender 5.3 and real embedded FBX and GLB fixtures"]
    fn real_asset_zip_retains_exact_archives_and_members_on_restore() {
        use crate::projects::Project;
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_ZIP").unwrap());
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Actual ZIP packages").unwrap();
        let root = project.root.clone();
        let files = ["Lantern pack.zip", "Arch pack.zip"]
            .map(|file| PendingAsset::from_path(fixture.join(file), Kind::Modular).unwrap());
        let (catalog, reviews) = Catalog::default().import_batch(&root, &files).unwrap();
        let a = &catalog.entries[0];
        let b = &catalog.entries[1];
        let first = a.zip_import.as_ref().unwrap();
        let second = b.zip_import.as_ref().unwrap();
        assert_eq!(first.entry, "Asset/Mesh/Lantern model.FBX");
        assert_eq!(second.entry, "Model Files/Ruined Arch.glb");
        assert_eq!(
            glb::load(&first.model_path(&a.path(&root)))
                .unwrap()
                .triangles,
            1748
        );
        assert_eq!(
            glb::load(&first.model_path(&a.path(&root)))
                .unwrap()
                .images
                .len(),
            2
        );
        for (card, origin) in [(a, first), (b, second)] {
            let review = &reviews[&card.id];
            assert_eq!(review.current.as_ref().unwrap().id(), origin.model_sha256);
            assert!(card.preview_path(&root, &origin.model_sha256).is_file());
            assert!(!card.export_ready(review));
        }
        let (new, _) = reviews[&a.id]
            .stage(&a.path(&root), "Replacement.glb", &triangle(3.))
            .unwrap();
        let newer = new.accept(&a.path(&root)).unwrap();
        drop(project);
        let project = Project::open(&root).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let portable = t.path().join("portable");
        fs::rename(backup, &portable).unwrap();
        let restored = lib.restore(&portable).unwrap();
        let restored_catalog = Catalog::open(&restored.root).unwrap();
        assert_eq!(catalog, restored_catalog);
        assert_eq!(Review::open(&a.path(&restored.root)).unwrap(), newer);
        for (i, (card, origin)) in [(a, first), (b, second)].into_iter().enumerate() {
            let archived = origin.archive_path(&card.path(&restored.root));
            assert_eq!(
                fs::read(archived).unwrap(),
                fs::read(&files[i].path).unwrap()
            );
            assert_eq!(
                fs::read(origin.model_path(&card.path(&restored.root))).unwrap(),
                fs::read(origin.model_path(&card.path(&root))).unwrap()
            );
        }
        let restored_fbx = first.fbx_path(&a.path(&restored.root)).unwrap();
        assert_eq!(
            fs::read(restored_fbx).unwrap(),
            fs::read(fixture.join("Lantern model.fbx")).unwrap()
        );
        assert_eq!(
            fs::read(second.model_path(&b.path(&restored.root))).unwrap(),
            fs::read(fixture.join("Ruined Arch.glb")).unwrap()
        );
        let archive = first.archive_path(&a.path(&root));
        let mut raw = fs::read(&archive).unwrap();
        raw[0] ^= 1;
        fs::write(archive, raw).unwrap();
        assert!(lib.backup(&project, None).is_err());
    }

    #[test]
    #[ignore = "Requires Blender 5.3, a real embedded FBX and an external-texture FBX"]
    fn real_asset_fbx_mixed_batch_preserves_origin_preview_and_portable_backup() {
        use crate::projects::Project;
        let fixtures = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_FBX").unwrap());
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Mixed Assets").unwrap();
        let root = &project.root;
        let fbx_source = fixtures.join("r16-head-static.fbx");
        let fbx = PendingAsset::from_path(fbx_source.clone(), Kind::Modular).unwrap();
        let bad = PendingAsset::from_path(fixtures.join("external.fbx"), Kind::Prop).unwrap();
        let glb = input(t.path(), "existing format.glb", &triangle(1.), Kind::Prop);
        let first = Catalog::default()
            .import_batch(root, &[glb.clone(), bad])
            .unwrap_err();
        assert!(
            first.contains("external or ambiguous textures")
                && first.contains("Nothing was imported."),
            "{first}"
        );
        assert_eq!(Catalog::open(root).unwrap(), Catalog::default());
        assert_eq!(fs::read_dir(root.join("assets")).unwrap().count(), 0);
        let (catalog, reviews) = Catalog::default()
            .import_batch(root, &[fbx, glb.clone()])
            .unwrap();
        let fbx = &catalog.entries[0];
        let old_format = &catalog.entries[1];
        assert_eq!(fbx.import_batch, old_format.import_batch);
        assert!(old_format.fbx_import.is_none());
        assert_eq!((fbx.kind, old_format.kind), (Kind::Modular, Kind::Prop));
        let origin = fbx.fbx_import.as_ref().unwrap();
        let card = fbx.path(root);
        let file = origin.source_path(&card);
        let old = reviews[&fbx.id].current.as_ref().unwrap();
        assert_eq!(origin.model_sha256, old.id());
        assert_eq!(origin.original, "r16-head-static.fbx");
        let original = fs::read(&fbx_source).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original);
        assert_eq!(
            origin.source_sha256,
            format!("{:x}", Sha256::digest(&original))
        );
        let glb_path = origin.model_path(&card);
        assert_eq!(glb_path, old.path(&card));
        let scene = glb::load(&glb_path).unwrap();
        assert_eq!(scene.triangles, 34861);
        assert!(!scene.images.is_empty());
        assert!(fbx.preview_path(root, old.id()).is_file());
        assert_eq!(
            fs::read(
                reviews[&old_format.id]
                    .current
                    .as_ref()
                    .unwrap()
                    .path(&old_format.path(root))
            )
            .unwrap(),
            fs::read(glb.path).unwrap()
        );
        assert!(
            !fbx.export_ready(&reviews[&fbx.id])
                && !old_format.export_ready(&reviews[&old_format.id])
        );
        let (new, slot) = reviews[&fbx.id]
            .stage(&card, "a later version.glb", &triangle(3.))
            .unwrap();
        assert!(slot == Slot::Candidate);
        let later = new.accept(&card).unwrap();
        assert_ne!(later.current.as_ref().unwrap().id(), old.id());
        let old_root = root.clone();
        drop(project);
        let project = Project::open(&old_root).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let portable = t.path().join("out-of-project-backup");
        fs::rename(backup, &portable).unwrap();
        let restored = lib.restore(&portable).unwrap();
        assert_ne!(restored.info.id, project.info.id);
        let reopened = Catalog::open(&restored.root).unwrap();
        assert_eq!(reopened, catalog);
        let restored_path = reopened.get(&fbx.id).unwrap().path(&restored.root);
        assert_eq!(Review::open(&restored_path).unwrap(), later);
        assert_eq!(
            fs::read(origin.source_path(&restored_path)).unwrap(),
            original
        );
        assert_eq!(
            fs::read(origin.model_path(&restored_path)).unwrap(),
            fs::read(glb_path).unwrap()
        );

        // A modified source cannot enter a backup, even when its length is unchanged.
        let mut file = OpenOptions::new()
            .write(true)
            .open(origin.source_path(&card))
            .unwrap();
        file.write_all(b"bad").unwrap();
        file.sync_all().unwrap();
        assert!(lib.backup(&project, None).is_err());
    }

    #[test]
    fn asset_obj_missing_and_escaping_maps_roll_back_mixed_queue() {
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("OBJ rejection").unwrap();
        let glb = input(t.path(), "valid.glb", &triangle(1.), Kind::Prop);
        let obj = input(
            t.path(),
            "fragment.obj",
            b"mtllib fragment.mtl\no stone\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl stone\nf 1 2 3\n",
            Kind::Modular,
        );
        for (reference, why) in [
            ("absent.png", "missing or unsafe"),
            ("../outside.png", "safe local relative paths"),
        ] {
            fs::write(
                t.path().join("fragment.mtl"),
                format!("newmtl stone\nmap_Kd {reference}\n"),
            )
            .unwrap();
            let failure = Catalog::default()
                .import_batch(&project.root, &[glb.clone(), obj.clone()])
                .unwrap_err();
            assert!(
                failure.contains(why) && failure.contains("Nothing was imported."),
                "{failure}"
            );
            assert_eq!(Catalog::open(&project.root).unwrap(), Catalog::default());
            assert_eq!(
                fs::read_dir(project.root.join("assets")).unwrap().count(),
                0
            );
        }
        assert!(PendingAsset::from_path(t.path().join("not-supported.gltf"), Kind::Prop).is_err());
    }

    #[test]
    #[ignore = "Requires Blender 5.3 and the original OBJ/MTL stage package"]
    fn real_asset_obj_batch_keeps_exact_layout_and_survives_portable_backup() {
        use crate::projects::Project;
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_OBJ").unwrap());
        let fbx_source = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MIXED_ASSET_FBX").unwrap());
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("OBJ, FBX and GLB").unwrap();
        let obj = PendingAsset::from_path(fixture.clone(), Kind::Modular).unwrap();
        let fbx = PendingAsset::from_path(fbx_source, Kind::Prop).unwrap();
        let glb = input(t.path(), "native.glb", &triangle(1.), Kind::Modular);
        let (catalog, reviews) = Catalog::default()
            .import_batch(&project.root, &[obj, fbx, glb.clone()])
            .unwrap();
        let (model, prop, native) = (
            &catalog.entries[0],
            &catalog.entries[1],
            &catalog.entries[2],
        );
        assert_eq!(model.import_batch, prop.import_batch);
        assert_eq!(model.import_batch, native.import_batch);
        assert!(prop.fbx_import.is_some() && prop.obj_import.is_none());
        assert!(native.obj_import.is_none() && native.fbx_import.is_none());
        assert_eq!(
            fs::read(
                reviews[&native.id]
                    .current
                    .as_ref()
                    .unwrap()
                    .path(&native.path(&project.root))
            )
            .unwrap(),
            fs::read(glb.path).unwrap()
        );
        let origin = model.obj_import.as_ref().unwrap();
        assert_eq!(model.kind, Kind::Modular);
        assert_eq!(
            origin.original,
            fixture.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(origin.originals.len(), 9);
        let card = model.path(&project.root);
        let current = reviews[&model.id].current.as_ref().unwrap();
        assert_eq!(current.id(), origin.model_sha256);
        assert!(model.preview_path(&project.root, current.id()).is_file());
        assert!(!model.export_ready(&reviews[&model.id]));
        let loaded = glb::load(&origin.model_path(&card)).unwrap();
        assert_eq!(loaded.triangles, 75764);
        assert_eq!(loaded.images.len(), 7);
        for original in &origin.originals {
            assert_eq!(
                fs::read(ObjImport::path_for(&card, original)).unwrap(),
                fs::read(fixture.parent().unwrap().join(&original.original)).unwrap()
            );
        }
        let old_root = project.root.clone();
        drop(project);
        let project = Project::open(&old_root).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let portable = t.path().join("portable");
        fs::rename(backup, &portable).unwrap();
        let restored = lib.restore(&portable).unwrap();
        assert_ne!(restored.info.id, project.info.id);
        assert_eq!(Catalog::open(&restored.root).unwrap(), catalog);
        let restored_card = model.path(&restored.root);
        assert_eq!(Review::open(&restored_card).unwrap(), reviews[&model.id]);
        for original in &origin.originals {
            assert_eq!(
                fs::read(ObjImport::path_for(&restored_card, original)).unwrap(),
                fs::read(ObjImport::path_for(&card, original)).unwrap()
            );
        }
        assert_eq!(
            fs::read(origin.model_path(&restored_card)).unwrap(),
            fs::read(origin.model_path(&card)).unwrap()
        );
        let texture = origin
            .originals
            .iter()
            .find(|f| f.extension == "png")
            .unwrap();
        fs::write(
            ObjImport::path_for(&card, texture),
            vec![0; texture.bytes as usize],
        )
        .unwrap();
        assert!(lib.backup(&project, None).is_err());
    }
    #[test]
    fn asset_approval_is_hash_bound_and_requires_no_reference_or_assembly() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (catalog, first) = Catalog::default()
            .add(root, "Lantern.glb", Kind::Prop, b"lantern")
            .unwrap();
        let asset = catalog.selected().unwrap();
        let id = asset.id.clone();
        let path = asset.path(root);
        let rev = first.current.as_ref().unwrap();
        assert_eq!(asset.name, "Lantern");
        assert!(!asset.export_ready(&first));
        assert!(catalog.approve(root, &id, &"1".repeat(64)).is_err());
        let approved = catalog.approve(root, &id, rev.id()).unwrap();
        assert!(approved.selected().unwrap().export_ready(&first));
        let (pending, slot) = first
            .stage(&path, "Lantern-02.glb", b"new lantern")
            .unwrap();
        assert!(slot == Slot::Candidate);
        assert!(approved.approve(root, &id, rev.id()).is_err());
        assert!(!approved.selected().unwrap().export_ready(&pending));
        let next = pending.accept(&path).unwrap();
        assert!(!approved.selected().unwrap().export_ready(&next));
        let approved = approved
            .approve(root, &id, next.current.as_ref().unwrap().id())
            .unwrap();
        assert!(approved.selected().unwrap().export_ready(&next));
        assert_eq!(
            std::fs::read(next.current.as_ref().unwrap().path(&path)).unwrap(),
            b"new lantern"
        );
        assert_eq!(Catalog::open(root).unwrap(), approved);
    }

    #[test]
    fn assets_are_independent_across_restart_and_keep_the_existing_character_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let character = crate::characters::Catalog::default()
            .create(root, "Character")
            .unwrap();
        let (cat, first) = Catalog::default()
            .add(root, "Lantern.glb", Kind::Prop, b"lantern")
            .unwrap();
        let a = cat.selected().unwrap().clone();
        let (cat, second) = cat.add(root, "Wall.glb", Kind::Modular, b"wall").unwrap();
        let b = cat.selected().unwrap().clone();
        let cat = cat
            .approve(root, &b.id, second.current.as_ref().unwrap().id())
            .unwrap();
        let (first, _) = first
            .stage(&a.path(root), "Lantern-02.glb", b"second version")
            .unwrap();
        let reopened = Catalog::open(root).unwrap();
        assert_eq!(reopened, cat);
        let states = reopened.summaries(root);
        assert_eq!(states[&a.id], first);
        assert_eq!(states[&b.id], second);
        assert!(states[&a.id].candidate.is_some());
        assert!(reopened.selected().unwrap().export_ready(&states[&b.id]));
        assert_eq!(
            reopened.select(root, &a.id).unwrap().selected().unwrap().id,
            a.id
        );
        assert_eq!(crate::characters::Catalog::open(root).unwrap(), character);
    }
}
