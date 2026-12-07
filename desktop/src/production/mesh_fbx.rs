//! The manual mesh-slot importer preserves the original and uses a checked GLB derivative.
use super::{groups::*, polish::polish_request, *};
use crate::viewer_inspect::same_object;
use serde_json::json;

const SCRIPT: &str = "mesh_fbx.py";
const LIMIT: u64 = 192 * 1024 * 1024;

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
    if !(40..=LIMIT).contains(&size) {
        return Err("The selected FBX file is empty or exceeds 192 MiB.".into());
    }
    if !bytes.starts_with(b"Kaydara FBX Binary  \x00\x1a\x00") {
        return Err("Select a binary FBX; ASCII FBX is not supported.".into());
    }
    Ok(())
}

pub(super) fn prepare_zip_mesh_fbx(slot: Slot, name: &str, bytes: Vec<u8>) -> R<PreparedMeshFbx> {
    check_header(&bytes, bytes.len() as u64)?;
    let temp = scratch()?;
    let work = temp.path().canonicalize().map_err(err)?;
    let input = work.join("source.fbx");
    let hash = digest(&bytes);
    // The logical ZIP name is a display label only. Blender only sees this
    // fixed private filename and never sees the archive or its other entries.
    fs::write(&input, &bytes).map_err(err)?;
    let size = bytes.len() as u64;
    prepare_snapshot(slot, name, &work, &input, hash, size, Some(bytes))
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
                || r.source.bytes > LIMIT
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
        let mut file = marked(path)?;
        let start = file.metadata().map_err(err)?;
        let size = start.len();
        if !(40..=LIMIT).contains(&size) {
            return Err("The selected FBX file is empty or exceeds 192 MiB.".into());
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
        let (len, hash) = crate::projects::stream(file, &mut snap, size)?;
        snap.sync_all().map_err(err)?;
        drop(snap);
        if len != size || !same_object(&start, &marked(path)?.metadata().map_err(err)?) {
            return Err("Selected FBX changed while it was being copied.".into());
        }
        if self
            .current_fbx_source(slot)
            .is_some_and(|a| a.sha256 == hash && a.original == name)
        {
            let _lock = self.guard(dir)?;
            self.check_mesh_source(dir, slot)?;
            check_artifact(dir, self.get(slot).ok_or("Missing saved mesh version.")?)?;
            return Ok(self.clone());
        }
        let prepared = prepare_snapshot(slot, name, &work, &input, hash, size, None)?;
        if !same_object(&start, &marked(path)?.metadata().map_err(err)?) {
            return Err("Selected FBX changed during conversion; select it again.".into());
        }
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
fn prepare_snapshot(
    slot: Slot,
    name: &str,
    work: &Path,
    input: &Path,
    hash: String,
    size: u64,
    original: Option<Vec<u8>>,
) -> R<PreparedMeshFbx> {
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
    let (mut model, bytes) = Route::prepare_ingest(
        slot,
        &output,
        generated,
        Some(size_generated),
        Some(output_hash),
    )?;
    if proof["triangles"] != model.triangles.ok_or("Missing derived GLB surface.")? {
        return Err("Derived GLB does not match verified FBX triangle counts.".into());
    }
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
    model.original = name.into();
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
