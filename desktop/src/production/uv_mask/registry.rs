use super::*;
use crate::production::manual_view_prompts::CheckedCopyDirectory;

const PREFIX: &str = "uv-mask-";
const MASK: &str = "mask.png";
const RECEIPT: &str = "receipt.json";
const MAX_RESULTS: usize = 24;
const MAX_CHILDREN: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Receipt {
    format: u8,
    character_id: String,
    route_revision: u64,
    png_bytes: u64,
    proof: UvMaskProof,
}

fn read_member(root: &Path, path: &Path, max: u64) -> R<(Vec<u8>, String)> {
    let source = projects::open_regular_member(root, path)?;
    let len = source.metadata().map_err(err)?.len();
    if len == 0 || len > max {
        return Err("The saved UV mask package exceeds the expected file size.".into());
    }
    let mut bytes = vec![];
    let (_, sha) = projects::stream(source, &mut bytes, len)?;
    Ok((bytes, sha))
}

pub(crate) fn allowed_mask_payload(card: &str, package: &str, file: &str) -> bool {
    crate::characters::valid_id(card)
        && package.strip_prefix(PREFIX).is_some_and(valid_digest)
        && matches!(file, MASK | RECEIPT)
}

fn relative(card: &str) -> PathBuf {
    Path::new("characters").join(card)
}

fn children(root: &Path, card: &str) -> R<Vec<String>> {
    let member = relative(card);
    if !projects::checked(root, &member)?.is_some_and(|m| m.is_dir()) {
        return Err("The exact UV mask character folder is missing.".into());
    }
    let mut output = Vec::new();
    for (i, entry) in fs::read_dir(root.join(member)).map_err(err)?.enumerate() {
        if i >= MAX_CHILDREN {
            return Err("Too many character workspace files to check saved UV masks.".into());
        }
        let entry = entry.map_err(err)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(PREFIX) {
            continue;
        }
        if !allowed_mask_payload(card, name, RECEIPT) || output.len() >= MAX_RESULTS {
            return Err("Invalid or oversized UV mask history.".into());
        }
        output.push(name.to_owned());
    }
    Ok(output)
}

fn validate_contents(
    root: &Path,
    card: &str,
    name: &str,
    route: &Route,
) -> R<(Receipt, [(PathBuf, String); 2])> {
    if !allowed_mask_payload(card, name, RECEIPT) {
        return Err("Use an exact saved UV mask.".into());
    }
    let folder = relative(card).join(name);
    let png_path = folder.join(MASK);
    let receipt_path = folder.join(RECEIPT);
    let (meta, receipt_sha) = read_member(root, &receipt_path, 4 * 1024 * 1024)?;
    let receipt: Receipt = serde_json::from_slice(&meta).map_err(err)?;
    if name.strip_prefix(PREFIX) != Some(receipt_sha.as_str())
        || receipt.format != 1
        || receipt.character_id != card
        || receipt.route_revision > route.revision
        || !route
            .rig_artifacts()
            .chain(route.polish_artifacts())
            .any(|a| a.extension == "blend" && a.sha256 == receipt.proof.input_hash)
    {
        return Err("The UV mask receipt does not match the saved character and source.".into());
    }
    let (png, png_sha) = read_member(root, &png_path, MAX_PNG)?;
    if png.len() as u64 != receipt.png_bytes || png_sha != receipt.proof.output_hash {
        return Err("The saved UV mask failed its checksum.".into());
    }
    let proof = &receipt.proof;
    proof.validate(
        &UvMaskRequest {
            project_id: String::new(),
            character_id: card.into(),
            expected_revision: receipt.route_revision,
            expected_blend_sha256: proof.input_hash.clone(),
            object: proof.object.clone(),
            uv_layer: proof.uv_layer.clone(),
            material_name: proof.material_name.clone(),
            face_indices: proof.face_indices.clone(),
            width: proof.width,
            height: proof.height,
        },
        &png,
    )?;
    Ok((receipt, [(receipt_path, receipt_sha), (png_path, png_sha)]))
}

pub(crate) fn backup_uv_masks(root: &Path, card: &str, route: &Route) -> R<Vec<(PathBuf, String)>> {
    // A cold legacy portable snapshot can omit an otherwise empty Character
    // folder. With no directory there are no sidecars, not a damaged mask.
    if projects::checked(root, &relative(card))?.is_none() {
        return Ok(Vec::new());
    }
    children(root, card)?
        .iter()
        .map(|name| validate_contents(root, card, name, route).map(|(_, rows)| rows))
        .collect::<R<Vec<_>>>()
        .map(|v| v.into_iter().flatten().collect())
}

struct Stage {
    temp: Option<tempfile::TempDir>,
    contents: CheckedCopyDirectory,
    parent: CheckedCopyDirectory,
    named: PathBuf,
    target: PathBuf,
}

