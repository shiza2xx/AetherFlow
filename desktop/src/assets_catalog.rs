//! Independent prop and modular-piece cards over the native GLB review store.
use crate::{characters::valid_digest, workspace::Review};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const INDEX: &str = "assets.json";
const MAX_INDEX: u64 = 512 * 1024;
const MAX_ENTRIES: usize = 200;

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
pub struct Asset {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    approved: Option<String>,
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub active: Option<String>,
    pub entries: Vec<Asset>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    catalog: Catalog,
}

pub type ReviewIndex = HashMap<String, Review>;

fn valid_id(id: &str) -> bool {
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
            || m.catalog.entries.iter().any(|a| {
                !valid_id(&a.id)
                    || !ids.insert(&a.id)
                    || a.name.trim().is_empty()
                    || a.name.chars().count() > 64
                    || a.name.chars().any(|c| c.is_control())
                    || a.approved.as_ref().is_some_and(|id| !valid_digest(id))
            })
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

    fn lock(&self, root: &Path) -> Result<File, String> {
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

    /// The caller validates the self-contained GLB before creating the card.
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
            approved: None,
        });
        next.write(root)?;
        let _ = dir.keep();
        Ok((next, review))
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
mod tests {
    use super::*;
    use crate::workspace::Slot;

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
