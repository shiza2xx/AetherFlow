//! Project-local reference concepts and content-addressed image storage.
use crate::characters;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::{self, File, OpenOptions},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};

pub const INDEX: &str = "gallery.json";
const MEDIA: &str = "gallery-media";
pub(crate) const LOCK: &str = ".gallery.lock";
const MAX_INDEX: u64 = 8 * 1024 * 1024;
const MAX_IMAGE: u64 = 128 * 1024 * 1024;
const MAX_GROUP: u64 = 512 * 1024 * 1024;
const BATCH: usize = 64;
const MAX_REFERENCES: usize = 256;
const MAX_CONCEPTS: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub name: String,
    pub sha256: String,
    pub extension: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AssetReference {
    pub concept_id: String,
    pub concept_name: String,
    pub concept_revision: u64,
    pub image: Image,
    pub preview_sha256: String,
}

impl AssetReference {
    pub(crate) fn valid(&self) -> bool {
        id_ok(&self.concept_id, "concept-", 12)
            && visible(&self.concept_name, 240)
            && self.concept_revision > 0
            && self.image.valid()
            && characters::valid_digest(&self.preview_sha256)
    }

    pub(crate) fn preview(&self, root: &Path) -> Option<PathBuf> {
        Gallery::preview_path(root, &self.image)
    }

    pub(crate) fn backup_files<'a>(&'a self, root: &Path) -> [(PathBuf, &'a str); 2] {
        [
            (self.image.path(root), &self.image.sha256),
            (self.image.thumb(root), &self.preview_sha256),
        ]
    }
}

