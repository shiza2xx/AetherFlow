//! Review and restore immutable models in active manual slots.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_restore: Option<RestoreIntent>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct RestoreIntent {
    key_sha256: String,
    from_revision: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct RejectRecord {
    slot: String,
    version: usize,
    sha256: String,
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
        let mut intents = BTreeSet::new();
        let mut commits = BTreeSet::new();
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
                || r.mcp_restore.as_ref().is_some_and(|intent| {
                    !valid_digest(&intent.key_sha256)
                        || intent.from_revision > self.revision
                        || intent.from_revision == u64::MAX
                        || !intents.insert(intent.key_sha256.as_str())
                        || !commits.insert(intent.from_revision)
                })
            {
                return Err(
                    "Saved mesh restoration is not bound to its exact earlier version.".into(),
                );
            }
        }
        Ok(())
    }
    pub(super) fn validate_mesh_rejections(&self) -> R<()> {
        let mut keys = BTreeSet::new();
        if self.mesh_rejections.len() > 28 {
            return Err("Invalid mesh rejection history.".into());
        }
        for r in &self.mesh_rejections {
            if !matches!(slot_for(&r.slot), Some(Slot::Mesh(..)))
                || !keys.insert((&r.slot, r.version))
                || !valid_digest(&r.sha256)
                || self
                    .items
                    .get(&r.slot)
                    .and_then(|v| v.get(r.version))
                    .is_none_or(|a| a.sha256 != r.sha256)
            {
                return Err("Saved mesh rejection is not bound to its exact version.".into());
            }
        }
        Ok(())
    }
    pub(crate) fn mesh_version_rejected(&self, slot: Slot, index: usize) -> bool {
        if !matches!(slot, Slot::Mesh(..)) || self.mesh_rejections.is_empty() {
            return false;
        }
        let key = slot.key();
        self.mesh_rejections
            .iter()
            .any(|r| r.version == index && r.slot == key)
    }
    pub(crate) fn rejected_mesh(&self, slot: Slot) -> Option<&Artifact> {
        if !matches!(slot, Slot::Mesh(..)) {
            return None;
        }
        let key = slot.key();
        let data = self.items.get(&key)?;
        if data.len() > self.floors.get(&key).copied().unwrap_or(0)
            && self.mesh_version_rejected(slot, data.len() - 1)
        {
            data.last()
        } else {
            None
        }
    }
    pub(crate) fn rejectable_mesh(&self, slot: Slot) -> Option<(usize, &Artifact)> {
        if !matches!(slot, Slot::Mesh(..)) || self.completed != slot.phase() {
            return None;
        }
        let len = self.items.get(&slot.key())?.len();
        // Rejecting the eighth item would leave no room to import or restore.
        (len < 8).then_some((len.checked_sub(1)?, self.get(slot)?))
    }
    pub(crate) fn mesh_history(&self, slot: Slot) -> impl Iterator<Item = (usize, &Artifact)> {
        let key = slot.key();
        let lower = self.floors.get(&key).copied().unwrap_or(0);
        let items = self
            .items
            .get(&key)
            .filter(|_| matches!(slot, Slot::Mesh(..)) && self.completed == slot.phase());
        let current = usize::from(self.get(slot).is_some());
        items.into_iter().flat_map(move |versions| {
            versions
                .iter()
                .enumerate()
                .take(versions.len().saturating_sub(current))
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
    let _locks = scoped.lock_for_commit(&route)?;
    append_mesh_restore(&scoped.folder, &route, history.slot, index, hash, None)
}

fn append_mesh_restore(
    folder: &Path,
    route: &Route,
    slot: Slot,
    index: usize,
    hash: &str,
    intent: Option<RestoreIntent>,
) -> R<Route> {
    route.check_stage(slot)?;
    if !valid_digest(hash) {
        return Err("Select an exact saved mesh version.".into());
    }
    let artifact = route
        .mesh_history(slot)
        .find_map(|(i, a)| (i == index && a.sha256 == hash).then_some(a))
        .ok_or("That mesh version is not available in this slot's active history.")?;
    let key = slot.key();
    let version = route.items.get(&key).ok_or("Missing active slot.")?.len();
    if version >= 8 || route.revision == u64::MAX {
        return Err(
            "This slot already has eight immutable revisions or reached its revision limit.".into(),
        );
    }
    let originals = route.mesh_originals(&key, index)?;
    if intent.is_some() {
        verify_scoped_package(folder, artifact, &originals)?;
    } else {
        verify(folder, artifact)?;
        originals.check(folder)?;
    }
    let mut next = route.clone();
    originals.at(version).attach(&mut next);
    next.items.get_mut(&key).unwrap().push(artifact.clone());
    next.mesh_restores.push(RestoreRecord {
        slot: key,
        version,
        restored_from: index,
        mcp_restore: intent,
    });
    if next
        .mesh_restores
        .last()
        .is_some_and(|r| r.mcp_restore.is_some())
    {
        next.save(folder)
            .map_err(|_| "Could not commit the restored mesh to this production slot.")?;
    } else {
        next.save(folder)?;
    }
    Ok(next)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct HistoryRequest {
    project_id: String,
    id: String,
    slot_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct RestoreRequest {
    project_id: String,
    id: String,
    slot_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    candidate_id: String,
    expected_sha256: String,
    idempotency_key: String,
}

fn mesh_slot(key: &str) -> R<Slot> {
    slot_for(key).filter(|s| matches!(s, Slot::Mesh(..)))
        .ok_or("Choose one exact manual mesh slot: mesh-head, mesh-body, segmented-head or segmented-body.".into())
}

fn native_candidate_id(slot: Slot, index: usize) -> String {
    format!("native-{}-v{}", slot.key(), index + 1)
}

fn parse_candidate_id(slot: Slot, s: &str) -> R<usize> {
    (0..8)
        .find(|n| native_candidate_id(slot, *n) == s)
        .ok_or("Choose an exact native candidateId from guided_candidates_list.".into())
}

fn safe_candidate(route: &Route, slot: Slot, i: usize, artifact: &Artifact) -> serde_json::Value {
    let key = slot.key();
    let rejected = route.mesh_version_rejected(slot, i);
    let len = route.items.get(&key).map_or(0, Vec::len);
    let current = !rejected && i + 1 == len;
    let restored_from = route
        .mesh_restores
        .iter()
        .find(|r| r.slot == key && r.version == i)
        .map(|r| native_candidate_id(slot, r.restored_from));
    serde_json::json!({
        "slotId":key,"slotKey":key,"candidateId":native_candidate_id(slot, i),
        "hash":artifact.sha256,"bytes":artifact.bytes,"triangles":artifact.triangles,
        "reviewStatus": if rejected {"rejected"} else if current {"pending"} else {"superseded"},
        "current":current,"restoredFrom":restored_from,
        "restorable":!current && len < 8 && route.revision < u64::MAX,
    })
}

pub(crate) fn list_guided_mesh_candidates(
    root: &Path,
    session: &str,
    req: HistoryRequest,
) -> R<serde_json::Value> {
    let slot = mesh_slot(&req.slot_id)?;
    let scope = Scope::new(
        root,
        session,
        &req.project_id,
        &req.id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )?;
    let route = scope.load()?;
    route.check_stage(slot)?;
    let key = slot.key();
    let lower = route.floors.get(&key).copied().unwrap_or(0);
    let candidates: Vec<_> = route
        .items
        .get(&key)
        .into_iter()
        .flatten()
        .enumerate()
        .skip(lower)
        .map(|(i, a)| safe_candidate(&route, slot, i, a))
        .collect();
    if scope.load()? != route {
        return Err("Production changed while reading candidate history.".into());
    }
    Ok(serde_json::json!({
        "projectId":session,"characterId":req.id,"slotId":key,
        "revision":route.revision,"completed":route.completed,
        "stage":STEPS[route.completed].0,"candidates":candidates,"byteVerification":"notChecked",
    }))
}

pub(crate) fn restore_guided_mesh_candidate(
    root: &Path,
    session: &str,
    req: RestoreRequest,
) -> R<serde_json::Value> {
    let slot = mesh_slot(&req.slot_id)?;
    let index = parse_candidate_id(slot, &req.candidate_id)?;
    if !valid_digest(&req.expected_sha256) {
        return Err("Supply the saved candidate SHA-256.".into());
    }
    if !(8..=200).contains(&req.idempotency_key.len())
        || req.idempotency_key.trim() != req.idempotency_key
        || req.idempotency_key.chars().any(char::is_control)
    {
        return Err("Candidate restore idempotency key is invalid.".into());
    }
    let mut scoped_key = b"AetherFlow mesh restore v1\0".to_vec();
    for field in [
        root.as_os_str().as_encoded_bytes(),
        session.as_bytes(),
        req.id.as_bytes(),
        req.idempotency_key.as_bytes(),
    ] {
        scoped_key.extend_from_slice(field);
        scoped_key.push(0);
    }
    let intent = RestoreIntent {
        key_sha256: digest(&scoped_key),
        from_revision: req.expected_revision,
    };
    let requested = Scope::new(
        root,
        session,
        &req.project_id,
        &req.id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )?;
    let saved = requested.load_snapshot()?;
    saved.check_stage(slot)?;
    let key = slot.key();
    let reply = |route: &Route, i: usize, artifact: &Artifact, replayed| {
        serde_json::json!({
            "projectId":session,"characterId":req.id,"slotId":key,
            "revision":route.revision,"completed":route.completed,
            "candidate":safe_candidate(route,slot,i,artifact),"replayed":replayed,
            "approvalChanged":false,"stageAdvanced":false,"byteVerification":"sha256Matched",
        })
    };
    if let Some(record) = saved.mesh_restores.iter().find(|r| {
        r.mcp_restore
            .as_ref()
            .is_some_and(|x| x.key_sha256 == intent.key_sha256)
    }) {
        let versions = saved.items.get(&key);
        let source = versions.and_then(|v| v.get(index));
        if record.slot != key
            || record.restored_from != index
            || record.mcp_restore.as_ref() != Some(&intent)
            || source.is_none_or(|a| a.sha256 != req.expected_sha256)
        {
            return Err("This idempotency key was already used for a different restore.".into());
        }
        let source = source.ok_or("Saved restore input is missing.")?;
        if req.expected_revision.checked_add(1) != Some(saved.revision)
            || versions.is_none_or(|v| record.version + 1 != v.len())
            || saved.get(slot) != Some(source)
        {
            return Err("This restore was already processed, but its result is no longer live. Read history again.".into());
        }
        let live = Scope::new(
            root,
            session,
            &req.project_id,
            &req.id,
            saved.revision,
            &req.expected_source_sha256s,
        )?;
        let _locks = live.lock_for_commit(&saved)?;
        verify_scoped_package(&live.folder, source, &saved.mesh_originals(&key, index)?)?;
        Ok(reply(&saved, record.version, source, true))
    } else {
        if saved.revision != req.expected_revision {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        let _locks = requested.lock_for_commit(&saved)?;
        let next = append_mesh_restore(
            &requested.folder,
            &saved,
            slot,
            index,
            &req.expected_sha256,
            Some(intent),
        )?;
        let i = next.items.get(&key).map_or(0, Vec::len).saturating_sub(1);
        let staged = next
            .get(slot)
            .ok_or("Pending restored version is missing.")?;
        Ok(reply(&next, i, staged, false))
    }
}

fn verify_scoped_package(dir: &Path, artifact: &Artifact, originals: &Originals) -> R<()> {
    verify(dir, artifact)
        .and_then(|_| originals.check(dir))
        .map_err(|_| "Saved mesh version or its original source package did not verify.".into())
}

/// Reject only the exact current candidate. A rejected slot remains empty
/// until the user imports or restores a candidate; never fall back silently.
pub(crate) fn reject_mesh_revision(
    root: &Path,
    active_project: &str,
    active_card: &str,
    refs: &[String],
    selected: &MeshHistory,
    index: usize,
    hash: &str,
) -> R<Route> {
    if active_card != selected.character {
        return Err("The selected character changed. Reopen this stage.".into());
    }
    let scoped = Scope::new(
        root,
        active_project,
        &selected.project,
        &selected.character,
        selected.revision,
        refs,
    )?;
    let route = scoped.load()?;
    route.check_stage(selected.slot)?;
    if route.revision == u64::MAX {
        return Err("Production reached its revision limit.".into());
    }
    let (version, artifact) = route
        .rejectable_mesh(selected.slot)
        .ok_or("Only the current mesh can be rejected, with room for a replacement version.")?;
    if version != index || !valid_digest(hash) || artifact.sha256 != hash {
        return Err("The selected mesh version changed. Reopen this stage.".into());
    }
    let key = selected.slot.key();
    let originals = route.mesh_originals(&key, index)?;
    let _locks = scoped.lock_for_commit(&route)?;
    verify(&scoped.folder, artifact)?;
    originals.check(&scoped.folder)?;
    let mut next = route.clone();
    next.mesh_rejections.push(RejectRecord {
        slot: key,
        version: index,
        sha256: hash.into(),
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
                restored_from: 0,
                mcp_restore: None,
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
    fn rejecting_exact_current_mesh_keeps_history_blocks_advance_and_allows_same_file() {
        let d = tempfile::tempdir().unwrap();
        let (lib, p, card, refs, r) = base(d.path());
        let dir = p.root.join("characters").join(&card);
        let head = Slot::Mesh(Part::Head, false);
        let body = Slot::Mesh(Part::Body, false);
        let r = import(&dir, d.path(), head, &r, "first.glb", 1);
        let r = import(&dir, d.path(), head, &r, "second.glb", 2);
        let r = import(&dir, d.path(), body, &r, "body.glb", 0);
        let a = r.get(head).unwrap().clone();
        let side = r.get(body).unwrap().clone();
        let menu = menu(&p, &card, head, &r);
        let reject = |m: &MeshHistory, idx, hash: &str| {
            reject_mesh_revision(&p.root, &p.info.id, &card, &refs, m, idx, hash)
        };
        let mut stale = menu.clone();
        stale.revision -= 1;
        assert!(reject(&stale, 1, &a.sha256).is_err());
        assert!(reject(&menu, 0, &r.items[&head.key()][0].sha256).is_err());
        assert!(reject(&menu, 1, &side.sha256).is_err());
        assert!(
            reject(
                &MeshHistory {
                    slot: Slot::Mesh(Part::Head, true),
                    ..menu.clone()
                },
                1,
                &a.sha256
            )
            .is_err()
        );

        let data = fs::read(a.path(&dir)).unwrap();
        fs::write(a.path(&dir), vec![0; data.len()]).unwrap();
        assert!(
            reject(&menu, 1, &a.sha256)
                .unwrap_err()
                .contains("checksum")
        );
        assert_eq!(Route::open(&dir).unwrap(), r);
        fs::write(a.path(&dir), data).unwrap();

        let inventory = Route::backup_paths(&dir).unwrap();
        let rejected = reject(&menu, 1, &a.sha256).unwrap();
        assert!(rejected.get(head).is_none());
        assert_eq!(rejected.rejected_mesh(head), Some(&a));
        assert_eq!(rejected.get(body), Some(&side));
        assert_eq!(rejected.items, r.items);
        assert_eq!(rejected.completed, 4);
        assert_eq!(rejected.revision, r.revision + 1);
        assert_eq!(inventory, Route::backup_paths(&dir).unwrap());
        assert_eq!(Route::open(&dir).unwrap(), rejected);
        assert!(
            rejected
                .advance(&dir, &refs)
                .unwrap_err()
                .contains("mesh-head was rejected")
        );
        assert_eq!(Route::open(&dir).unwrap(), rejected);
        assert_eq!(
            rejected
                .mesh_history(head)
                .map(|(i, _)| i)
                .collect::<Vec<_>>(),
            vec![1, 0]
        );
        assert!(reject(&menu, 1, &a.sha256).is_err());
        let backup = lib.backup(&p, None).unwrap();
        let restored_project = lib.restore(&backup).unwrap();
        assert_eq!(
            Route::open(&restored_project.root.join("characters").join(&card)).unwrap(),
            rejected
        );

        // Reimport of byte-identical input creates a new pending revision, not a no-op.
        let again = import(&dir, d.path(), head, &rejected, "second.glb", 2);
        assert_eq!(again.revision, rejected.revision + 1);
        assert_eq!(again.get(head), Some(&a));
        assert!(again.rejected_mesh(head).is_none());
        assert!(again.mesh_version_rejected(head, 1));
        let menu = MeshHistory {
            revision: again.revision,
            ..menu
        };
        let rejected = reject(&menu, 2, &a.sha256).unwrap();
        let menu = MeshHistory {
            revision: rejected.revision,
            ..menu
        };
        let next = restore(&p, &card, &refs, &menu, 2, &a.sha256).unwrap();
        assert_eq!(next.get(head), Some(&a));
        assert_eq!(next.completed, 4);
        assert_eq!(next.mesh_restores[0].restored_from, 2);
        assert!(!next.mesh_version_rejected(head, 3));
    }

    #[test]
    fn reject_preserves_a_viable_replacement_at_the_revision_limit() {
        let d = tempfile::tempdir().unwrap();
        let (_lib, p, card, refs, mut r) = base(d.path());
        let dir = p.root.join("characters").join(&card);
        let slot = Slot::Mesh(Part::Head, false);
        for i in 0..8 {
            r = import(
                &dir,
                d.path(),
                slot,
                &r,
                &format!("mesh-{i}.glb"),
                if i % 2 == 0 { 1 } else { 2 },
            );
        }
        let active = r.get(slot).unwrap();
        assert!(r.rejectable_mesh(slot).is_none());
        assert!(
            reject_mesh_revision(
                &p.root,
                &p.info.id,
                &card,
                &refs,
                &menu(&p, &card, slot, &r),
                7,
                &active.sha256
            )
            .is_err()
        );
        assert_eq!(Route::open(&dir).unwrap(), r);
    }

    #[test]
    #[ignore = "Requires the actual Atelier package and an imported manual-slot project"]
    fn real_mesh_reject_preserves_gltf_originals_and_identical_reimport() {
        let project_path = PathBuf::from(std::env::var_os("AETHERFLOW_QA_REJECT_PROJECT").unwrap());
        let source = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MESH_GLTF").unwrap());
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
        let backup = project.backup(tmp.path()).unwrap();
        let restored = lib.restore(&backup).unwrap();
        let dir = card.path(&restored.root);
        let route = Route::open(&dir).unwrap();
        let slot = Slot::Mesh(Part::Body, true);
        let asset = route.get(slot).unwrap();
        let prior = route.mesh_originals(&slot.key(), 2).unwrap();
        let Originals::Gltf(pkg) = &prior else {
            panic!("expected saved glTF")
        };
        let history = menu(&restored, &card.id, slot, &route);
        let original = &pkg.originals[0];
        let raw = fs::read(original.path(&dir)).unwrap();
        fs::write(original.path(&dir), vec![0; raw.len()]).unwrap();
        let reject = || {
            reject_mesh_revision(
                &restored.root,
                &restored.info.id,
                &card.id,
                &refs,
                &history,
                2,
                &asset.sha256,
            )
        };
        assert!(reject().unwrap_err().contains("checksum"));
        assert_eq!(Route::open(&dir).unwrap(), route);
        fs::write(original.path(&dir), raw).unwrap();
        let rejected = reject().unwrap();
        assert_eq!(rejected.completed, 6);
        assert!(rejected.get(slot).is_none());
        let same = rejected.ingest_mesh_gltf(&dir, slot, &source).unwrap();
        assert_eq!(same.get(slot), Some(asset));
        assert_eq!(same.revision, rejected.revision + 1);
        assert!(same.mesh_originals(&slot.key(), 3).unwrap() == prior.at(3));
        assert_eq!(Route::open(&card.path(&project.root)).unwrap().revision, 24);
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