impl Stage {
    fn new(folder: &Path, target: PathBuf) -> R<Self> {
        let parent = CheckedCopyDirectory::open(folder.to_owned(), true).map_err(err)?;
        parent.current(folder).map_err(err)?;
        let temp = tempfile::Builder::new()
            .prefix(".uv-mask-stage-")
            .tempdir_in(parent.anchored())
            .map_err(err)?;
        let named = folder.join(
            temp.path()
                .file_name()
                .ok_or("Missing staged UV mask name.")?,
        );
        let contents = match CheckedCopyDirectory::open(temp.path().into(), false) {
            Ok(dir) => dir,
            Err(error) => {
                let _ = temp.keep();
                return Err(err(error));
            }
        };
        Ok(Self {
            temp: Some(temp),
            contents,
            parent,
            named,
            target,
        })
    }

    fn write_and_publish(self, files: [(&str, &[u8]); 2]) -> R<()> {
        self.write_with(|anchored| {
            for (file, data) in files {
                let mut out = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(anchored.join(file))
                    .map_err(err)?;
                out.write_all(data).map_err(err)?;
                out.sync_all().map_err(err)?;
            }
            Ok(())
        })
    }

    fn write_with(mut self, write: impl FnOnce(&Path) -> R<()>) -> R<()> {
        let anchored = self.contents.anchored();
        write(&anchored)?;
        sync_dir(&anchored);
        let folder = self.target.parent().ok_or("Missing UV mask folder.")?;
        let stamp = self.parent.current(folder).map_err(err)?;
        self.contents.current(&self.named).map_err(err)?;
        publish_reference_folder_checked(&self.named, &self.target, &stamp)
            .map_err(|_| "The saved UV mask folder changed. No package was replaced.")?;
        if let Some(temp) = self.temp.take() {
            let _ = temp.keep();
        }
        sync_dir(folder);
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(temp) = &self.temp
            && self.contents.current(temp.path()).is_err()
            && let Some(temp) = self.temp.take()
        {
            // No recursive cleanup of an unverified substituted directory.
            let _ = temp.keep();
        }
    }
}

pub(in crate::production) fn publish_surface_sidecar(
    folder: &Path,
    target: PathBuf,
    files: [(&str, &[u8]); 2],
) -> R<()> {
    Stage::new(folder, target)?.write_and_publish(files)
}

pub(in crate::production) fn publish_surface_candidate(
    folder: &Path,
    target: PathBuf,
    source: &Path,
    artifact: &Artifact,
    receipt: &[u8],
) -> R<()> {
    Stage::new(folder, target)?.write_with(|stage| {
        copy_checked(source, &stage.join("candidate.blend"), artifact)?;
        let mut out = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(stage.join(RECEIPT))
            .map_err(err)?;
        out.write_all(receipt).map_err(err)?;
        out.sync_all().map_err(err)
    })
}

pub(crate) fn save_uv_mask(root: &Path, req: &UvMaskRequest) -> R<serde_json::Value> {
    req.validate()?;
    req.route(root)?;
    let folder = root.join(relative(&req.character_id));
    let _worker = projects::lease(&folder, ".uv-mask-worker.lock")
        .map_err(|_| "A UV mask is already being prepared for this exact character.")?;
    let PinnedUvMask {
        result,
        route,
        source,
        pin,
    } = build_uv_mask(root, req)?;
    let _catalog = projects::lease(root, ".characters.lock")?;
    let _route = route.guard(&folder)?;
    let (current, active) = req.route(root)?;
    if current != route
        || active != source
        || !crate::viewer_inspect::same_object(
            &pin,
            &req.scope(root)?
                .verify(&source, io::sink(), "Texture repair BLEND")?,
        )
    {
        return Err("The exact mask source changed before saving. Generate it again.".into());
    }

    let receipt = Receipt {
        format: 1,
        character_id: req.character_id.clone(),
        route_revision: req.expected_revision,
        png_bytes: result.png.len() as u64,
        proof: result.proof,
    };
    let bytes = serde_json::to_vec_pretty(&receipt).map_err(err)?;
    let id = digest(&bytes);
    let leaf = format!("{PREFIX}{id}");
    let names = children(root, &req.character_id)?;
    let already = names.contains(&leaf);
    let destination = folder.join(&leaf);
    if !already {
        if names.len() >= MAX_RESULTS {
            return Err("This character already has the maximum number of saved UV masks.".into());
        }
        Stage::new(&folder, destination)?
            .write_and_publish([(MASK, result.png.as_slice()), (RECEIPT, bytes.as_slice())])?;
    }
    let (saved, files) = validate_contents(root, &req.character_id, &leaf, &route)?;
    if saved != receipt {
        return Err("Saved UV mask receipt did not match the generated mask.".into());
    }
    Ok(json!({
        "id":id,"projectId":req.project_id,"characterId":req.character_id,
        "revision":req.expected_revision,"alreadySaved":already,"proof":saved.proof,
        "files":files.iter().map(|(path,sha)|json!({
            "projectFile":path.to_string_lossy().replace('\\',"/"),"sha256":sha,
        })).collect::<Vec<_>>(),
        "modelChanged":false
    }))
}