impl Image {
    fn valid(&self) -> bool {
        visible(&self.name, 160)
            && characters::valid_digest(&self.sha256)
            && matches!(self.extension.as_str(), "png" | "jpg" | "webp" | "gif")
    }
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join(MEDIA)
            .join(format!("{}.{}", self.sha256, self.extension))
    }
    pub fn thumb(&self, root: &Path) -> PathBuf {
        root.join(MEDIA)
            .join(format!("{}.preview.png", self.sha256))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Concept {
    pub id: String,
    pub name: String,
    pub description: String,
    pub images: Vec<Image>,
    pub revision: u64,
    pub archived: bool,
    pub character_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gallery {
    pub concepts: Vec<Concept>,
    #[serde(default,skip_serializing_if="BTreeMap::is_empty")]
    registered_source_imports: BTreeMap<String, RegisteredReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisteredReceipt {
    concept_id: String,
    request_sha256: String,
    image_sha256: String,
    preview_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct RegisteredRequest {
    pub project_id: String,
    pub file_name: String,
    pub expected_sha256: String,
    pub idempotency_key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    gallery: Gallery,
}

fn visible(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
}
fn description_ok(text: &str) -> bool {
    text.chars().count() <= 4000
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}
pub(crate) fn valid_concept_id(id: &str) -> bool {
    id_ok(id, "concept-", 12)
}

fn id_ok(id: &str, prefix: &str, len: usize) -> bool {
    id.strip_prefix(prefix)
        .is_some_and(|s| s.len() == len && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}
fn regular(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => Ok(Some(m)),
        Ok(_) => Err(format!("Not a regular file: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot inspect {}: {e}", path.display())),
    }
}

fn root_directory(root: &Path) -> Result<PathBuf, String> {
    if !root.is_absolute() {
        return Err("Gallery needs an absolute project path.".into());
    }
    let attr =
        fs::symlink_metadata(root).map_err(|e| format!("Cannot access Gallery project: {e}"))?;
    if !attr.is_dir() || attr.file_type().is_symlink() {
        return Err("Gallery needs a real project directory.".into());
    }
    root.canonicalize().map_err(|e| e.to_string())
}

fn media_directory(root: &Path, create: bool) -> Result<PathBuf, String> {
    let path = root.join(MEDIA);
    if create {
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Cannot create image storage: {e}")),
        }
    }
    let m = fs::symlink_metadata(&path).map_err(|e| format!("Cannot access image storage: {e}"))?;
    if !m.is_dir()
        || m.file_type().is_symlink()
        || path.canonicalize().ok().as_deref() != Some(&path)
    {
        return Err("Gallery storage may not point outside its project.".into());
    }
    Ok(path)
}

impl Gallery {
    pub fn open(root: &Path) -> Result<Self, String> {
        let root = root_directory(root)?;
        let index = root.join(INDEX);
        let Some(m) = regular(&index)? else {
            return Ok(Self::default());
        };
        if m.len() > MAX_INDEX {
            return Err("Gallery index exceeds its size limit.".into());
        }
        Self::read_gallery(&root, File::open(index).map_err(|e| format!("Cannot read Gallery: {e}"))?)
    }

    pub(crate) fn open_owned(root: &Path) -> Result<Self, String> {
        let path = Path::new(INDEX);
        if crate::projects::checked(root, path)?.is_none() {
            return Ok(Self::default());
        }
        Self::read_gallery(root, crate::projects::open_regular_member(root, path)?)
    }

    fn read_gallery(root: &Path, file: File) -> Result<Self, String> {
        let mut bytes = Vec::new();
        file.take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read Gallery: {e}"))?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Gallery index exceeds its size limit.".into());
        }
        let manifest: Manifest =
            serde_json::from_slice(&bytes).map_err(|e| format!("Invalid Gallery index: {e}"))?;
        if manifest.version != 1 || manifest.gallery.concepts.len() > MAX_CONCEPTS {
            return Err("Unsupported Gallery index.".into());
        }
        let mut ids = HashSet::new();
        for c in &manifest.gallery.concepts {
            let mut digests = HashSet::new();
            if !id_ok(&c.id, "concept-", 12)
                || !ids.insert(&c.id)
                || !visible(&c.name, 240)
                || !description_ok(&c.description)
                || c.revision == 0
                || c.images.len() > MAX_REFERENCES
                || c.character_id
                    .as_ref()
                    .is_some_and(|id| !id_ok(id, "character-", 6))
                || c.images
                    .iter()
                    .any(|i| !i.valid() || !digests.insert(&i.sha256))
            {
                return Err("Invalid reference concept in Gallery.".into());
            }
        }
        if manifest.gallery.registered_source_imports.len()>MAX_CONCEPTS ||
            manifest.gallery.registered_source_imports.iter().any(|(key,receipt)| {
                !characters::valid_digest(key) || !characters::valid_digest(&receipt.request_sha256)
                    || !characters::valid_digest(&receipt.image_sha256)
                    || !characters::valid_digest(&receipt.preview_sha256)
                    || !ids.contains(&receipt.concept_id)
            }) {
            return Err("Invalid registered Gallery import receipts.".into());
        }
        if manifest
            .gallery
            .concepts
            .iter()
            .any(|c| !c.images.is_empty())
        {
            media_directory(root, false)?;
        }
        Ok(manifest.gallery)
    }

    pub fn get(&self, id: &str) -> Option<&Concept> {
        self.concepts.iter().find(|c| c.id == id)
    }

    pub(crate) fn lock_active_concept(root: &Path, id: &str) -> Result<File, String> {
        if !valid_concept_id(id) {
            return Err("Provide an exact Gallery concept ID.".into());
        }
        let gallery = Self::open(root)?;
        match gallery.get(id) {
            Some(concept) if !concept.archived => Ok(gallery.lock(root)?.1),
            Some(_) => Err("The Gallery concept is archived.".into()),
            None => Err("No such Gallery concept exists in this project.".into()),
        }
    }

    fn lock(&self, root: &Path) -> Result<(PathBuf, File), String> {
        let root = root_directory(root)?;
        regular(&root.join(LOCK))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(LOCK))
            .map_err(|e| format!("Cannot open Gallery lock: {e}"))?;
        lock.try_lock()
            .map_err(|_| "Gallery is busy in another window.".to_string())?;
        if Self::open(&root)? != *self {
            return Err("Gallery changed outside this screen. Reload before editing.".into());
        }
        Ok((root, lock))
    }

    fn write(&self, root: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&Manifest {
            version: 1,
            gallery: self.clone(),
        })
        .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Gallery index would exceed its size limit.".into());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
        tmp.write_all(&bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| format!("Cannot write Gallery: {e}"))?;
        tmp.persist(root.join(INDEX))
            .map_err(|e| format!("Cannot publish Gallery: {}", e.error))?;
        sync_folder(root);
        Ok(())
    }

    fn checked_mut(&mut self, id: &str) -> Result<&mut Concept, String> {
        self.concepts
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| "Reference concept was not found.".into())
    }

    fn modify(
        &self,
        root: &Path,
        id: &str,
        edit: impl FnOnce(&mut Concept) -> Result<(), String>,
    ) -> Result<Self, String> {
        let (root, _lock) = self.lock(root)?;
        let mut next = self.clone();
        let card = next.checked_mut(id)?;
        edit(card)?;
        if next != *self {
            let revised = next.checked_mut(id)?;
            revised.revision = revised
                .revision
                .checked_add(1)
                .ok_or("Gallery revision limit reached.")?;
            next.write(&root)?;
        }
        Ok(next)
    }

    pub fn update(
        &self,
        root: &Path,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<Self, String> {
        self.modify(root, id, |card| {
            if let Some(name) = name {
                if !visible(name, 240) {
                    return Err("Use a concept title of 1–240 visible characters.".into());
                }
                card.name = name.trim().to_owned();
            }
            if let Some(description) = description {
                if !description_ok(description) {
                    return Err(
                        "Description exceeds 4000 characters or contains control codes.".into(),
                    );
                }
                card.description = description.trim().to_owned();
            }
            Ok(())
        })
    }

    pub fn archive(&self, root: &Path, id: &str, archived: bool) -> Result<Self, String> {
        self.modify(root, id, |card| {
            card.archived = archived;
            Ok(())
        })
    }

    pub fn remove_image(&self, root: &Path, id: &str, sha: &str) -> Result<Self, String> {
        self.modify(root, id, |card| {
            card.images.retain(|i| i.sha256 != sha);
            Ok(())
        })
    }

    pub fn create(&self, root: &Path, name: &str) -> Result<(Self, String), String> {
        let (root, _lock) = self.lock(root)?;
        let mut next = self.clone();
        let id = next.append_concept(&root, name, "")?;
        next.write(&root)?;
        Ok((next, id))
    }

    fn append_concept(
        &mut self,
        root: &Path,
        name: &str,
        description: &str,
    ) -> Result<String, String> {
        if !visible(name, 240) || !description_ok(description) {
            return Err(
                "Invalid concept title (1–240 characters) or description (maximum 4000).".into(),
            );
        }
        if self.concepts.len() >= MAX_CONCEPTS {
            return Err("Maximum number of Gallery concepts reached.".into());
        }
        let token = tempfile::Builder::new()
            .prefix("concept-")
            .rand_bytes(12)
            .tempfile_in(root)
            .map_err(|e| format!("Cannot generate concept ID: {e}"))?;
        let id = token
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|s| id_ok(s, "concept-", 12) && self.get(s).is_none())
            .ok_or("Could not allocate a unique Gallery ID.")?
            .to_owned();
        self.concepts.insert(
            0,
            Concept {
                id: id.clone(),
                name: name.trim().to_owned(),
                description: description.trim().to_owned(),
                images: Vec::new(),
                revision: 1,
                archived: false,
                character_id: None,
            },
        );
        Ok(id)
    }

    /// Imports local originals as one concept (or appends to the selected concept).
    /// The catalog is only published after every file in the batch has been validated.
    pub fn import(
        &self,
        root: &Path,
        id: Option<&str>,
        paths: &[PathBuf],
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<(Self, String), String> {
        self.import_images(root, id, paths, name, description, |path| {
            input_metadata(path)?;
            File::open(path).map_err(|e| format!("Cannot read Gallery image: {e}"))
        })
    }

    /// The caller must explicitly target an active concept and its latest revision.
    /// Input is restricted to regular files staged under a project's inbox.
    pub fn import_staged(
        &self,
        root: &Path,
        id: &str,
        expected: u64,
        names: &[String],
    ) -> Result<(Self, String), String> {
        let c = self
            .get(id)
            .ok_or("Reference concept was not found in this project.")?;
        if c.archived || c.revision != expected {
            return Err(
                "Gallery concept is archived or its revision changed. Reload before importing."
                    .into(),
            );
        }
        let paths = names
            .iter()
            .map(|name| {
                if !visible(name, 160)
                    || name.contains(['/', '\\', ':'])
                    || name.ends_with(['.', ' '])
                    || !matches!(
                        Path::new(name).components().next(),
                        Some(std::path::Component::Normal(_))
                    )
                {
                    return Err("Use a plain file name from this project's gallery-inbox.".into());
                }
                Ok(Path::new("gallery-inbox").join(name))
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.import_images(root, Some(id), &paths, None, None, |path| {
            crate::projects::open_regular_member(root, path)
        })
    }

    /// Creates one new reference concept from an explicitly hashed inbox file.
    /// Replay verifies both registered outputs; it never reassigns a receipt.
    pub(crate) fn import_registered(
        &self, root:&Path, request:RegisteredRequest,
    )->Result<(Concept,bool),String>{
        let name=&request.file_name;
        let key=&request.idempotency_key;
        if !visible(name,160) || name.contains(['/', '\\', ':']) || name.ends_with(['.',' '])
            || !matches!(Path::new(name).components().next(),Some(std::path::Component::Normal(_)))
            || !visible(key,160) || key.len()<8 || key.trim()!=key
            || !characters::valid_digest(&request.expected_sha256) {
            return Err("Supply one regular Gallery inbox file, its exact SHA-256 and an idempotency key.".into());
        }
        let token=format!("{:x}",Sha256::digest(key.as_bytes()));
        let scope=serde_json::to_vec(&(name,&request.expected_sha256)).map_err(|e|e.to_string())?;
        let request_sha256=format!("{:x}",Sha256::digest(scope));
        if let Some(receipt)=self.registered_source_imports.get(&token) {
            if receipt.request_sha256!=request_sha256 || receipt.image_sha256!=request.expected_sha256 {
                return Err("The idempotency key belongs to a different exact reference import.".into());
            }
            let concept=self.get(&receipt.concept_id).ok_or("The original reference concept is missing.")?;
            let proof=self.verify_concept_image(root,&concept.id,concept.revision,&receipt.image_sha256)?;
            if proof.preview_sha256!=receipt.preview_sha256 || Self::open_owned(root)?!=*self {
                return Err("The registered reference or its preview changed. Nothing was recreated.".into());
            }
            return Ok((concept.clone(),true));
        }
        let path=Path::new("gallery-inbox").join(name);
        let file=crate::projects::open_regular_member(root,&path)?;
        let len=file.metadata().map_err(|e|e.to_string())?.len();
        if len==0 || len>MAX_IMAGE {return Err("Gallery accepts nonempty images up to 128 MiB.".into());}
        let (image,bytes,preview)=read_image(&path,file,len)?;
        if image.sha256!=request.expected_sha256 {
            return Err("The staged Gallery source does not match the requested SHA-256.".into());
        }
        let preview_sha256=format!("{:x}",Sha256::digest(&preview));
        let (root,_guard)=self.lock(root)?;
        let mut next=self.clone();
        let title=path.file_stem().and_then(|n|n.to_str()).filter(|s|visible(s,240))
            .unwrap_or("New reference concept");
        let id=next.append_concept(&root,title,"")?;
        next.checked_mut(&id)?.images.push(image.clone());
        next.registered_source_imports.insert(token,RegisteredReceipt{
            concept_id:id.clone(),request_sha256,image_sha256:image.sha256.clone(),preview_sha256:preview_sha256.clone()
        });
        let media=media_directory(&root,true)?;
        let mut staged=Vec::new();
        staged.extend(stage_bytes(image.path(&root),&bytes,Some(&image.sha256))?);
        staged.extend(stage_bytes(image.thumb(&root),&preview,Some(&preview_sha256))?);
        let mut created=Vec::new();
        let result=(|| {
            for f in staged { if let Some(path)=f.publish()? {created.push(path);} }
            sync_folder(&media);
            next.write(&root)
        })();
        if result.is_err() {
            for path in created { let _=fs::remove_file(path); }
            sync_folder(&media);
        }
        result?;
        Ok((next.get(&id).ok_or("The saved Gallery concept is missing.")?.clone(),false))
    }

    fn import_images(
        &self,
        root: &Path,
        id: Option<&str>,
        paths: &[PathBuf],
        name: Option<&str>,
        description: Option<&str>,
        open: impl Fn(&Path) -> Result<File, String>,
    ) -> Result<(Self, String), String> {
        if paths.is_empty() || paths.len() > BATCH {
            return Err("Select between 1 and 64 local images.".into());
        }
        let mut total = 0u64;
        let mut inputs = Vec::with_capacity(paths.len());
        for path in paths {
            let file = open(path)?;
            let info = file
                .metadata()
                .map_err(|e| format!("Cannot read Gallery image metadata: {e}"))?;
            if !info.is_file() || info.len() == 0 || info.len() > MAX_IMAGE {
                return Err("Gallery accepts regular, nonempty images up to 128 MiB.".into());
            }
            total = total
                .checked_add(info.len())
                .ok_or("Image import is too large.")?;
            if total > MAX_GROUP {
                return Err("Gallery batch exceeds 512 MiB.".into());
            }
            inputs.push((path, file, info.len()));
        }
        if name.is_some_and(|s| !visible(s, 240)) || description.is_some_and(|s| !description_ok(s))
        {
            return Err("Invalid concept title or description.".into());
        }
        let (root, _lock) = self.lock(root)?;
        let mut next = self.clone();
        let fallback_name = paths[0]
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| visible(s, 240))
            .unwrap_or("New reference concept");
        let (id, is_new) = match id {
            Some(id) => (id.to_owned(), false),
            None => (
                next.append_concept(
                    &root,
                    name.unwrap_or(fallback_name),
                    description.unwrap_or(""),
                )?,
                true,
            ),
        };
        let concept = next.checked_mut(&id)?;
        if concept.archived {
            return Err("Restore this archived concept before editing its references.".into());
        }
        if let Some(name) = name {
            concept.name = name.trim().to_owned();
        }
        if let Some(description) = description {
            concept.description = description.trim().to_owned();
        }
        let media = media_directory(&root, true)?;
        let mut staged = Vec::new();
        let mut accepted_bytes = 0u64;
        for (path, file, length) in inputs {
            let (image, bytes, preview) = read_image(path, file, length)?;
            accepted_bytes = accepted_bytes
                .checked_add(bytes.len() as u64)
                .ok_or("Image import is too large.")?;
            if accepted_bytes > MAX_GROUP {
                return Err("Gallery batch exceeds 512 MiB.".into());
            }
            if concept.images.iter().any(|i| i.sha256 == image.sha256) {
                continue;
            }
            if concept.images.len() >= MAX_REFERENCES {
                return Err("This concept has reached its reference limit.".into());
            }
            staged.extend(stage_bytes(image.path(&root), &bytes, Some(&image.sha256))?);
            staged.extend(stage_bytes(image.thumb(&root), &preview, None)?);
            concept.images.push(image);
        }
        if next == *self {
            return Ok((next, id));
        }
        if !is_new {
            let changed = next.checked_mut(&id)?;
            changed.revision = changed
                .revision
                .checked_add(1)
                .ok_or("Gallery revision limit reached.")?;
        }
        let mut created = Vec::new();
        let result = (|| {
            for file in staged {
                if let Some(path) = file.publish()? {
                    created.push(path);
                }
            }
            sync_folder(&media);
            next.write(&root)
        })();
        if result.is_err() {
            for path in created {
                let _ = fs::remove_file(path);
            }
            sync_folder(&media);
        }
        result?;
        Ok((next, id))
    }

    /// Attach one explicitly selected managed image to an existing native asset.
    /// The original is immutable, shared within this project; the asset owns a
    /// separate link so detaching or archiving the concept does not discard it.
    pub(crate) fn attach_to_asset(
        &self,
        root: &Path,
        assets: &crate::assets_catalog::Catalog,
        concept_id: &str,
        revision: u64,
        sha256: &str,
        asset_id: &str,
    ) -> Result<(crate::assets_catalog::Catalog, bool), String> {
        let (root, _lock) = self.lock(root)?;
        let source = self.verify_concept_image(&root, concept_id, revision, sha256)?;
        assets.attach_gallery_reference(&root, asset_id, source)
    }

    /// Check exact active membership and the anchored original/preview pair.
    pub(crate) fn verify_concept_image(
        &self,
        root: &Path,
        concept_id: &str,
        revision: u64,
        sha256: &str,
    ) -> Result<AssetReference, String> {
        let c = self.get(concept_id).ok_or("Gallery concept is missing.")?;
        if c.archived {
            return Err("The linked Gallery concept is archived.".into());
        }
        if c.revision != revision {
            return Err("The Gallery concept changed. Reload before selecting a source.".into());
        }
        let image = c
            .images
            .iter()
            .find(|i| i.sha256 == sha256)
            .ok_or("The source image is not attached to the linked concept.")?;
        let original = managed_asset_media_hash(root, &image.path(root), MAX_IMAGE)?;
        if original != image.sha256 {
            return Err("Managed Gallery original does not match its saved SHA-256.".into());
        }
        let preview_sha256 = managed_asset_media_hash(root, &image.thumb(root), 8 * 1024 * 1024)?;
        Ok(AssetReference {
            concept_id: c.id.clone(),
            concept_name: c.name.clone(),
            concept_revision: c.revision,
            image: image.clone(),
            preview_sha256,
        })
    }

    pub(crate) fn locked_source(
        root: &Path,
        concept_id: &str,
        revision: u64,
        sha256: &str,
    ) -> Result<(File, AssetReference), String> {
        let book = Self::open(root)?;
        let (root, guard) = book.lock(root)?;
        let source = book.verify_concept_image(&root, concept_id, revision, sha256)?;
        Ok((guard, source))
    }

    /// Create once or reopen the linked character. Original Gallery images are
    /// immutable; character references become independent tracked copies.
    pub fn start_character(
        &self,
        root: &Path,
        concept_id: &str,
    ) -> Result<(Self, characters::Catalog, Option<String>), String> {
        let (root, _lock) = self.lock(root)?;
        let mut next = self.clone();
        let card = next.checked_mut(concept_id)?;
        if card.archived || (card.images.is_empty() && card.character_id.is_none()) {
            return Err("Start production from an active concept that has source images.".into());
        }
        let mut catalog = characters::Catalog::open(&root)?;
        let created;
        let id = match card.character_id.as_deref() {
            Some(id) => {
                catalog = catalog.select(&root, id)?;
                created = false;
                id.to_owned()
            }
            None => {
                let name: String = card.name.chars().take(64).collect();
                catalog = catalog.create(&root, name.trim())?;
                let id = catalog.active.clone().ok_or("New character has no ID.")?;
                card.character_id = Some(id.clone());
                card.revision = card
                    .revision
                    .checked_add(1)
                    .ok_or("Gallery revision limit reached.")?;
                created = true;
                id
            }
        };
        // Persist the link before importing references: if storage fails the UI
        // can resume the same character rather than creating a duplicate.
        if created {
            next.write(&root)?;
        }
        let card = next.get(concept_id).ok_or("Concept disappeared.")?;
        let mut notice = None;
        for image in &card.images {
            let ch = catalog.get(&id).ok_or("Linked character disappeared.")?;
            if ch.references.iter().any(|r| r.digest() == image.sha256) {
                continue;
            }
            if ch.references.len() >= 40 {
                notice = Some(
                    "Character reference limit reached. The original set is retained in Gallery."
                        .into(),
                );
                break;
            }
            let source = image.path(&root);
            match verify_file(&source, &image.sha256)
                .and_then(|_| catalog.import_reference(&root, &id, &source))
            {
                Ok(updated) => catalog = updated,
                Err(error) => {
                    notice = Some(format!(
                        "Character is linked; one or more references could not be copied. {error}"
                    ));
                    break;
                }
            }
        }
        Ok((next, catalog, notice))
    }

    pub fn backup_files(root: &Path) -> Result<Vec<PathBuf>, String> {
        if regular(&root.join(INDEX))?.is_none() {
            return Ok(Vec::new());
        }
        let mut out = BTreeSet::from([PathBuf::from(INDEX)]);
        for c in Self::open(root)?.concepts {
            for i in c.images {
                for path in [i.path(root), i.thumb(root)] {
                    regular(&path)?
                        .ok_or_else(|| format!("Missing Gallery image: {}", path.display()))?;
                    out.insert(
                        path.strip_prefix(root)
                            .map_err(|e| e.to_string())?
                            .to_owned(),
                    );
                }
            }
        }
        Ok(out.into_iter().collect())
    }

    pub fn preview_path(root: &Path, image: &Image) -> Option<PathBuf> {
        let root = root_directory(root).ok()?;
        media_directory(&root, false).ok()?;
        let path = image.thumb(&root);
        regular(&path).ok().flatten().map(|_| path)
    }
}

fn managed_asset_media_hash(root: &Path, path: &Path, maximum: u64) -> Result<String, String> {
    let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
    let file = crate::projects::open_regular_member(root, relative)?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len > maximum {
        return Err("Managed Gallery image is missing or exceeds its size limit.".into());
    }
    crate::projects::stream(file, std::io::sink(), len).map(|(_, sha)| sha)
}

fn input_metadata(path: &Path) -> Result<fs::Metadata, String> {
    if !path.is_absolute() {
        return Err("Gallery imports require an absolute local file path.".into());
    }
    #[cfg(windows)]
    if path.to_string_lossy().starts_with(r"\\") {
        return Err("Use a local drive for Gallery imports.".into());
    }
    let m = regular(path)?.ok_or_else(|| format!("Missing image: {}", path.display()))?;
    if m.len() == 0 || m.len() > MAX_IMAGE {
        return Err("Gallery accepts images up to 128 MiB.".into());
    }
    Ok(m)
}

pub(crate) fn snapshot_local_image(path: &Path) -> Result<(Image, Vec<u8>, Vec<u8>), String> {
    let before = input_metadata(path)?;
    let file = File::open(path).map_err(|_| "Cannot open the selected image.")?;
    let opened = file
        .metadata()
        .map_err(|_| "Cannot inspect the selected image.")?;
    if !crate::viewer_inspect::same_object(&before, &opened) {
        return Err("The selected image changed before it could be read.".into());
    }
    let snapshot = read_image(path, file, opened.len())?;
    if !crate::viewer_inspect::same_object(&before, &input_metadata(path)?) {
        return Err("The selected image changed during import.".into());
    }
    Ok(snapshot)
}

/// Decode the managed original, not the cached preview. The caller must
/// pin current membership and own the writer lease if it will publish.
pub(crate) fn snapshot_managed_image(
    root: &Path,
    expected: &AssetReference,
) -> Result<(Image, Vec<u8>, Vec<u8>), String> {
    let path = expected.image.path(root);
    let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
    let file = crate::projects::open_regular_member(root, rel)?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len > MAX_IMAGE {
        return Err("The original Gallery image exceeds its size limit.".into());
    }
    let (actual, original, preview) = read_image(&path, file, len)?;
    if actual.sha256 != expected.image.sha256 || actual.extension != expected.image.extension {
        return Err("The original Gallery image no longer matches the selected frame.".into());
    }
    if format!("{:x}", Sha256::digest(&preview)) != expected.preview_sha256 {
        return Err("The Gallery preview does not match the selected original.".into());
    }
    Ok((expected.image.clone(), original, preview))
}

fn read_image(path: &Path, file: File, length: u64) -> Result<(Image, Vec<u8>, Vec<u8>), String> {
    let mut bytes = Vec::new();
    file.take(length + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read Gallery image: {e}"))?;
    if bytes.len() as u64 != length {
        return Err("Gallery image changed during import.".into());
    }
    let format = image::guess_format(&bytes).map_err(|e| format!("Unrecognized image: {e}"))?;
    let extension = match format {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Gif => "gif",
        _ => return Err("Select PNG, JPEG, WebP or GIF images.".into()),
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let preview = reader
        .decode()
        .map_err(|e| format!("Cannot decode Gallery image: {e}"))?
        .thumbnail(768, 768);
    let mut png = Cursor::new(Vec::new());
    preview
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| format!("Cannot make preview: {e}"))?;
    let name: String = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let image = Image {
        name: if name.trim().is_empty() {
            format!("Reference.{extension}")
        } else {
            name
        },
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        extension: extension.into(),
    };
    Ok((image, bytes, png.into_inner()))
}

fn verify_file(path: &Path, expected: &str) -> Result<(), String> {
    let Some(m) = regular(path)? else {
        return Err("Managed Gallery image is missing.".into());
    };
    if m.len() > MAX_IMAGE {
        return Err("Managed Gallery image exceeds its size limit.".into());
    }
    let mut sha = Sha256::new();
    let file = File::open(path).map_err(|e| e.to_string())?;
    let copied =
        std::io::copy(&mut file.take(MAX_IMAGE + 1), &mut sha).map_err(|e| e.to_string())?;
    if copied <= MAX_IMAGE && format!("{:x}", sha.finalize()) == expected {
        Ok(())
    } else {
        Err("Managed Gallery image does not match its saved digest.".into())
    }
}

struct Staged {
    path: PathBuf,
    expected: Option<String>,
    file: tempfile::NamedTempFile,
}

impl Staged {
    fn publish(self) -> Result<Option<PathBuf>, String> {
        match self.file.persist_noclobber(&self.path) {
            Ok(_) => Ok(Some(self.path)),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                check_existing(&self.path, self.expected.as_deref())?;
                Ok(None)
            }
            Err(e) => Err(format!("Cannot publish Gallery image: {}", e.error)),
        }
    }
}

fn check_existing(path: &Path, expected: Option<&str>) -> Result<(), String> {
    if let Some(expected) = expected {
        verify_file(path, expected)
    } else {
        regular(path)?.ok_or("Gallery preview file is missing.")?;
        Ok(())
    }
}

fn stage_bytes(
    path: PathBuf,
    bytes: &[u8],
    expected: Option<&str>,
) -> Result<Option<Staged>, String> {
    if regular(&path)?.is_some() {
        check_existing(&path, expected)?;
        return Ok(None);
    }
    let directory = path.parent().ok_or("Missing Gallery storage path.")?;
    let mut file = tempfile::Builder::new()
        .prefix(".gallery-stage-")
        .tempfile_in(directory)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| format!("Cannot store Gallery image: {e}"))?;
    Ok(Some(Staged {
        path,
        expected: expected.map(str::to_owned),
        file,
    }))
}

