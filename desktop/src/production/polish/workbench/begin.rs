//! A durable, scoped checkpoint and editable copy; never submits a candidate.
use super::*;
use crate::production::rig::RigMcpScope;
use std::collections::{BTreeMap, BTreeSet};

const OPERATIONS: &str = "workbench-corrections";
const CHECKPOINT: &str = "checkpoint.blend";
const OPERATION: &str = "operation.json";
const MAX_OPERATIONS: usize = 12;
const MAX_PREVIEW_JSON: usize = 16 * 1024 * 1024;
const MAX_RECEIPT: u64 = 128 * 1024;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Recipe {
    format: u8,
    binding: Binding,
    preview: String,
    purpose: String,
    note: String,
    targets: Vec<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Operation {
    operation_id: String,
    recipe: Recipe,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BeginCharacterCorrection {
    project_id: String,
    id: String,
    expected_revision: u64,
    artifact_id: String,
    expected_source_hash: String,
    purpose: String,
    note: String,
    target_objects: Vec<String>,
}

fn targets(names: &[String]) -> R<Vec<String>> {
    if !(1..=128).contains(&names.len()) {
        return Err("Declare between 1 and 128 exact mesh target objects.".into());
    }
    let mut exact = BTreeSet::new();
    for name in names {
        if !label(name, 255) || name.trim() != name || !exact.insert(name.clone()) {
            return Err("Declare unique, non-empty exact mesh target names.".into());
        }
    }
    Ok(exact.into_iter().collect())
}

#[derive(Default)]
struct PreviewPrefix(Vec<u8>);

impl Write for PreviewPrefix {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let keep = ((MAX_PREVIEW_JSON + 20) - self.0.len()).min(bytes.len());
        self.0.extend_from_slice(&bytes[..keep]);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn header_word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Only look at names on mesh nodes within the verified preview scene, without
/// decoding texture pixels. Submit must verify them against the saved BLEND too.
fn preview_objects(mut file: impl Read, artifact_len: u64) -> R<BTreeMap<String, usize>> {
    let mut header = [0u8; 20];
    file.read_exact(&mut header)
        .map_err(|_| "Missing Workbench GLB header.")?;
    let len = header_word(&header, 12) as usize;
    if &header[..4] != b"glTF"
        || header_word(&header, 4) != 2
        || u64::from(header_word(&header, 8)) != artifact_len
        || &header[16..20] != b"JSON"
        || !(1..=MAX_PREVIEW_JSON).contains(&len)
        || len as u64 + 20 > artifact_len
    {
        return Err("Workbench preview has an invalid or oversized GLB scene index.".into());
    }
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)
        .map_err(|_| "Truncated Workbench preview scene index.")?;
    let doc: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid Workbench preview scene index.")?;
    let nodes = rows(&doc, "nodes")?;
    let meshes = rows(&doc, "meshes")?;
    let index = |v: &Value| -> R<usize> {
        v.as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("Invalid Workbench preview node index.".to_owned())
    };
    let scene = if doc["scene"].is_null() {
        0
    } else {
        index(&doc["scene"])?
    };
    let roots = rows(&doc, "scenes")?
        .get(scene)
        .ok_or("Missing Workbench preview scene.")?;
    let mut visit = rows(roots, "nodes")?
        .iter()
        .map(index)
        .collect::<R<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    let mut names = BTreeMap::new();
    while let Some(i) = visit.pop() {
        if !seen.insert(i) {
            continue;
        }
        let node = nodes.get(i).ok_or("Invalid Workbench preview node.")?;
        if node.get("mesh").is_some() {
            let mesh = meshes
                .get(index(&node["mesh"])?)
                .ok_or("Invalid Workbench preview mesh.")?;
            if let Some(name) = node["name"].as_str().filter(|n| label(n, 255))
                && !rows(mesh, "primitives")?.is_empty()
            {
                *names.entry(name.to_owned()).or_default() += 1;
            }
        }
        if let Some(children) = node.get("children") {
            visit.extend(
                children
                    .as_array()
                    .ok_or("Invalid Workbench preview children.")?
                    .iter()
                    .map(index)
                    .collect::<R<Vec<_>>>()?,
            );
        }
    }
    Ok(names)
}

fn managed(root: &Path, path: &Path) -> R<File> {
    crate::projects::open_regular_member(root, path)
        .map_err(|_| "Cannot open an exact managed Workbench operation file.".into())
}

fn verify_operation(
    root: &Path,
    relative: &Path,
    operation: &Operation,
    model: &Artifact,
) -> R<bool> {
    let size = |f: &File| f.metadata().map(|m| m.len()).map_err(err);
    let file = managed(root, &relative.join(OPERATION))?;
    if size(&file)? > MAX_RECEIPT {
        return Err("Saved Workbench operation receipt is too large.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECEIPT + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    let parsed: Operation =
        serde_json::from_slice(&bytes).map_err(|_| "Malformed Workbench operation receipt.")?;
    if &parsed != operation {
        return Err("Saved Workbench operation no longer matches the exact request.".into());
    }
    let stored = managed(root, &relative.join(CHECKPOINT))?;
    if size(&stored)? != model.bytes
        || crate::projects::stream(stored, io::sink(), model.bytes)?.1 != model.sha256
    {
        return Err("Workbench checkpoint no longer matches its original model.".into());
    }
    let work = managed(root, &relative.join(COPY))?;
    let n = size(&work)?;
    if n == 0 || n > MAX_MODEL {
        return Err("Saved editable Workbench copy is empty or too large.".into());
    }
    Ok(n != model.bytes
        || crate::projects::stream(work, io::sink(), model.bytes)?.1 != model.sha256)
}

fn operation_result(operation: &Operation, relative: &Path, reused: bool, edited: bool) -> Value {
    let recipe = &operation.recipe;
    let pin = &recipe.binding;
    // Forward-slash paths are relative to the MCP project's known root on both platforms.
    let directory = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    json!({
        "operationId":operation.operation_id,"status":"editing","purpose":"textures",
        "projectId":pin.project,"characterId":pin.character,"sourceId":pin.source,
        "sourceHash":pin.source,"workflowRevision":pin.revision,"targetObjects":recipe.targets,
        "targetEvidence":"verifiedPreviewMeshNames",
        "checkpoint":{"relativePath":format!("{directory}/{CHECKPOINT}"),"sha256":pin.source},
        "workingCopy":{"relativePath":format!("{directory}/{COPY}"),"edited":edited},
        "idempotent":reused,"submitted":false,"reviewApproved":false,
    })
}

pub(crate) fn begin_character_correction(
    root: &Path,
    project_id: &str,
    req: BeginCharacterCorrection,
) -> R<Value> {
    let BeginCharacterCorrection {
        project_id: requested,
        id,
        expected_revision,
        artifact_id,
        expected_source_hash,
        purpose,
        note,
        target_objects,
    } = req;
    if requested != project_id {
        return Err("The requested project does not match this session.".into());
    }
    if purpose != "textures" {
        return Err("This native Workbench operation currently supports textures only.".into());
    }
    if !valid_digest(&expected_source_hash) || expected_source_hash != artifact_id {
        return Err("Expected source hash must match the exact Workbench artifact ID.".into());
    }
    let note = note.trim();
    if note.is_empty()
        || note.chars().count() > 4000
        || note
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("Write a correction note between 1 and 4000 characters.".into());
    }
    let targets = targets(&target_objects)?;
    let scope = RigMcpScope::new(root, project_id, &id, expected_revision)?;
    let (references, route) = scope.load()?;
    if route.pending_character_correction().is_some() {
        return Err(
            "Review the pending Workbench correction in the app before starting another.".into(),
        );
    }
    let context =
        character_workbench_context(root, project_id, &id, expected_revision, &artifact_id)?;
    let (model, preview) = route
        .texture_base()
        .ok_or("Missing approved Workbench source.")?;
    if model.sha256 != artifact_id || context["source"]["previewSha256"] != preview.sha256 {
        return Err("Workbench source changed before preparing the copy.".into());
    }
    // Names come from the same byte stream whose complete checksum was verified.
    let mut prefix = PreviewPrefix::default();
    let preview_stamp = scope.verify(preview, &mut prefix, "Workbench target preview")?;
    let names = preview_objects(prefix.0.as_slice(), preview.bytes)?;
    if targets.iter().any(|name| names.get(name) != Some(&1)) {
        return Err(
            "Each Workbench target must name one unambiguous mesh object in the verified preview."
                .into(),
        );
    }
    let relative_card = Path::new("characters").join(&id);
    let dir = root.join(&relative_card);
    let lock = route.guard(&dir)?;
    scope.recheck(&references, &route, &[])?;
    let pin = route.workbench_binding(&dir)?;
    let recipe = Recipe {
        format: 1,
        binding: pin,
        preview: preview.sha256.clone(),
        purpose,
        note: note.to_owned(),
        targets,
    };
    let operation = Operation {
        operation_id: digest(&serde_json::to_vec(&recipe).map_err(err)?),
        recipe,
    };
    let parent = relative_card.join(OPERATIONS);
    let relative = parent.join(&operation.operation_id);
    let target = root.join(&relative);
    let storage = owned_dir(&root.join(&parent), true)?;
    let result = if crate::projects::checked(root, &relative)
        .map_err(|_| "Unsafe saved Workbench operation folder.")?
        .is_some()
    {
        let edited = verify_operation(root, &relative, &operation, model)?;
        let model_stamp = scope.verify(model, io::sink(), "Workbench source BLEND")?;
        scope.recheck(
            &references,
            &route,
            &[(preview, preview_stamp), (model, model_stamp)],
        )?;
        operation_result(&operation, &relative, true, edited)
    } else {
        if fs::read_dir(&storage)
            .map_err(err)?
            .take(MAX_OPERATIONS)
            .count()
            >= MAX_OPERATIONS
        {
            return Err("This character's Workbench already has 12 saved corrections.".into());
        }
        let draft = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&storage)
            .map_err(err)?;
        let file = |name: &str| -> R<File> {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(draft.path().join(name))
                .map_err(err)
        };
        let mut checkpoint = file(CHECKPOINT)?;
        let model_stamp = scope.verify(model, &mut checkpoint, "Workbench source BLEND")?;
        checkpoint.sync_all().map_err(err)?;
        drop(checkpoint);
        copy_checked(
            &draft.path().join(CHECKPOINT),
            &draft.path().join(COPY),
            model,
        )?;
        write_json(&draft.path().join(OPERATION), &json!(operation))?;
        sync_dir(draft.path());
        scope.recheck(
            &references,
            &route,
            &[(preview, preview_stamp), (model, model_stamp)],
        )?;
        owned_dir(&storage, false)?;
        fs::rename(draft.path(), target).map_err(err)?;
        sync_dir(&storage);
        operation_result(&operation, &relative, false, false)
    };
    drop(lock);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_target_names_are_mesh_only_scene_scoped_and_ambiguity_is_visible() {
        let doc = serde_json::to_vec(&json!({
            "scene":1, "scenes":[{"nodes":[4]},{"nodes":[0,2,3]}],
            "nodes":[{"children":[1],"name":"Armature"},{"name":"Hair","mesh":0},
                     {"name":"Doubled","mesh":0},{"name":"Doubled","mesh":1},
                     {"name":"Other Scene","mesh":1}],
            "meshes":[{"primitives":[{}]},{"primitives":[{}]}],
        }))
        .unwrap();
        let len = 20 + doc.len();
        let mut glb = b"glTF".to_vec();
        for word in [2, len as u32, doc.len() as u32] {
            glb.extend(word.to_le_bytes());
        }
        glb.extend(b"JSON");
        glb.extend(doc);
        let names = preview_objects(glb.as_slice(), len as u64).unwrap();
        assert_eq!(
            names,
            BTreeMap::from([("Doubled".into(), 2), ("Hair".into(), 1)])
        );
        assert!(preview_objects(glb.as_slice(), len as u64 + 1).is_err());
    }
}
