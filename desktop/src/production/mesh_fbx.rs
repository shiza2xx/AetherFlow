//! The manual mesh-slot importer preserves the original and uses a checked GLB derivative.
use super::{groups::*, polish::polish_request, *};
use crate::viewer_inspect::same_object;
use serde_json::json;

const SCRIPT: &str = "mesh_fbx.py";
pub(crate) const STATIC_FBX_BYTES: u64 = 192 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct FbxInput {
    pub(super) slot: String,
    pub(super) version: usize,
    model_sha256: String,
    pub(super) source: Artifact,
}

pub(super) struct PreparedMeshFbx {
    model: Artifact,
    bytes: std::sync::Arc<Vec<u8>>,
    source: Artifact,
    original: Vec<u8>,
}

fn scratch() -> R<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("aetherflow-mesh-fbx-")
        .tempdir()
        .map_err(err)
}

fn check_header(bytes: &[u8], size: u64) -> R<()> {
    if !(40..=STATIC_FBX_BYTES).contains(&size) {
        return Err("The selected FBX file is empty or exceeds 192 MiB.".into());
    }
    if !bytes.starts_with(b"Kaydara FBX Binary  \x00\x1a\x00") {
        return Err("Select a binary FBX; ASCII FBX is not supported.".into());
    }
    Ok(())
}

pub(crate) struct FbxSourceSnapshot {
    _scratch: tempfile::TempDir,
    work: PathBuf,
    path: PathBuf,
    stamp: fs::Metadata,
    pub original: Artifact,
}
fn open_selected_fbx(path: &Path) -> R<File> {
    let dir = crate::projects::directory(path.parent().ok_or("Missing FBX directory.")?)?;
    let name = path.file_name().ok_or("Missing FBX filename.")?;
    crate::projects::open_regular_member(&dir, Path::new(name))
        .map_err(|_| "Select a regular local FBX file, not a link.".into())
}
impl FbxSourceSnapshot {
    pub fn from_path(path: &Path, budget: u64) -> R<Self> {
        if !path.is_absolute()
            || !path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("fbx"))
        {
            return Err("Select an absolute path to a local binary FBX.".into());
        }
        let file = open_selected_fbx(path)?;
        Self::from_file(file, path, budget, None)
    }

    pub(crate) fn from_inbox(root: &Path, member: &Path, budget: u64, expected: &str) -> R<Self> {
        let file = crate::projects::open_regular_member(root, member)?;
        Self::from_file(file, &root.join(member), budget, Some(expected))
    }

    fn from_file(mut file: File, path: &Path, budget: u64, expected: Option<&str>) -> R<Self> {
        let stamp = file.metadata().map_err(err)?;
        let size = stamp.len();
        if !(40..=STATIC_FBX_BYTES).contains(&size) {
            return Err("The selected FBX file is empty or exceeds 192 MiB.".into());
        }
        if size > budget {
            return Err("The combined imported and derived asset files exceed 1 GiB.".into());
        }
        let name = path
            .file_name()
            .and_then(|x| x.to_str())
            .filter(|x| !x.is_empty() && x.len() <= 160 && !x.chars().any(char::is_control))
            .ok_or("Unsupported FBX file name.")?;
        let temp = scratch()?;
        let work = temp.path().canonicalize().map_err(err)?;
        let input = work.join("source.fbx");
        let mut snap = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&input)
            .map_err(err)?;
        let mut magic = [0; 23];
        file.read_exact(&mut magic).map_err(err)?;
        check_header(&magic, size)?;
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(0)).map_err(err)?;
        let (_, hash) = crate::projects::stream(file, &mut snap, size)?;
        if expected.is_some_and(|sha| sha != hash) {
            return Err("Inbox FBX SHA-256 does not match.".into());
        }
        snap.sync_all().map_err(err)?;
        drop(snap);
        let result = Self {
            _scratch: temp,
            work,
            path: path.into(),
            stamp,
            original: Artifact {
                extension: "fbx".into(),
                original: name.into(),
                sha256: hash,
                bytes: size,
                triangles: None,
            },
        };
        result.check_source()?;
        Ok(result)
    }
    pub fn check_source(&self) -> R<()> {
        if !same_object(
            &self.stamp,
            &open_selected_fbx(&self.path)?.metadata().map_err(err)?,
        ) {
            return Err("Selected FBX changed; select it again.".into());
        }
        Ok(())
    }
    pub(super) fn prepare_mesh(&self) -> R<PreparedMeshFbx> {
        prepare_snapshot(&self.original.original, &self.work, &self.work.join("source.fbx"),
            self.original.sha256.clone(), self.original.bytes, None)
    }

    pub fn scene(&self) -> R<glb::Scene> {
        let (mut scene, _) = convert_snapshot(
            &self.work,
            &self.work.join("source.fbx"),
            &self.original.sha256,
        )?;
        self.check_source()?;
        scene.name = self.original.original.clone();
        Ok(scene)
    }
    pub fn copy_original(&self, destination: &Path) -> R<()> {
        let mut output=OpenOptions::new().write(true).create_new(true).open(destination).map_err(err)?;
        self.write_original(&mut output)
    }
    pub(crate) fn write_original(&self, output:&mut File) -> R<()> {
        let source=self.work.join("source.fbx");
        if crate::projects::stream(marked(&source)?, &mut *output, self.original.bytes)?
            != (self.original.bytes, self.original.sha256.clone())
        {
            return Err("Selected FBX snapshot bytes changed before saving.".into());
        }
        output.sync_all().map_err(err)
    }
}
pub(super) fn asset_zip_fbx_scene(name: &str, bytes: &[u8], sha: &str) -> R<glb::Scene> {
    check_header(bytes, bytes.len() as u64)?;
    let temp = scratch()?;
    let work = temp.path().canonicalize().map_err(err)?;
    let input = work.join("source.fbx");
    fs::write(&input, bytes).map_err(err)?;
    let (mut scene, _) = convert_snapshot(&work, &input, sha)?;
    scene.name = name.into();
    Ok(scene)
}

