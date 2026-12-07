//! Named asset-set drafts, frozen versions and checked delivery.
use crate::{
    assets_catalog::{Catalog, Kind, valid_id},
    characters::valid_digest,
    projects::{checked_file, directory, ordinary, reserved_storage, stream},
    workspace::Review,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

pub const INDEX: &str = "asset-sets.json";
pub const FILES: &str = "asset-set-files";
const MAX_INDEX: u64 = 4 << 20;
const MAX_MODEL: u64 = 384 << 20;
const MAX_SETS: usize = 32;
const MAX_REVISIONS: usize = 24;
const MAX_MEMBERS: usize = 24;
const MAX_SET_BYTES: u64 = 2 << 30;
type R<T> = Result<T, String>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    pub sets: Vec<AssetSet>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetSet {
    pub id: String,
    pub name: String,
    pub members: Vec<String>,
    pub revisions: Vec<Snapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub number: u64,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub asset: String,
    pub name: String,
    pub kind: Kind,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u8,
    book: Book,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn set_id(s: &str) -> bool {
    s.strip_prefix("set-")
        .is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}
fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 64 && !s.chars().any(char::is_control)
}
fn ids<'a>(members: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    members.fold(true, |ok, id| ok && valid_id(id) && seen.insert(id)) && seen.len() <= MAX_MEMBERS
}
fn sync_dir(path: &Path) {
    #[cfg(unix)]
    let _ = File::open(path).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = path;
}

fn check_blob(root: &Path, p: &Part) -> R<()> {
    let rel = p.relative();
    let (file, len) = checked_file(root, &rel)?;
    if len != p.bytes {
        return Err(format!("{}: frozen GLB size changed.", p.name));
    }
    let (_, hash) = stream(file, io::sink(), p.bytes)?;
    if hash != p.sha256 {
        return Err(format!("{}: frozen GLB checksum mismatch.", p.name));
    }
    Ok(())
}

impl Part {
    pub fn relative(&self) -> PathBuf {
        Path::new(FILES).join(format!("{}.glb", self.sha256))
    }

    pub fn preview(&self, root: &Path) -> R<glb::Scene> {
        let rel = self.relative();
        let (file, len) = checked_file(root, &rel)?;
        if len != self.bytes {
            return Err("Frozen GLB size mismatch.".into());
        }
        let scene = glb::load_stream(PathBuf::from(format!("{}.glb", self.name)), file, None)?;
        use sha2::{Digest, Sha256};
        if format!("{:x}", Sha256::digest(&*scene.bytes)) != self.sha256 {
            return Err("Frozen GLB checksum mismatch.".into());
        }
        Ok(scene)
    }
}
use crate::glb;

