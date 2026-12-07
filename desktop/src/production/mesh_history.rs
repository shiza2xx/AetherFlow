//! Restore an immutable former model in the same active manual slot.
use super::{
    mesh_fbx::FbxInput, mesh_gltf::GltfInput, mesh_obj::ObjInput, staged_return::Scope, *,
};
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub(crate) struct MeshHistory {
    pub project: String,
    pub character: String,
    pub revision: u64,
    pub slot: Slot,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreRecord {
    slot: String,
    version: usize,
    restored_from: usize,
}

#[derive(Clone, PartialEq, Eq)]
enum Originals {
    None,
    Fbx(FbxInput),
    Obj(ObjInput),
    Gltf(GltfInput),
}
impl Originals {
    fn at(mut self, index: usize) -> Self {
        match &mut self {
            Self::None => (),
            Self::Fbx(r) => r.version = index,
            Self::Obj(r) => r.version = index,
            Self::Gltf(r) => r.version = index,
        }
        self
    }
    fn check(&self, dir: &Path) -> R<()> {
        match self {
            Self::None => Ok(()),
            Self::Fbx(r) => verify(dir, &r.source),
            Self::Obj(r) => r.originals.iter().try_for_each(|a| verify(dir, a)),
            Self::Gltf(r) => r.originals.iter().try_for_each(|a| verify(dir, a)),
        }
    }
    fn attach(self, route: &mut Route) {
        match self {
            Self::None => (),
            Self::Fbx(r) => route.fbx_inputs.push(r),
            Self::Obj(r) => route.obj_inputs.push(r),
            Self::Gltf(r) => route.gltf_inputs.push(r),
        }
    }
}
fn verify(dir: &Path, file: &Artifact) -> R<()> {
    let member = file.path(dir);
    let rel = member.strip_prefix(dir).map_err(err)?;
    let handle = crate::projects::open_regular_member(dir, rel)
        .map_err(|_| format!("Saved version file is missing or unsafe: {}", file.original))?;
    if handle.metadata().map_err(err)?.len() != file.bytes {
        return Err(format!(
            "Saved version file size changed: {}",
            file.original
        ));
    }
    let (_, hash) = crate::projects::stream(handle, io::sink(), file.bytes)?;
    if hash != file.sha256 {
        return Err(format!(
            "Saved version checksum mismatch: {}",
            file.original
        ));
    }
    Ok(())
}
impl Route {
    fn mesh_originals(&self, key: &str, index: usize) -> R<Originals> {
        let fbx = self
            .fbx_inputs
            .iter()
            .find(|r| r.slot == key && r.version == index);
        let obj = self
            .obj_inputs
            .iter()
            .find(|r| r.slot == key && r.version == index);
        let gltf = self
            .gltf_inputs
            .iter()
            .find(|r| r.slot == key && r.version == index);
        match (fbx, obj, gltf) {
            (None, None, None) => Ok(Originals::None),
            (Some(r), None, None) => Ok(Originals::Fbx(r.clone())),
            (None, Some(r), None) => Ok(Originals::Obj(r.clone())),
            (None, None, Some(r)) => Ok(Originals::Gltf(r.clone())),
            _ => Err("Saved mesh version has ambiguous original files.".into()),
        }
    }
    pub(super) fn validate_mesh_restores(&self) -> R<()> {
        let mut keys = BTreeSet::new();
        if self.mesh_restores.len() > 28 {
            return Err("Invalid mesh restore history.".into());
        }
        for r in &self.mesh_restores {
            let history = self.items.get(&r.slot).ok_or("Missing restored slot.")?;
            if !matches!(slot_for(&r.slot), Some(Slot::Mesh(..)))
                || !keys.insert((&r.slot, r.version))
                || r.restored_from >= r.version
                || r.version >= history.len()
                || history[r.version] != history[r.restored_from]
                || self.mesh_originals(&r.slot, r.restored_from)?.at(r.version)
                    != self.mesh_originals(&r.slot, r.version)?
            {
                return Err(
                    "Saved mesh restoration is not bound to its exact earlier version.".into(),
                );
            }
        }
        Ok(())
    }
    pub(crate) fn mesh_history(&self, slot: Slot) -> impl Iterator<Item = (usize, &Artifact)> {
        let key = slot.key();
        let lower = self.floors.get(&key).copied().unwrap_or(0);
        let items = self
            .items
            .get(&key)
            .filter(|_| matches!(slot, Slot::Mesh(..)) && self.completed == slot.phase());
        items.into_iter().flat_map(move |versions| {
            versions
                .iter()
                .enumerate()
                .take(versions.len().saturating_sub(1))
                .skip(lower)
                .rev()
        })
    }
}

/// The saved project/card/revision and original slot are checked again under
/// the same catalog/route lock order as the other exact local imports.
pub(crate) fn restore_mesh_revision(
    root: &Path,
    active_project: &str,
    active_card: &str,
    refs: &[String],
    history: &MeshHistory,
    index: usize,
    hash: &str,
) -> R<Route> {
    if active_card != history.character {
        return Err("The selected character changed. Reopen version history.".into());
    }
    let scoped = Scope::new(
        root,
        active_project,
        &history.project,
        &history.character,
        history.revision,
        refs,
    )?;
    let route = scoped.load()?;
    route.check_stage(history.slot)?;
    if !valid_digest(hash) {
        return Err("Select an exact saved mesh version.".into());
    }
    let artifact = route
        .mesh_history(history.slot)
        .find_map(|(i, a)| (i == index && a.sha256 == hash).then_some(a))
        .ok_or("That mesh version is not available in this slot's active history.")?;
    let key = history.slot.key();
    let version = route.items.get(&key).ok_or("Missing active slot.")?.len();
    if version >= 8 || route.revision == u64::MAX {
        return Err(
            "This slot already has eight immutable revisions or reached its revision limit.".into(),
        );
    }
    let originals = route.mesh_originals(&key, index)?;
    let _locks = scoped.lock_for_commit(&route)?;
    verify(&scoped.folder, artifact)?;
    originals.check(&scoped.folder)?;
    let mut next = route.clone();
    originals.at(version).attach(&mut next);
    next.items.get_mut(&key).unwrap().push(artifact.clone());
    next.mesh_restores.push(RestoreRecord {
        slot: key,
        version,
        restored_from: index,
    });
    next.save(&scoped.folder)?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        characters::Catalog,
        projects::{Library, Project},
    };

    fn base(directory: &Path) -> (Library, Project, String, Vec<String>, Route) {
        let lib = Library::at(directory.join("app"));
        let project = lib.create("Mesh versions").unwrap();
        let cat = Catalog::default()
            .create(&project.root, "First card")
            .unwrap();
        let card = cat.selected().unwrap().id.clone();
        let art = directory.join("art.png");
        image::save_buffer(&art, &vec![64; 16 * 16 * 3], 16, 16, image::ColorType::Rgb8).unwrap();
        let cat = cat.import_reference(&project.root, &card, &art).unwrap();
        let refs = cat
            .get(&card)
            .unwrap()
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect::<Vec<_>>();
        let mut r = Route {
            completed: 4,
            source: refs.clone(),
            ..Route::default()
        };
        let dir = cat.get(&card).unwrap().path(&project.root);
        for slot in slots(1) {
            let bytes = slot.key().into_bytes();
            let a = Artifact {
                sha256: digest(&bytes),
                original: slot.key(),
                extension: "png".into(),
                bytes: bytes.len() as u64,
                triangles: None,
            };
            store_bytes(&dir, &a, &bytes).unwrap();
            r.items.insert(slot.key(), vec![a]);
        }
        r.save(&dir).unwrap();
        (lib, project, card, refs, r)
    }

    fn import(
        dir: &Path,
        outside: &Path,
        slot: Slot,
        route: &Route,
        label: &str,
        variant: u8,
    ) -> Route {
        let path = outside.join(label);
        fs::write(&path, crate::glb::test_triangle(variant)).unwrap();
        route.ingest(dir, slot, &path).unwrap()
    }
    fn menu(project: &Project, card: &str, slot: Slot, route: &Route) -> MeshHistory {
        MeshHistory {
            project: project.info.id.clone(),
            character: card.into(),
            revision: route.revision,
            slot,
        }
    }
    fn restore(
        project: &Project,
        card: &str,
        refs: &[String],
        menu: &MeshHistory,
        idx: usize,
        hash: &str,
    ) -> R<Route> {
        restore_mesh_revision(&project.root, &project.info.id, card, refs, menu, idx, hash)
    }

    #[test]
    fn history_enforces_scope_revision_lineage_and_tamper_then_restores_without_new_blobs() {
        let d = tempfile::tempdir().unwrap();
        let (lib, p, card, refs, r) = base(d.path());
        let dir = p.root.join("characters").join(&card);
        let head = Slot::Mesh(Part::Head, false);
        let body = Slot::Mesh(Part::Body, false);
        let r = import(&dir, d.path(), head, &r, "first.glb", 1);
        let a = r.get(head).unwrap().clone();
        let r = import(&dir, d.path(), head, &r, "second.glb", 2);
        let r = import(&dir, d.path(), body, &r, "body.glb", 0);
        let input_set = Route::backup_paths(&dir).unwrap();
        let history = menu(&p, &card, head, &r);
        assert_eq!(
            r.mesh_history(head)
                .map(|(i, a)| (i, a.original.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "first.glb")]
        );
        assert!(restore(&p, &card, &refs, &history, 0, &"b".repeat(64)).is_err());
        assert!(restore(&p, &card, &refs, &history, 1, &r.get(head).unwrap().sha256).is_err());
        let mut stale = history.clone();
        stale.revision -= 1;
        assert!(restore(&p, &card, &refs, &stale, 0, &a.sha256).is_err());
        assert!(restore(&p, &card, &["f".repeat(64)], &history, 0, &a.sha256).is_err());
        let wrong = menu(&p, &card, body, &r);
        assert!(restore(&p, &card, &refs, &wrong, 0, &a.sha256).is_err());
        let decoy = lib.create("Second project").unwrap();
        assert!(restore(&decoy, &card, &refs, &history, 0, &a.sha256).is_err());
        let other = Catalog::open(&p.root)
            .unwrap()
            .create(&p.root, "Other card")
            .unwrap();
        let o = other.selected().unwrap().id.clone();
        assert_ne!(card, o);
        assert!(restore(&p, &o, &refs, &history, 0, &a.sha256).is_err());

        let original = fs::read(a.path(&dir)).unwrap();
        fs::write(a.path(&dir), vec![0; original.len()]).unwrap();
        assert!(
            restore(&p, &card, &refs, &history, 0, &a.sha256)
                .unwrap_err()
                .contains("checksum")
        );
        assert_eq!(Route::open(&dir).unwrap(), r);
        fs::write(a.path(&dir), original).unwrap();
        let restored = restore(&p, &card, &refs, &history, 0, &a.sha256).unwrap();
        assert_eq!(restored.revision, r.revision + 1);
        assert_eq!(restored.completed, r.completed);
        assert_eq!(restored.get(body), r.get(body));
        assert_eq!(restored.get(head), Some(&a));
        assert_eq!(restored.items[&head.key()][..2], r.items[&head.key()]);
        assert_eq!(
            restored.mesh_restores,
            vec![RestoreRecord {
                slot: head.key(),
                version: 2,
                restored_from: 0
            }]
        );
        assert_eq!(Route::backup_paths(&dir).unwrap(), input_set);
        assert_eq!(Route::open(&dir).unwrap(), restored);
        assert!(restore(&p, &card, &refs, &history, 0, &a.sha256).is_err());

        // Reopening an earlier phase invalidates downstream versions for picking.
        let mut invalidated = restored.clone();
        invalidated.floors.insert(head.key(), 3);
        invalidated.save(&dir).unwrap();
        let invalidated = import(&dir, d.path(), head, &invalidated, "after-reopen.glb", 1);
        let newest = menu(&p, &card, head, &invalidated);
        assert!(invalidated.mesh_history(head).next().is_none());
        assert!(restore(&p, &card, &refs, &newest, 0, &a.sha256).is_err());
        assert_eq!(Route::open(&dir).unwrap(), invalidated);
    }

    #[test]
    #[ignore = "Requires real glTF project fixture with an imported Atelier package"]
    fn real_mesh_history_restores_exact_package_and_provenance_after_backup() {
        let project_path =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_HISTORY_PROJECT").unwrap());
        let project = Project::open(&project_path).unwrap();
        let card = Catalog::open(&project.root)
            .unwrap()
            .get("character-AABBCC")
            .unwrap()
            .clone();
        let refs = card
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect::<Vec<_>>();
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::at(tmp.path().join("app"));
        let archive = project.backup(tmp.path()).unwrap();
        let restored_project = lib.restore(&archive).unwrap();
        let dir = card.path(&restored_project.root);
        let route = Route::open(&dir).unwrap();
        let slot = Slot::Mesh(Part::Body, true);
        let orig = route.get(slot).unwrap().clone();
        let first = route.mesh_originals(&slot.key(), 0).unwrap();
        let Originals::Gltf(pkg) = &first else {
            panic!("missing real fixture glTF provenance")
        };
        assert_eq!(pkg.originals.len(), 17);
        let route = import(&dir, tmp.path(), slot, &route, "different.glb", 2);
        let history = menu(&restored_project, &card.id, slot, &route);
        let src = &pkg.originals[0];
        let contents = fs::read(src.path(&dir)).unwrap();
        fs::write(src.path(&dir), vec![0; contents.len()]).unwrap();
        assert!(
            restore(
                &restored_project,
                &card.id,
                &refs,
                &history,
                0,
                &orig.sha256
            )
            .is_err()
        );
        assert_eq!(Route::open(&dir).unwrap(), route);
        fs::write(src.path(&dir), contents).unwrap();
        let next = restore(
            &restored_project,
            &card.id,
            &refs,
            &history,
            0,
            &orig.sha256,
        )
        .unwrap();
        assert_eq!(next.completed, 6);
        assert_eq!(next.get(slot), Some(&orig));
        assert_eq!(
            next.mesh_originals(&slot.key(), 2).unwrap() == first.at(2),
            true
        );
        assert!(next.get(Slot::Mesh(Part::Head, true)).is_none());
        let archive = restored_project.backup(tmp.path()).unwrap();
        let restored = lib.restore(&archive).unwrap();
        assert_eq!(Route::open(&card.path(&restored.root)).unwrap(), next);
        assert_ne!(restored.info.id, restored_project.info.id);
        assert_eq!(Route::open(&card.path(&project.root)).unwrap().revision, 22);
    }
}