pub(super) fn prepare_zip_mesh_fbx(name: &str, bytes: Vec<u8>) -> R<PreparedMeshFbx> {
    check_header(&bytes, bytes.len() as u64)?;
    let temp = scratch()?;
    let work = temp.path().canonicalize().map_err(err)?;
    let input = work.join("source.fbx");
    let hash = digest(&bytes);
    // The logical ZIP name is a display label only. Blender only sees this
    // fixed private filename and never sees the archive or its other entries.
    fs::write(&input, &bytes).map_err(err)?;
    let size = bytes.len() as u64;
    prepare_snapshot(name, &work, &input, hash, size, Some(bytes))
}

impl Route {
    pub(super) fn validate_fbx_inputs(&self) -> R<()> {
        let mut keys = std::collections::BTreeSet::new();
        if self.fbx_inputs.len() > 32 {
            return Err("Invalid FBX input history.".into());
        }
        for r in &self.fbx_inputs {
            let item = self.items.get(&r.slot).and_then(|v| v.get(r.version));
            if !matches!(slot_for(&r.slot), Some(Slot::Mesh(..)))
                || !keys.insert((&r.slot, r.version))
                || !artifact_shape(&r.source, "fbx")
                || r.source.bytes > STATIC_FBX_BYTES
                || item
                    .is_none_or(|a| a.sha256 != r.model_sha256 || a.original != r.source.original)
            {
                return Err("FBX input is not bound to its mesh version.".into());
            }
        }
        Ok(())
    }

    fn current_fbx_source(&self, slot: Slot) -> Option<&Artifact> {
        let key = slot.key();
        self.get(slot)?;
        let version = self.items.get(&key)?.len().checked_sub(1)?;
        self.fbx_inputs
            .iter()
            .find(|r| r.slot == key && r.version == version)
            .map(|r| &r.source)
    }

    pub(super) fn check_mesh_source(&self, dir: &Path, slot: Slot) -> R<()> {
        if let Some(raw) = self.current_fbx_source(slot) {
            check_artifact(dir, raw)?;
        }
        Ok(())
    }

