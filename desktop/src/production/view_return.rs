//! Narrow native counterpart to the first color-view output submission.
//! The caller can name an inbox member; never a source or destination path.
use super::{INDEX, R, Route, STEPS, Slot, slot_for, valid_digest};
use crate::{characters, projects, viewer_inspect::same_object};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Component, Path};

const INBOX: &str = "production-image-inbox";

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
    if req.project_id != session_id {
        return Err("The requested project does not match this session.".into());
    }
    if !characters::valid_id(&req.character_id) {
        return Err("Use an exact character card ID.".into());
    }
    if !valid_digest(&req.expected_sha256)
        || req.expected_source_sha256s.is_empty()
        || req.expected_source_sha256s.len() > 40
        || !req
            .expected_source_sha256s
            .iter()
            .all(|sha| valid_digest(sha))
    {
        return Err("Supply the saved source SHA-256 list and exact inbox SHA-256.".into());
    }
    let slot = slot_for(&req.slot)
        .filter(|s| matches!(s, Slot::View(_, _, false)))
        .ok_or("Choose one exact color view slot. Depth and other stages are not supported.")?;
    let (basename, expected_format) = image_basename(&req.file_name)?;
    let relative = Path::new("characters").join(&req.character_id);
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
            .get(&req.character_id)
            .ok_or("Character not found in this project.")?;
        if !card
            .references
            .iter()
            .map(|r| r.digest())
            .eq(req.expected_source_sha256s.iter().map(String::as_str))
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
        if route.revision != req.expected_revision {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        route.check_source(&req.expected_source_sha256s)?;
        route.check_stage(slot)?;
        if route.get(slot).is_some() {
            return Err("The color view slot is occupied. No replacement was made.".into());
        }
        if route
            .items
            .get(&req.slot)
            .is_some_and(|items| items.len() >= 8)
        {
            return Err("This slot already has eight immutable revisions.".into());
        }
        if route.revision == u64::MAX {
            return Err("Production revision limit reached.".into());
        }
        Ok(())
    };
    check_card()?;
    let route = load_route()?;
    ensure_empty(&route)?;
    let inbox_member = Path::new(INBOX).join(basename);
    let open = || {
        projects::open_regular_member(root, &inbox_member)
            .map_err(|_| "Inbox image is missing or is not a regular project-local copy.")
    };
    let file = open()?;
    let before = file.metadata().map_err(|_| "Cannot inspect inbox image.")?;
    // The shared importer reads and decodes this descriptor, not the name.
    // The name is passed only for label/extension inference.
    let (artifact, bytes) = Route::prepare_ingest(slot, basename, file).map_err(
        |_| "Inbox image is invalid, unsupported or exceeds the production image limits.",
    )?;
    if artifact.extension != expected_format || artifact.sha256 != req.expected_sha256 {
        return Err("Inbox image format or SHA-256 does not match the request.".into());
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
    let after = open()?
        .metadata()
        .map_err(|_| "Cannot recheck inbox image.")?;
    if !same_object(&before, &after) {
        return Err("Inbox image changed during verification.".into());
    }
    let result = route
        .record_ingest(&folder, slot, artifact.clone(), &bytes)
        .map_err(|_| "Could not save the color view in native production storage.")?;
    Ok(json!({
        "projectId":session_id, "characterId":req.character_id, "revision":result.revision,
        "stage":STEPS[1].0, "slot":req.slot, "artifact":artifact, "reviewApproved":false,
        "stageAdvanced":false, "byteVerification":"sha256Matched"
    }))
}
