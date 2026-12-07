//! Narrow native counterparts to submitting staged color and depth views.
//! The caller can name an inbox member; never a source or destination path.
use super::{Artifact, INDEX, MAX_IMAGE, R, Route, STEPS, Slot, slot_for, valid_digest};
use crate::{characters, projects, viewer_inspect::same_object};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::Metadata,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const INBOX: &str = "production-image-inbox";
pub(crate) const VIEW_BATCH_ITEMS: usize = 8;
pub(crate) const VIEW_BATCH_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ColorViewRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    slot: String,
    file_name: String,
    expected_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ViewBatchRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    views: Vec<ViewInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ViewInput {
    slot: String,
    file_name: String,
    expected_sha256: String,
}

struct PreparedView {
    slot: Slot,
    member: PathBuf,
    stamp: Metadata,
    artifact: Artifact,
    bytes: Arc<Vec<u8>>,
}

fn image_basename(name: &str) -> R<(&Path, &str)> {
    let path = Path::new(name);
    let mut parts = path.components();
    if name.trim() != name
        || name.chars().count() > 160
        || name.chars().any(char::is_control)
        || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || !matches!(parts.next(), Some(Component::Normal(_)))
        || parts.next().is_some()
    {
        return Err("Use a plain file name from this project's production-image-inbox.".into());
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let expected = if extension.eq_ignore_ascii_case("png") {
        "png"
    } else if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") {
        "jpg"
    } else if extension.eq_ignore_ascii_case("webp") {
        "webp"
    } else {
        return Err("Choose a PNG, JPEG or WebP inbox file.".into());
    };
    Ok((path, expected))
}

pub(crate) fn stage_color_view(root: &Path, session_id: &str, req: ColorViewRequest) -> R<Value> {
    let slot = req.slot;
    let (result, prepared) = stage(
        root,
        session_id,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &req.expected_source_sha256s,
        &[ViewInput {
            slot: slot.clone(),
            file_name: req.file_name,
            expected_sha256: req.expected_sha256,
        }],
        true,
    )?;
    Ok(json!({
        "projectId":session_id, "characterId":req.character_id, "revision":result.revision,
        "stage":STEPS[1].0, "slot":slot, "artifact":prepared[0].artifact, "reviewApproved":false,
        "stageAdvanced":false, "byteVerification":"sha256Matched"
    }))
}

pub(crate) fn stage_views(root: &Path, session_id: &str, req: ViewBatchRequest) -> R<Value> {
    let (result, prepared) = stage(
        root,
        session_id,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &req.expected_source_sha256s,
        &req.views,
        false,
    )?;
    Ok(json!({
        "projectId":session_id, "characterId":req.character_id, "revision":result.revision,
        "stage":STEPS[1].0, "views":prepared.iter().map(|view| json!({
            "slot":view.slot.key(), "artifact":view.artifact
        })).collect::<Vec<_>>(), "reviewApproved":false, "stageAdvanced":false,
        "byteVerification":"sha256Matched"
    }))
}