    pub fn ingest_mesh_fbx(&self, dir: &Path, slot: Slot, path: &Path) -> R<Self> {
        if !matches!(slot, Slot::Mesh(..))
            || !path.is_absolute()
            || !path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("fbx"))
        {
            return Err("Select an FBX for a head or body mesh slot.".into());
        }
        self.check_stage(slot)?;
        let snap = FbxSourceSnapshot::from_path(path, STATIC_FBX_BYTES)?;
        let raw = &snap.original;
        if self.current_fbx_source(slot).is_some_and(|a| a == raw) {
            let _lock = self.guard(dir)?;
            snap.check_source()?;
            self.check_mesh_source(dir, slot)?;
            check_artifact(dir, self.get(slot).ok_or("Missing saved mesh version.")?)?;
            return Ok(self.clone());
        }
        let prepared = prepare_snapshot(
            &raw.original,
            &snap.work,
            &snap.work.join("source.fbx"),
            raw.sha256.clone(),
            raw.bytes,
            None,
        )?;
        snap.check_source()?;
        let _lock = self.guard(dir)?;
        self.publish_prepared_fbx(dir, slot, prepared)
    }

    // Only called under the saved route guard (and the character binding for ZIP).
    pub(super) fn publish_prepared_fbx(
        &self,
        dir: &Path,
        slot: Slot,
        prepared: PreparedMeshFbx,
    ) -> R<Self> {
        self.check_stage(slot)?;
        let PreparedMeshFbx {
            model,
            bytes,
            source: raw,
            original,
        } = prepared;
        if self.current_fbx_source(slot).is_some_and(|a| a == &raw) {
            self.check_mesh_source(dir, slot)?;
            check_artifact(dir, self.get(slot).ok_or("Missing saved mesh version.")?)?;
            return Ok(self.clone());
        }
        let mut next = self.clone();
        let versions = next.items.entry(slot.key()).or_default();
        if versions.len() >= 8 || next.revision == u64::MAX {
            return Err("This slot has reached its immutable revision limit.".into());
        }
        next.fbx_inputs.push(FbxInput {
            slot: slot.key(),
            version: versions.len(),
            model_sha256: model.sha256.clone(),
            source: raw.clone(),
        });
        versions.push(model.clone());
        next.validate()?;
        store_bytes(dir, &raw, &original)?;
        store_bytes(dir, &model, &bytes)?;
        next.save(dir)?;
        Ok(next)
    }
}
impl Route {
    // Mixed receive is a single Route publication. Do not publish either
    // model until both records and the original FBX binding are validated.
    pub(super) fn publish_mixed_mesh_pair(
        &self,
        dir: &Path,
        fbx_slot: Slot,
        fbx: &PreparedMeshFbx,
        glb_slot: Slot,
        glb: &Artifact,
        glb_bytes: &[u8],
    ) -> R<Self> {
        let Slot::Mesh(fbx_part, segmented) = fbx_slot else {
            return Err("The FBX must target an exact mesh slot.".into());
        };
        let other = if fbx_part == Part::Head { Part::Body } else { Part::Head };
        if glb_slot != Slot::Mesh(other, segmented) {
            return Err("The GLB must target the other mesh slot in the same stage.".into());
        }
        super::mesh_pair_return::check_empty_for(self, segmented)?;
        if fbx.model.bytes.checked_add(glb.bytes).is_none_or(|total| total > MAX_MODEL) {
            return Err("The prepared GLB pair exceeds the 384 MiB storage budget.".into());
        }
        let mut next = self.clone();
        let fbx_versions = next.items.entry(fbx_slot.key()).or_default();
        next.fbx_inputs.push(FbxInput {
            slot: fbx_slot.key(),
            version: fbx_versions.len(),
            model_sha256: fbx.model.sha256.clone(),
            source: fbx.source.clone(),
        });
        fbx_versions.push(fbx.model.clone());
        next.items.entry(glb_slot.key()).or_default().push(glb.clone());
        next.validate()?;
        store_bytes(dir, &fbx.source, &fbx.original)?;
        store_bytes(dir, &fbx.model, &fbx.bytes)?;
        store_bytes(dir, glb, glb_bytes)?;
        next.save(dir)?;
        Ok(next)
    }
}