fn sync_folder(path: &Path) {
    #[cfg(unix)]
    let _ = File::open(path).and_then(|f| f.sync_all());
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn image(root: &Path, name: &str, red: u8) -> PathBuf {
        let path = root.join(name);
        RgbaImage::from_pixel(15, 20, Rgba([red, 30, 60, 255]))
            .save(&path)
            .unwrap();
        path
    }

    #[test]
    fn imports_multiple_immutable_images_as_one_project_concept() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let a = image(source.path(), "a.png", 5);
        let b = image(source.path(), "b.png", 25);
        let (saved, id) = Gallery::open(root.path())
            .unwrap()
            .import(
                root.path(),
                None,
                &[a.clone(), b.clone(), a.clone()],
                Some("Model study"),
                Some("Two viewpoints"),
            )
            .unwrap();
        let c = saved.get(&id).unwrap();
        assert_eq!(c.images.len(), 2);
        assert_eq!(
            fs::read(c.images[0].path(root.path())).unwrap(),
            fs::read(a).unwrap()
        );
        assert_eq!(
            fs::read(c.images[1].path(root.path())).unwrap(),
            fs::read(b).unwrap()
        );
        assert_eq!(Gallery::open(root.path()).unwrap(), saved);
        assert_eq!(Gallery::backup_files(root.path()).unwrap().len(), 5);
    }

    #[test]
    fn gif_and_webp_are_previewed_and_linked_without_changing_original_bytes() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let gif = image(source.path(), "preview.gif", 30);
        let webp = image(source.path(), "preview.webp", 60);
        let (gallery, id) = Gallery::open(root.path())
            .unwrap()
            .import(root.path(), None, &[gif.clone(), webp.clone()], None, None)
            .unwrap();
        let group = gallery.get(&id).unwrap();
        assert_eq!(group.images[0].extension, "gif");
        assert_eq!(group.images[1].extension, "webp");
        for (reference, source) in group.images.iter().zip([gif, webp]) {
            assert_eq!(
                fs::read(reference.path(root.path())).unwrap(),
                fs::read(source).unwrap()
            );
            assert!(image::open(reference.thumb(root.path())).is_ok());
        }
        let (_, catalog, warning) = gallery.start_character(root.path(), &id).unwrap();
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(catalog.selected().unwrap().references.len(), 2);
    }

    #[test]
    fn invalid_image_and_stale_edits_do_not_publish_changes() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let (saved, id) = Gallery::open(root.path())
            .unwrap()
            .create(root.path(), "Initial")
            .unwrap();
        let good = image(source.path(), "color.png", 42);
        let bad = source.path().join("broken.png");
        fs::write(&bad, b"not an image").unwrap();
        assert!(
            saved
                .import(root.path(), Some(&id), &[good, bad], None, None)
                .is_err()
        );
        assert_eq!(Gallery::open(root.path()).unwrap(), saved);
        assert!(
            fs::read_dir(root.path().join(MEDIA))
                .unwrap()
                .next()
                .is_none()
        );
        let archived = saved.archive(root.path(), &id, true).unwrap();
        assert!(
            saved
                .update(root.path(), &id, Some("Stale edit"), None)
                .is_err()
        );
        assert!(archived.get(&id).unwrap().archived);
    }

    #[test]
    fn production_link_resumes_and_preserves_original_hash() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let input = image(source.path(), "body.png", 100);
        let (saved, id) = Gallery::open(root.path())
            .unwrap()
            .import(root.path(), None, &[input], None, None)
            .unwrap();
        let (linked, catalog, notice) = saved.start_character(root.path(), &id).unwrap();
        assert!(notice.is_none(), "{notice:?}");
        let active = catalog.selected().unwrap();
        let c = linked.get(&id).unwrap();
        assert_eq!(Some(&active.id), c.character_id.as_ref());
        assert_eq!(active.references[0].digest(), c.images[0].sha256);
        let (_, catalog, notice) = linked.start_character(root.path(), &id).unwrap();
        assert!(notice.is_none(), "{notice:?}");
        assert_eq!(catalog.entries.len(), 1);
        assert_eq!(catalog.selected().unwrap().references.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn cannot_import_to_symlinked_media() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let file = image(source.path(), "a.png", 7);
        std::os::unix::fs::symlink(other.path(), root.path().join(MEDIA)).unwrap();
        let gallery = Gallery::open(root.path()).unwrap();
        assert!(
            gallery
                .import(root.path(), None, &[file], None, None)
                .is_err()
        );
        assert!(!root.path().join(INDEX).exists());
        assert!(fs::read_dir(other.path()).unwrap().next().is_none());
    }
}