impl Book {
    pub fn open(root: &Path) -> R<Self> {
        let path = root.join(INDEX);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && ordinary(&m) => (),
            Ok(_) => return Err("Unsafe asset set index.".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(err(e)),
        }
        let mut bytes = vec![];
        File::open(path)
            .map_err(err)?
            .take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Asset set index exceeds size limit.".into());
        }
        let m: Manifest = serde_json::from_slice(&bytes).map_err(err)?;
        if m.format != 1 {
            return Err("Unknown asset sets format.".into());
        }
        m.book.validate()?;
        Ok(m.book)
    }

    fn validate(&self) -> R<()> {
        let mut set_ids = HashSet::new();
        let mut names = HashSet::new();
        let mut sizes = BTreeMap::new();
        if self.sets.len() > MAX_SETS {
            return Err("Too many asset sets.".into());
        }
        for set in &self.sets {
            if !set_id(&set.id)
                || !set_ids.insert(&set.id)
                || !label(&set.name)
                || !names.insert(set.name.to_lowercase())
                || !ids(set.members.iter().map(String::as_str))
                || set.revisions.len() > MAX_REVISIONS
            {
                return Err("Invalid asset set or draft membership.".into());
            }
            for (i, snap) in set.revisions.iter().enumerate() {
                if snap.number != (i + 1) as u64
                    || snap.parts.is_empty()
                    || !ids(snap.parts.iter().map(|p| p.asset.as_str()))
                {
                    return Err("Invalid asset set revision.".into());
                }
                let mut total = 0u64;
                for p in &snap.parts {
                    if !label(&p.name)
                        || !valid_digest(&p.sha256)
                        || !(16..=MAX_MODEL).contains(&p.bytes)
                        || sizes
                            .insert(&p.sha256, p.bytes)
                            .is_some_and(|n| n != p.bytes)
                    {
                        return Err("Invalid frozen member in asset set revision.".into());
                    }
                    total += p.bytes;
                }
                if total > MAX_SET_BYTES {
                    return Err("Frozen asset set exceeds 2 GiB.".into());
                }
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> R<&AssetSet> {
        self.sets
            .iter()
            .find(|set| set.id == id)
            .ok_or("Asset set no longer exists.".into())
    }

    fn lock(&self, root: &Path) -> R<File> {
        directory(root)?;
        let p = root.join(".asset-sets.lock");
        if let Ok(m) = fs::symlink_metadata(&p)
            && (!ordinary(&m) || !m.is_file())
        {
            return Err("Unsafe asset set lock.".into());
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(p)
            .map_err(err)?;
        lock.try_lock()
            .map_err(|e| format!("Asset sets are busy: {e}"))?;
        if Self::open(root)? != *self {
            return Err("Asset sets changed. Reload before saving.".into());
        }
        Ok(lock)
    }

    fn save(&self, root: &Path) -> R<()> {
        self.validate()?;
        let mut temp = tempfile::NamedTempFile::new_in(root).map_err(err)?;
        serde_json::to_writer_pretty(
            temp.as_file_mut(),
            &Manifest {
                format: 1,
                book: self.clone(),
            },
        )
        .map_err(err)?;
        if temp.as_file().metadata().map_err(err)?.len() > MAX_INDEX {
            return Err("Asset set index exceeds size limit.".into());
        }
        temp.as_file().sync_all().map_err(err)?;
        temp.persist(root.join(INDEX)).map_err(err)?;
        sync_dir(root);
        Ok(())
    }

    pub fn create(&self, root: &Path, name: &str) -> R<(Self, String)> {
        let name = name.trim();
        if !label(name) {
            return Err("Enter a set name of 1–64 characters without control characters.".into());
        }
        if self.sets.len() >= MAX_SETS
            || self
                .sets
                .iter()
                .any(|s| s.name.to_lowercase() == name.to_lowercase())
        {
            return Err("Set name already exists, or this project has 32 sets.".into());
        }
        let _lock = self.lock(root)?;
        let seed = tempfile::Builder::new()
            .prefix("set-")
            .rand_bytes(12)
            .tempfile_in(root)
            .map_err(err)?;
        let id = seed
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| set_id(s))
            .ok_or("Cannot create asset set ID.")?
            .to_owned();
        let mut next = self.clone();
        next.sets.push(AssetSet {
            id: id.clone(),
            name: name.into(),
            members: vec![],
            revisions: vec![],
        });
        next.save(root)?;
        Ok((next, id))
    }

    pub fn toggle(&self, root: &Path, set: &str, asset: &str) -> R<Self> {
        let _lock = self.lock(root)?;
        let index = self
            .sets
            .iter()
            .position(|s| s.id == set)
            .ok_or("Pick an asset set.")?;
        let mut next = self.clone();
        let members = &mut next.sets[index].members;
        if let Some(i) = members.iter().position(|id| id == asset) {
            members.remove(i);
        } else {
            if Catalog::open(root)?.get(asset).is_none() {
                return Err("This card is not in the active project.".into());
            }
            if members.len() >= MAX_MEMBERS {
                return Err("A set can contain at most 24 cards.".into());
            }
            members.push(asset.into());
        }
        next.save(root)?;
        Ok(next)
    }

    pub fn freeze(&self, root: &Path, catalog: &Catalog, set_id: &str) -> R<Self> {
        let _set_lock = self.lock(root)?;
        let _asset_lock = catalog.lock(root)?;
        let s = self.get(set_id)?;
        if s.members.is_empty() || s.revisions.len() >= MAX_REVISIONS {
            return Err("Add members first; a set can store at most 24 revisions.".into());
        }
        let catalog_dir = root.join("assets");
        directory(&catalog_dir)?;
        let mut parts = vec![];
        let mut src = vec![];
        let mut lockfiles = vec![];
        let mut budget = 0;
        for id in &s.members {
            let a = catalog
                .get(id)
                .ok_or("A draft member is no longer in the active project.")?;
            let dir = a.path(root);
            directory(&dir)?;
            let review = Review::open(&dir)?;
            lockfiles.push(review.lock(&dir)?);
            if !a.export_ready(&review) {
                return Err(format!(
                    "{}: approve Current and resolve any pending candidate before freezing.",
                    a.name
                ));
            }
            let rev = review.current.as_ref().unwrap();
            let rel = rev
                .path(&dir)
                .strip_prefix(root)
                .map_err(err)?
                .to_path_buf();
            let (f, len) = checked_file(root, &rel)?;
            if !(16..=MAX_MODEL).contains(&len) {
                return Err(format!("{}: unexpected GLB size.", a.name));
            }
            budget += len;
            if budget > MAX_SET_BYTES {
                return Err("Selected GLBs exceed the 2 GiB set limit.".into());
            }
            parts.push(Part {
                asset: id.clone(),
                name: a.name.clone(),
                kind: a.kind,
                sha256: rev.id().into(),
                bytes: len,
            });
            src.push(f);
        }
        if s.revisions.last().is_some_and(|snap| snap.parts == parts) {
            return Err(
                "This exact ordered selection is already the latest frozen revision.".into(),
            );
        }
        let folder = root.join(FILES);
        match fs::symlink_metadata(&folder) {
            Ok(_) => {
                directory(&folder)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&folder).map_err(err)?;
            }
            Err(e) => return Err(err(e)),
        }
        let mut pending = BTreeMap::new();
        for (f, p) in src.into_iter().zip(&parts) {
            match fs::symlink_metadata(root.join(p.relative())) {
                Ok(_) => {
                    let (_, hash) = stream(f, io::sink(), p.bytes)?;
                    if hash != p.sha256 {
                        return Err(format!("{}: approved Current checksum mismatch.", p.name));
                    }
                    check_blob(root, p)?;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let mut temp = tempfile::NamedTempFile::new_in(&folder).map_err(err)?;
                    let (_, hash) = stream(f, temp.as_file_mut(), p.bytes)?;
                    if hash != p.sha256 {
                        return Err(format!("{}: approved Current checksum mismatch.", p.name));
                    }
                    temp.as_file().sync_all().map_err(err)?;
                    pending.insert(p.relative(), temp);
                }
                Err(e) => return Err(err(e)),
            }
        }
        for (rel, f) in pending {
            f.persist_noclobber(root.join(rel)).map_err(err)?;
        }
        sync_dir(&folder);
        let mut next = self.clone();
        let out = next.sets.iter_mut().find(|s| s.id == set_id).unwrap();
        out.revisions.push(Snapshot {
            number: (out.revisions.len() + 1) as u64,
            parts,
        });
        next.save(root)?;
        Ok(next)
    }

    pub fn snapshot(&self, set: &str, no: u64) -> R<&Snapshot> {
        self.get(set)?
            .revisions
            .iter()
            .find(|s| s.number == no)
            .ok_or("Unknown asset set revision.".into())
    }

    pub fn export(&self, root: &Path, set: &str, no: u64, target: &Path) -> R<PathBuf> {
        let target = directory(target)?;
        if target.starts_with(directory(root)?) || reserved_storage(&target) {
            return Err("Choose a folder outside the source project and its backups.".into());
        }
        let _lock = self.lock(root)?;
        let s = self.get(set)?;
        let snap = self.snapshot(set, no)?;
        let staged = tempfile::Builder::new()
            .prefix(".Asset-Set-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut members = vec![];
        for (i, p) in snap.parts.iter().enumerate() {
            let stem: String = p
                .name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .take(48)
                .collect();
            let stem = stem.trim_matches('-');
            let name = format!(
                "{:02}-{}.glb",
                i + 1,
                if stem.is_empty() { "asset" } else { stem }
            );
            let out = staged.path().join(&name);
            let mut dest = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&out)
                .map_err(err)?;
            let (f, len) = checked_file(root, &p.relative())?;
            if len != p.bytes {
                return Err(format!("{}: frozen GLB size mismatch.", p.name));
            }
            let (_, hash) = stream(f, &mut dest, len)?;
            if hash != p.sha256 {
                return Err(format!("{}: frozen GLB checksum mismatch.", p.name));
            }
            dest.sync_all().map_err(err)?;
            let (_, verify) = stream(File::open(&out).map_err(err)?, io::sink(), p.bytes)?;
            if verify != p.sha256 {
                return Err("Written GLB failed verification.".into());
            }
            members.push(
                json!({"path":name,"assetId":p.asset,"name":p.name,"kind":p.kind,
                                "bytes":p.bytes,"sha256":p.sha256}),
            );
        }
        let f = File::create(staged.path().join("manifest.json")).map_err(err)?;
        serde_json::to_writer_pretty(&f,&json!({
            "format":1,"type":"native-asset-set","id":s.id,"name":s.name,"revision":no,"files":members
        })).map_err(err)?;
        f.sync_all().map_err(err)?;
        sync_dir(staged.path());
        let name = staged
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Missing package name.")?
            .trim_start_matches('.');
        let path = target.join(name);
        if path.try_exists().map_err(err)? {
            return Err("Package destination already exists.".into());
        }
        fs::rename(staged.path(), &path).map_err(err)?;
        let _ = staged.keep();
        sync_dir(&target);
        Ok(path)
    }

    pub fn backup_files(root: &Path) -> R<Vec<(PathBuf, String)>> {
        let book = Self::open(root)?;
        let mut unique = BTreeMap::new();
        for p in book
            .sets
            .iter()
            .flat_map(|s| s.revisions.iter().flat_map(|r| &r.parts))
        {
            let rel = p.relative();
            if unique.contains_key(&rel) {
                continue;
            }
            let (_, len) = checked_file(root, &rel)?;
            if len != p.bytes {
                return Err(format!("{}: frozen GLB size mismatch.", p.name));
            }
            unique.insert(rel, p.sha256.clone());
        }
        Ok(unique.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::tests::{input, triangle},
        projects::Library,
    };

    #[test]
    fn exact_frozen_versions_survive_source_history_and_backup() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::at(t.path().join("app"));
        let project = lib.create("Environment").unwrap();
        let root = &project.root;
        let a = input(t.path(), "Stone Lantern.glb", &triangle(1.), Kind::Prop);
        let b = input(t.path(), "Ruined Arch.glb", &triangle(2.), Kind::Modular);
        let (catalog, states) = Catalog::default().import_batch(root, &[a, b]).unwrap();
        let a = catalog.entries[0].clone();
        let b = catalog.entries[1].clone();
        let begin = Book::default();
        let (draft, id) = begin.create(root, "Gate set").unwrap();
        assert!(begin.create(root, "Another").is_err());
        assert!(draft.create(root, "gate SET").is_err());
        let draft = draft
            .toggle(root, &id, &a.id)
            .unwrap()
            .toggle(root, &id, &b.id)
            .unwrap();
        let first = states[&a.id].current.as_ref().unwrap();
        let second = states[&b.id].current.as_ref().unwrap();
        let catalog = catalog.approve(root, &a.id, first.id()).unwrap();
        assert!(
            draft
                .freeze(root, &catalog, &id)
                .unwrap_err()
                .contains("Ruined Arch")
        );
        assert!(!root.join(FILES).exists());
        assert_eq!(Book::open(root).unwrap(), draft);
        let catalog = catalog.approve(root, &b.id, second.id()).unwrap();
        let book = draft.freeze(root, &catalog, &id).unwrap();
        assert!(
            book.freeze(root, &catalog, &id)
                .unwrap_err()
                .contains("already")
        );
        assert!(draft.toggle(root, &id, &b.id).is_err());
        let one = book.snapshot(&id, 1).unwrap().clone();
        assert_eq!(one.parts[0].sha256, first.id());
        assert_eq!(one.parts[1].sha256, second.id());
        let ap = a.path(root);
        let old = first.path(&ap);
        let (state, _) = states[&a.id]
            .stage(&ap, "Lantern v2.glb", &triangle(3.))
            .unwrap();
        assert!(
            book.freeze(root, &catalog, &id)
                .unwrap_err()
                .contains("pending candidate")
        );
        let state = state.accept(&ap).unwrap();
        let mid = state.current.as_ref().unwrap();
        let catalog = catalog.approve(root, &a.id, mid.id()).unwrap();
        let book = book.freeze(root, &catalog, &id).unwrap();
        assert_eq!(book.snapshot(&id, 2).unwrap().parts[0].sha256, mid.id());
        let (next, _) = state.stage(&ap, "Lantern v3.glb", &triangle(4.)).unwrap();
        let next = next.accept(&ap).unwrap();
        assert!(next.previous.as_ref().is_some_and(|p| p.id() == mid.id()));
        assert_eq!(next.archived()[0].id(), first.id());
        let archived_bytes = fs::read(&old).unwrap();
        fs::remove_file(&old).unwrap(); // The frozen set has its own independent bytes.
        let delivery = t.path().join("delivery");
        fs::create_dir(&delivery).unwrap();
        let folder = book.export(root, &id, 1, &delivery).unwrap();
        assert_eq!(
            fs::read(folder.join("01-stone-lantern.glb")).unwrap(),
            triangle(1.)
        );
        assert_eq!(
            fs::read(folder.join("02-ruined-arch.glb")).unwrap(),
            triangle(2.)
        );
        let folder = book.export(root, &id, 2, &delivery).unwrap();
        assert_eq!(
            fs::read(folder.join("01-stone-lantern.glb")).unwrap(),
            triangle(3.)
        );
        assert_eq!(book.snapshot(&id, 1).unwrap(), &one);
        assert!(book.export(root, &id, 1, root).is_err());
        assert!(lib.backup(&project, None).is_err()); // Do not publish an incomplete Review archive.
        fs::write(&old, archived_bytes).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&backup).unwrap();
        let book2 = Book::open(&restored.root).unwrap();
        assert_eq!(book, book2);
        let restored_pkg = book2.export(&restored.root, &id, 1, &delivery).unwrap();
        assert_eq!(
            fs::read(restored_pkg.join("01-stone-lantern.glb")).unwrap(),
            triangle(1.)
        );
        let frozen = one.parts[0].preview(root).unwrap();
        assert_eq!(*frozen.bytes, triangle(1.));

        let changed = root.join(one.parts[0].relative());
        let mut bytes = fs::read(&changed).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&changed, bytes).unwrap();
        let before = fs::read_dir(&delivery).unwrap().count();
        assert!(
            book.export(root, &id, 1, &delivery)
                .unwrap_err()
                .contains("checksum")
        );
        assert_eq!(fs::read_dir(&delivery).unwrap().count(), before);
        assert!(one.parts[0].preview(root).is_err());
        assert!(lib.backup(&project, None).is_err());
        fs::remove_file(&changed).unwrap();
        assert!(book.export(root, &id, 1, &delivery).is_err());
        assert_eq!(fs::read_dir(&delivery).unwrap().count(), before);
    }
}
