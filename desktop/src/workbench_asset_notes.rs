//! Pixel coordinates in the original embedded image. The index is local to
//! one native project; only explicit project backup/restore copies it.
use crate::{
    assets_catalog, characters, glb, projects,
    workbench::ManagedMap,
    workbench_asset::Opened,
    workbench_map_notes::{Edit, ImagePoint},
    workbench_marks::text_shape,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const INDEX: &str = "workbench-asset-texture-notes.json";
const LOCK: &str = ".workbench-asset-texture-notes.lock";
const MAX_NOTES: usize = 512;
const MAX_PER_MAP: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Key {
    asset: String,
    glb: String,
    map: ManagedMap,
}

impl Key {
    fn new(open: &Opened, map: &ManagedMap) -> Self {
        Self {
            asset: open.request.asset.clone(),
            glb: open.request.digest.clone(),
            map: map.clone(),
        }
    }

    fn path(&self) -> PathBuf {
        Path::new("assets")
            .join(&self.asset)
            .join("objects")
            .join(format!("{}.glb", self.glb))
    }

    fn valid(&self) -> bool {
        assets_catalog::valid_id(&self.asset)
            && characters::valid_digest(&self.glb)
            && self.map.bounded(&self.glb)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub id: u64,
    key: Key,
    x: u32,
    y: u32,
    pub text: String,
}

impl Note {
    pub fn point(&self) -> ImagePoint {
        ImagePoint {
            u: (self.x as f32 + 0.5) / self.key.map.request.width as f32,
            v: (self.y as f32 + 0.5) / self.key.map.request.height as f32,
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Index {
    revision: u64,
    notes: Vec<Note>,
}

impl Index {
    fn load(root: &Path) -> Result<Self, String> {
        if projects::checked(root, Path::new(INDEX))?.is_none() {
            return Ok(Self::default());
        }
        let index: Self = projects::read_json(&root.join(INDEX))?;
        let mut counts = HashMap::new();
        if index.notes.len() > MAX_NOTES
            || index.notes.windows(2).any(|p| p[0].id >= p[1].id)
            || index.notes.iter().any(|n| {
                let count = counts.entry(&n.key).or_insert(0);
                *count += 1;
                *count > MAX_PER_MAP
                    || n.id == 0
                    || n.id > index.revision
                    || !n.key.valid()
                    || n.x >= n.key.map.request.width
                    || n.y >= n.key.map.request.height
                    || !text_shape(&n.text)
            })
        {
            return Err("Invalid asset texture notes; nothing was overwritten.".into());
        }
        Ok(index)
    }
}

/// A live book cannot be reused in a different project, even with identical
/// asset IDs and GLB bytes. Its disk index has no absolute paths or old root ID.
pub struct Book {
    root: PathBuf,
    project: String,
    index: Index,
}

impl Book {
    pub fn load(open: &Opened) -> Result<Self, String> {
        open.recheck()?;
        let index = Index::load(&open.request.root)?;
        open.recheck()?;
        Ok(Self {
            root: open.request.root.clone(),
            project: open.project_id().into(),
            index,
        })
    }

    pub fn matching<'a>(
        &'a self,
        open: &Opened,
        map: &ManagedMap,
    ) -> impl Iterator<Item = &'a Note> {
        let key = Key::new(open, map);
        let same_project = self.root == open.request.root && self.project == open.project_id();
        self.index
            .notes
            .iter()
            .filter(move |n| same_project && n.key == key)
    }

    pub fn write(&self, open: &Opened, map: &ManagedMap, edit: Edit) -> Result<Self, String> {
        if self.root != open.request.root || self.project != open.project_id() {
            return Err("This texture note book belongs to another project.".into());
        }
        let key = Key::new(open, map);
        if !key.valid() {
            return Err("Invalid asset texture identity.".into());
        }
        map.verify_encoded(open.encoded())?;
        open.with_note_target(|| {
            let _lock = projects::lease(&self.root, LOCK)?;
            let mut index = Index::load(&self.root)?;
            if index != self.index {
                return Err(
                    "Texture notes changed in another window. Reopen this map before editing."
                        .into(),
                );
            }
            index.revision = index
                .revision
                .checked_add(1)
                .ok_or("Texture notes revision limit reached.")?;
            match edit {
                Edit::Add(p, text) => {
                    let text = text.trim();
                    if !p.valid() || !text_shape(text) {
                        return Err(
                            "Enter a short, single-line note (up to 240 characters).".into()
                        );
                    }
                    if index.notes.len() >= MAX_NOTES
                        || self.matching(open, map).count() >= MAX_PER_MAP
                    {
                        return Err("Texture note limit reached for this project or map.".into());
                    }
                    index.notes.push(Note {
                        id: index.revision,
                        x: (f64::from(p.u) * f64::from(map.request.width)).floor() as u32,
                        y: (f64::from(p.v) * f64::from(map.request.height)).floor() as u32,
                        key,
                        text: text.into(),
                    });
                }
                Edit::Remove(id) => {
                    let i = index
                        .notes
                        .iter()
                        .position(|n| n.key == key && n.id == id)
                        .ok_or("This note is not attached to the displayed texture.")?;
                    index.notes.remove(i);
                }
            }
            open.recheck()?;
            projects::write_json(&self.root, INDEX, &index, false)?;
            Ok(Self {
                root: self.root.clone(),
                project: self.project.clone(),
                index,
            })
        })
    }
}

/// Retain exact referenced bytes even after a Candidate is rejected or an old
/// review revision drops out of history. Never rebind notes to a newer file.
pub(crate) fn backup_files(root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let index = Index::load(root)?;
    if index.notes.is_empty() {
        return Ok(Vec::new());
    }
    let catalog = assets_catalog::Catalog::open(root)?;
    let mut files = BTreeMap::<_, Vec<&Key>>::new();
    let mut seen = HashSet::new();
    for note in &index.notes {
        let key = &note.key;
        if catalog.get(&key.asset).is_none() {
            return Err("Texture note refers to a missing asset card.".into());
        }
        if seen.insert(key) {
            files.entry(key.path()).or_default().push(key);
        }
    }
    files
        .into_iter()
        .map(|(path, keys)| {
            let file = projects::open_regular_member(root, &path)?;
            let len = file.metadata().map_err(|e| e.to_string())?.len();
            if len == 0 || len > glb::MAX_FILE {
                return Err("Invalid marked asset GLB size.".into());
            }
            let mut data = Vec::new();
            file.take(len + 1)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            let hash = &keys[0].glb;
            if data.len() as u64 != len || format!("{:x}", Sha256::digest(&data)) != *hash {
                return Err("Marked asset GLB checksum mismatch.".into());
            }
            for key in keys {
                key.map.verify_encoded(&data)?;
            }
            Ok((path, hash.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind},
        workbench::{MapRole, managed_maps},
        workbench_asset::Request,
        workspace::{Review, Slot},
    };
    use std::{fs, sync::Barrier};

    #[test]
    #[ignore = "requires a textured lantern GLB with distinct Base Color and Normal maps"]
    fn real_managed_texture_notes_are_exact_portable_and_compare_and_swap() {
        let bytes = fs::read(std::env::var_os("AETHERFLOW_QA_ASSET_MAP_GLB").unwrap()).unwrap();
        let mut glb = gltf::binary::Glb::from_slice(&bytes).unwrap();
        let mut doc: serde_json::Value = serde_json::from_slice(&glb.json).unwrap();
        doc["asset"]["generator"] = "Second textured revision".into();
        glb.json = serde_json::to_vec(&doc).unwrap().into();
        let baseline = glb.to_vec().unwrap();
        assert_ne!(bytes, baseline);

        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Asset texture notes").unwrap();
        let root = &project.root;
        let (catalog, previous) = Catalog::default()
            .add(root, "Same.glb", Kind::Prop, &baseline)
            .unwrap();
        let card = catalog.entries[0].id.clone();
        let folder = catalog.entries[0].path(root);
        let (staged, _) = previous.stage(&folder, "Same.glb", &bytes).unwrap();
        let (catalog, decoy) = catalog.add(root, "Same.glb", Kind::Prop, &bytes).unwrap();
        let first = Request {
            root: root.clone(),
            asset: card.clone(),
            slot: Slot::Candidate,
            digest: staged.candidate.as_ref().unwrap().id().into(),
        };
        let open = |r: &Request| r.clone().open().unwrap().0;
        let a = open(&first);
        let other_req = Request {
            asset: catalog.entries[1].id.clone(),
            slot: Slot::Current,
            ..first.clone()
        };
        let other = open(&other_req);
        assert_eq!(decoy.current.as_ref().unwrap().id(), a.request.digest);
        let current_req = Request {
            slot: Slot::Current,
            digest: previous.current.as_ref().unwrap().id().into(),
            ..first.clone()
        };
        let current = open(&current_req);
        let maps = managed_maps(&a).unwrap();
        let normal = maps
            .iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        let base = maps
            .iter()
            .find(|m| {
                m.material_index == normal.material_index && m.request.channel == MapRole::BaseColor
            })
            .unwrap();
        let current_normal = managed_maps(&current)
            .unwrap()
            .into_iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        assert_eq!(
            normal.request.payload_sha256,
            current_normal.request.payload_sha256
        );

        let p = ImagePoint { u: 0.3, v: 0.5 };
        let add = |t: &str| Edit::Add(p, t.into());
        let before = Book::load(&a).unwrap();
        let ready = Barrier::new(2);
        let wins = std::thread::scope(|s| {
            let competing = || {
                ready.wait();
                before
                    .write(&a, normal, add("Normal seam"))
                    .inspect_err(|e| eprintln!("Competing write: {e}"))
            };
            let x = s.spawn(competing);
            let y = s.spawn(competing);
            [x.join().unwrap().is_ok(), y.join().unwrap().is_ok()]
        });
        assert_ne!(wins[0], wins[1], "exactly one writer may publish");
        let book = Book::load(&a).unwrap();
        let n = book.matching(&a, normal).next().unwrap();
        assert_eq!((n.x, n.y), (1, 2));
        let crop = normal.crop(&a, n.point()).unwrap();
        assert_eq!((crop.bounds.anchor_x, crop.bounds.anchor_y), (1, 2));
        let id = n.id;
        let book = book
            .write(&a, base, add("Base stain"))
            .unwrap()
            .write(&current, &current_normal, add("Previous revision"))
            .unwrap();
        assert_eq!(book.matching(&other, normal).count(), 0);
        assert_eq!(book.matching(&a, normal).count(), 1);
        assert_eq!(book.matching(&a, base).count(), 1);
        assert_eq!(book.matching(&current, &current_normal).count(), 1);
        assert!(book.write(&a, base, Edit::Remove(id)).is_err());

        let mut forged = normal.clone();
        forged.request.payload_sha256 = "f".repeat(64);
        assert!(book.write(&a, &forged, add("Invalid image")).is_err());
        let before = fs::read(root.join(INDEX)).unwrap();
        let live_glb = staged.candidate.as_ref().unwrap().path(&folder);
        let mut damaged = bytes.clone();
        damaged[20] ^= 1;
        fs::write(&live_glb, damaged).unwrap();
        assert!(book.write(&a, normal, add("Stale after tamper")).is_err());
        assert!(lib.backup(&project, None).is_err());
        fs::write(&live_glb, &bytes).unwrap();
        let a = open(&first);
        staged.accept(&folder).unwrap();
        assert!(
            book.write(&a, normal, add("Candidate no longer live"))
                .is_err()
        );
        let req = Request {
            slot: Slot::Current,
            ..first
        };
        let a = open(&req);
        // Same immutable revision has the same notes once explicitly reopened.
        assert_eq!(
            Book::load(&a)
                .unwrap()
                .matching(&a, normal)
                .next()
                .unwrap()
                .id,
            id
        );
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
        assert!(!root.join(crate::workbench_map_notes::INDEX).exists());

        let snap = lib.backup(&project, None).unwrap();
        let portable = temp.path().join("moved-snapshot");
        fs::rename(snap, &portable).unwrap();
        let restored = lib.restore(&portable).unwrap();
        let copied = open(&Request {
            root: restored.root.clone(),
            ..req.clone()
        });
        assert_eq!(book.matching(&copied, normal).count(), 0);
        assert!(book.write(&copied, normal, Edit::Remove(id)).is_err());
        let copy = Book::load(&copied).unwrap();
        assert_eq!(
            copy.matching(&copied, normal).next().unwrap().point(),
            ImagePoint { u: 0.375, v: 0.625 }
        );
        let saved = copy.write(&copied, normal, Edit::Remove(id)).unwrap();
        assert_eq!(saved.matching(&copied, normal).count(), 0);
        assert_eq!(
            saved.matching(&copied, base).next().unwrap().text,
            "Base stain"
        );
        assert_eq!(Book::load(&a).unwrap().matching(&a, normal).count(), 1);

        // A syntactically valid but unrelated image binding must not produce a backup.
        let mut index = Index::load(root).unwrap();
        index.notes[0].key.map = forged;
        projects::write_json(root, INDEX, &index, false).unwrap();
        assert!(lib.backup(&project, None).is_err());
        fs::write(root.join(INDEX), &before).unwrap();

        // Dropped accepted/candidate slot is not rebound. Its source is still
        // backed up with the exact reference if the user later opens it again.
        let r = Review::open(&folder).unwrap().restore(&folder).unwrap();
        let live = Request {
            slot: Slot::Current,
            ..current_req
        };
        let live = open(&live);
        assert_eq!(r.current.as_ref().unwrap().id(), live.request.digest);
        assert_eq!(
            Book::load(&live)
                .unwrap()
                .matching(&live, &current_normal)
                .count(),
            1
        );
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
    }
}