#[allow(clippy::too_many_arguments)]
fn stage(
    root: &Path,
    session_id: &str,
    project_id: &str,
    character_id: &str,
    expected_revision: u64,
    expected_source: &[String],
    inputs: &[ViewInput],
    color_only: bool,
) -> R<(Route, Vec<PreparedView>)> {
    if project_id != session_id {
        return Err("The requested project does not match this session.".into());
    }
    if !characters::valid_id(character_id) {
        return Err("Use an exact character card ID.".into());
    }
    if expected_source.is_empty()
        || expected_source.len() > 40
        || !expected_source.iter().all(|sha| valid_digest(sha))
        || inputs
            .iter()
            .any(|view| !valid_digest(&view.expected_sha256))
    {
        return Err("Supply the saved source SHA-256 list and exact inbox SHA-256.".into());
    }
    if inputs.is_empty() || inputs.len() > VIEW_BATCH_ITEMS {
        return Err("Provide 1 to 8 color/depth view inputs.".into());
    }
    let mut keys = BTreeSet::new();
    let mut specs = Vec::new();
    for input in inputs {
        let slot = slot_for(&input.slot)
            .filter(|s| matches!(s, Slot::View(_, _, depth) if !color_only || !depth))
            .ok_or(if color_only {
                "Choose one exact color view slot. Depth and other stages are not supported."
            } else {
                "Choose exact color or depth view slots from the active views stage."
            })?;
        if !keys.insert(input.slot.as_str()) {
            return Err("A view slot cannot appear twice in a batch.".into());
        }
        let (basename, expected_format) = image_basename(&input.file_name)?;
        specs.push((input, slot, basename, expected_format));
    }

    let relative = Path::new("characters").join(character_id);
    let folder = root.join(&relative);
    let check_card = || -> R<()> {
        let (real, info) = projects::inspect_project(root)
            .map_err(|_| "Cannot read the MCP project. Reconnect.")?;
        if real != root || info.id != session_id {
            return Err("The MCP project has changed. Reconnect.".into());
        }
        let catalog = projects::open_regular_member(root, Path::new(characters::INDEX))
            .and_then(characters::Catalog::from_stream)
            .map_err(|_| "Cannot read the saved character catalog.")?;
        let card = catalog
            .get(character_id)
            .ok_or("Character not found in this project.")?;
        if !card
            .references
            .iter()
            .map(|r| r.digest())
            .eq(expected_source.iter().map(String::as_str))
        {
            return Err("The saved source binding changed; read guided_workflow_get again.".into());
        }
        Ok(())
    };
    let load_route = || {
        projects::open_regular_member(root, &relative.join(INDEX))
            .and_then(Route::from_stream)
            .map_err(|_| "Cannot read the saved production route.")
    };
    let ensure_empty = |route: &Route| -> R<()> {
        if route.revision != expected_revision {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        route.check_source(expected_source)?;
        for (input, slot, ..) in &specs {
            route.check_stage(*slot)?;
            if route.get(*slot).is_some() {
                return Err(if color_only {
                    "The color view slot is occupied. No replacement was made.".into()
                } else {
                    format!(
                        "The view slot {} is occupied. No replacement was made.",
                        input.slot
                    )
                });
            }
            if route
                .items
                .get(&input.slot)
                .is_some_and(|items| items.len() >= 8)
            {
                return Err("This slot already has eight immutable revisions.".into());
            }
        }
        if route.revision == u64::MAX {
            return Err("Production revision limit reached.".into());
        }
        Ok(())
    };
    check_card()?;
    let route = load_route()?;
    ensure_empty(&route)?;
    let open = |member: &Path| {
        projects::open_regular_member(root, member)
            .map_err(|_| "Inbox image is missing or is not a regular project-local copy.")
    };

    // Check the aggregate using the opened files before any decode. Decode
    // serially with an exact stream length so a growing file cannot exceed
    // either budget. Only the original encoded bytes are retained.
    let mut opened = Vec::new();
    let mut total = 0u64;
    for (input, slot, basename, expected_format) in &specs {
        let member = Path::new(INBOX).join(basename);
        let file = open(&member)?;
        let stamp = file.metadata().map_err(|_| "Cannot inspect inbox image.")?;
        if stamp.len() == 0 || stamp.len() > MAX_IMAGE {
            return Err(
                "Inbox image is invalid, unsupported or exceeds the production image limits."
                    .into(),
            );
        }
        total += stamp.len();
        if total > VIEW_BATCH_BYTES {
            return Err("The view batch exceeds the 64 MiB total input limit.".into());
        }
        opened.push((input, slot, basename, expected_format, member, file, stamp));
    }
    let mut prepared = Vec::new();
    for (input, &slot, basename, &expected_format, member, file, stamp) in opened {
        let (artifact, bytes) = Route::prepare_ingest(slot, basename, file, Some(stamp.len()))
            .map_err(|_| {
                if matches!(slot, Slot::View(_, _, true)) {
                    "Depth image must decode under production limits and be non-flat grayscale."
                } else {
                    "Inbox image is invalid, unsupported or exceeds the production image limits."
                }
            })?;
        if artifact.extension != expected_format || artifact.sha256 != input.expected_sha256 {
            return Err("Inbox image format or SHA-256 does not match the request.".into());
        }
        prepared.push(PreparedView {
            slot,
            member,
            stamp,
            artifact,
            bytes,
        });
    }

    // Same lock as native character edits, followed by the normal production
    // lock. A UI write cannot switch the source or route between check and save.
    let _catalog = projects::lease(root, ".characters.lock")
        .map_err(|_| "Character catalog is busy or its lock is unsafe.")?;
    check_card()?;
    if load_route()? != route {
        return Err("The production revision changed; read guided_workflow_get again.".into());
    }
    let _production = route
        .guard(&folder)
        .map_err(|_| "The production route changed, is busy or has unsafe storage.")?;
    ensure_empty(&route)?;
    for item in &prepared {
        let after = open(&item.member)?
            .metadata()
            .map_err(|_| "Cannot recheck inbox image.")?;
        if !same_object(&item.stamp, &after) {
            return Err("Inbox image changed during verification.".into());
        }
    }
    let records = prepared
        .iter()
        .map(|p| (p.slot, &p.artifact, p.bytes.as_slice()))
        .collect::<Vec<_>>();
    let result = route.record_ingest_set(&folder, &records).map_err(|_| {
        if color_only {
            "Could not save the color view in native production storage."
        } else {
            "Could not publish the view batch in native production storage."
        }
    })?;
    Ok((result, prepared))
}