impl Route {
    pub(super) fn publish_fbx_mesh_pair(
        &self, dir: &Path, segmented: bool, head: &PreparedMeshFbx, body: &PreparedMeshFbx,
    ) -> R<Self> {
        super::mesh_pair_return::check_empty_for(self, segmented)?;
        if head.model.bytes.checked_add(body.model.bytes).is_none_or(|total| total > MAX_MODEL) {
            return Err("The prepared GLB pair exceeds the 384 MiB storage budget.".into());
        }
        let mut next = self.clone();
        for (part, staged) in [(Part::Head, head), (Part::Body, body)] {
            let slot = Slot::Mesh(part, segmented);
            let versions = next.items.entry(slot.key()).or_default();
            next.fbx_inputs.push(FbxInput {
                slot: slot.key(), version: versions.len(), model_sha256: staged.model.sha256.clone(),
                source: staged.source.clone(),
            });
            versions.push(staged.model.clone());
        }
        next.validate()?;
        for staged in [head, body] {
            store_bytes(dir, &staged.source, &staged.original)?;
            store_bytes(dir, &staged.model, &staged.bytes)?;
        }
        next.save(dir)?;
        Ok(next)
    }
}

impl PreparedMeshFbx {
    pub(super) fn derived_len(&self) -> u64 { self.model.bytes }

    pub(super) fn index_for_empty_pair(&self, route: &mut Route, slot: Slot) {
        let versions=route.items.entry(slot.key()).or_default();
        route.fbx_inputs.push(FbxInput {
            slot:slot.key(),version:versions.len(),model_sha256:self.model.sha256.clone(),
            source:self.source.clone(),
        });
        versions.push(self.model.clone());
    }

    pub(super) fn write_pair_members(&self,dir:&Path) -> R<()> {
        store_bytes(dir,&self.source,&self.original)?;
        store_bytes(dir,&self.model,&self.bytes)?;
        Ok(())
    }
}

fn convert_snapshot(work: &Path, input: &Path, hash: &str) -> R<(glb::Scene, String)> {
    blender_version(work)?;
    fs::write(work.join(SCRIPT), include_str!("mesh_fbx.py")).map_err(err)?;
    fs::write(work.join("fbx.py"), include_str!("../workbench/fbx.py")).map_err(err)?;
    let output = work.join("model.glb");
    let proof = polish_request(
        work,
        SCRIPT,
        "import-mesh-fbx",
        &json!({"input":input,"output":output,"inputHash":hash}),
    )?;
    let output_hash = text(&proof, "outputHash")?;
    if proof["reopened"] != true
        || !valid_digest(output_hash)
        || proof["parts"]
            .as_object()
            .is_none_or(|rows| rows.is_empty() || rows.len() > 256 || proof["meshes"] != rows.len())
    {
        return Err("Blender did not verify the reconstructed mesh parts.".into());
    }
    let generated = marked(&output)?;
    let size_generated = generated.metadata().map_err(err)?.len();
    let scene = glb::load_sized_verified_stream(output, generated, size_generated, output_hash)?;
    if proof["triangles"] != scene.triangles {
        return Err("Derived GLB does not match verified FBX triangle counts.".into());
    }
    Ok((scene, output_hash.into()))
}
fn prepare_snapshot(
    name: &str,
    work: &Path,
    input: &Path,
    hash: String,
    size: u64,
    original: Option<Vec<u8>>,
) -> R<PreparedMeshFbx> {
    let (scene, sha256) = convert_snapshot(work, input, &hash)?;
    let model = Artifact {
        original: name.into(),
        sha256,
        extension: "glb".into(),
        bytes: scene.bytes.len() as u64,
        triangles: Some(scene.triangles),
    };
    let bytes = scene.bytes;
    let raw = Artifact {
        extension: "fbx".into(),
        original: name.into(),
        sha256: hash,
        bytes: size,
        triangles: None,
    };
    let original = if let Some(original) = original {
        original
    } else {
        let mut original = Vec::new();
        if crate::projects::stream(marked(input)?, &mut original, size)?
            != (size, raw.sha256.clone())
        {
            return Err("Selected FBX snapshot bytes changed before saving.".into());
        }
        original
    };
    Ok(PreparedMeshFbx {
        model,
        bytes,
        source: raw,
        original,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn route(root: &Path, phase: usize) -> Route {
        let mut r = Route {
            completed: phase,
            source: vec!["a".repeat(64)],
            ..Route::default()
        };
        // Prior-stage records are opaque to this test: the selected FBX and
        // its reconstructed GLB are the only models decoded by the importer.
        for previous in [1, 4].into_iter().filter(|previous| *previous < phase) {
            for slot in slots(previous) {
                let bytes = slot.key().into_bytes();
                let a = Artifact {
                    sha256: digest(&bytes),
                    original: slot.key(),
                    extension: if slot.model() { "glb" } else { "png" }.into(),
                    bytes: bytes.len() as u64,
                    triangles: slot.model().then_some(1),
                };
                store_bytes(root, &a, &bytes).unwrap();
                r.items.insert(slot.key(), vec![a]);
            }
        }
        r.save(root).unwrap();
        r
    }

    #[test]
    fn rejects_wrong_stage_and_ascii_without_publishing_a_slot() {
        let d = tempfile::tempdir().unwrap();
        let r = route(d.path(), 4);
        let source = d.path().join("ascii.fbx");
        fs::write(
            &source,
            b"; FBX 7.4.0 project file in text format unsupported",
        )
        .unwrap();
        let saved = fs::read(d.path().join(INDEX)).unwrap();
        let count = fs::read_dir(d.path().join(FILES)).unwrap().count();
        assert!(
            r.ingest_mesh_fbx(d.path(), Slot::Mesh(Part::Body, true), &source)
                .unwrap_err()
                .contains("active")
        );
        assert!(
            r.ingest_mesh_fbx(d.path(), Slot::Mesh(Part::Head, false), &source)
                .unwrap_err()
                .contains("ASCII")
        );
        assert_eq!(fs::read(d.path().join(INDEX)).unwrap(), saved);
        assert_eq!(fs::read_dir(d.path().join(FILES)).unwrap().count(), count);
    }

    #[test]
    #[ignore = "requires Blender 5.3 and a pair of disposable static FBX fixtures"]
    fn real_mesh_fbx_keeps_source_parts_slot_backup_and_approval() {
        let dir = PathBuf::from(std::env::var_os("AETHERFLOW_QA_MESH_FBX").unwrap());
        for (part, segmented, filename, n) in [
            (Part::Head, false, "r16-head-static.fbx", 34861),
            (Part::Body, true, "r16-body-static.fbx", 40903),
        ] {
            let d = tempfile::tempdir().unwrap();
            let slot = Slot::Mesh(part, segmented);
            let opposite = Slot::Mesh(
                if part == Part::Head {
                    Part::Body
                } else {
                    Part::Head
                },
                segmented,
            );
            let r = route(d.path(), slot.phase());
            let count = fs::read_dir(d.path().join(FILES)).unwrap().count();
            let failed = r
                .ingest_mesh_fbx(d.path(), slot, &dir.join("external.fbx"))
                .unwrap_err();
            assert!(failed.contains("external"), "{failed}");
            assert_eq!(Route::open(d.path()).unwrap(), r);
            assert_eq!(fs::read_dir(d.path().join(FILES)).unwrap().count(), count);
            let source = dir.join(filename);
            let next = r.ingest_mesh_fbx(d.path(), slot, &source).unwrap();
            let expected = next.current_fbx_source(slot).unwrap();
            assert!(expected.matches(&fs::read(&source).unwrap()));
            assert!(expected.matches(&fs::read(expected.path(d.path())).unwrap()));
            assert!(
                Route::backup_paths(d.path())
                    .unwrap()
                    .contains(&expected.path(d.path()))
            );
            assert_eq!(next.get(slot).unwrap().triangles, Some(n));
            assert_eq!(next.get(slot).unwrap().original, filename);
            assert_eq!(next.revision, r.revision + 1);
            assert_eq!(next.completed, r.completed);
            assert!(next.get(opposite).is_none());
            assert_eq!(next, Route::open(d.path()).unwrap());
            assert_eq!(next, next.ingest_mesh_fbx(d.path(), slot, &source).unwrap());
            assert!(
                r.ingest_mesh_fbx(d.path(), slot, &source)
                    .unwrap_err()
                    .contains("Reload")
            );
            fs::write(expected.path(d.path()), b"damaged").unwrap();
            assert!(Route::backup_paths(d.path()).is_err());
            assert!(next.ingest_mesh_fbx(d.path(), slot, &source).is_err());
        }
    }
}
