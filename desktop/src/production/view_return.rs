//! Narrow native counterparts to submitting staged color and depth views.
//! The caller can name an inbox member; never a source or destination path.
use super::staged_return::{Scope, plain_basename};
use super::view_pairing::{
    PARENT_DRIFT, PARENT_REQUIRED, PARENT_UNVERIFIED, SOURCE_UNVERIFIED, color_for_depth,
    recheck_view_sources, verified_view_sources, verify_view,
};
use super::{Artifact, MAX_IMAGE, R, Route, STEPS, Slot, slot_for, valid_digest};
use crate::viewer_inspect::same_object;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::Metadata,
    path::{Path, PathBuf},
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
    let path = plain_basename(name)
        .ok_or("Use a plain file name from this project's production-image-inbox.")?;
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ColorRevisionRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    slot: String,
    expected_current_version: usize,
    expected_current_sha256: String,
    file_name: String,
    expected_sha256: String,
}

fn revise_color_pins(route: &Route, slot: Slot) -> R<(usize, &Artifact)> {
    let Slot::View(part, face, false) = slot else {
        return Err("Choose an exact pending Color view slot.".into());
    };
    route.check_stage(slot)?;
    if route.get(Slot::View(part, face, true)).is_some() {
        return Err("This Color already has a Depth image. Review the pair in the app.".into());
    }
    let key = slot.key();
    if route.items.get(&key).is_some_and(|history| history.len() >= 8) {
        return Err("This slot already has eight immutable revisions.".into());
    }
    route.current_view(slot).ok_or("The exact pending Color view is missing.".into())
}

pub(crate) fn pending_color_revision_targets(route: &Route) -> Vec<Value> {
    route.stage_slots(1).into_iter().filter_map(|slot| {
        let (version, current) = revise_color_pins(route, slot).ok()?;
        Some(json!({"slot":slot.key(),"expectedCurrentVersion":version,
            "expectedCurrentSha256":current.sha256}))
    }).collect()
}

/// Views have one human confirmation for the entire stage, not per-image
/// approval. Limit the MCP revision to a pending Color without a live Depth.
pub(crate) fn revise_pending_color(root: &Path, project: &str, req: ColorRevisionRequest) -> R<Value> {
    if !valid_digest(&req.expected_current_sha256) || !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact current Color and inbox SHA-256.".into());
    }
    let scope = Scope::new(root, project, &req.project_id, &req.character_id,
        req.expected_revision, &req.expected_source_sha256s)?;
    let slot = slot_for(&req.slot).ok_or("Choose an exact pending Color view slot.")?;
    let route = scope.load()?;
    let (version, current) = revise_color_pins(&route, slot)?;
    if version != req.expected_current_version || current.sha256 != req.expected_current_sha256 {
        return Err("The current Color version or SHA-256 changed.".into());
    }
    if route.items.get(&req.slot).is_some_and(|history|
        history.iter().any(|a| a.sha256 == req.expected_sha256))
        || req.expected_sha256 == req.expected_current_sha256
    {
        return Err("That Color image is already in this slot's history.".into());
    }

    let (name, format) = image_basename(&req.file_name)?;
    let member = Path::new(INBOX).join(name);
    let file = scope.open_inbox(&member)?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox image.")?;
    let (candidate, bytes) = Route::prepare_ingest(slot, name, file, Some(stamp.len()), None)?;
    if candidate.extension != format || candidate.sha256 != req.expected_sha256 {
        return Err("Inbox image format or SHA-256 does not match the request.".into());
    }
    let _locks = scope.lock_for_commit(&route)?;
    let source = verified_view_sources(&scope, &req.character_id, &req.expected_source_sha256s)?;
    let original = verify_view(&scope.folder, current)?;
    let saved = route.record_depth_ingest_set_checked(
        &scope.folder, &[(slot, &candidate, bytes.as_slice())], || {
            let after = scope.open_inbox(&member)?.metadata()
                .map_err(|_| "Cannot recheck inbox image.")?;
            if !same_object(&stamp, &after) {
                return Err("Inbox image changed during verification.".into());
            }
            original.recheck(&scope.folder)?;
            recheck_view_sources(&scope, &source)
        },
    )?;
    let (next_version, _) = saved.current_view(slot).ok_or("The saved Color is missing.")?;
    Ok(json!({
        "status":"pending-review","projectId":project,"characterId":req.character_id,
        "revision":saved.revision,"slot":req.slot,"version":next_version,
        "candidateSha256":candidate.sha256,"previousVersion":version,
        "previousSha256":current.sha256,"reviewApproved":false,"stageAdvanced":false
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
    let scope = Scope::new(
        root,
        session_id,
        project_id,
        character_id,
        expected_revision,
        expected_source,
    )?;
    if inputs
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

    let ensure_empty = |route: &Route| -> R<()> {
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
    let route = scope.load()?;
    ensure_empty(&route)?;

    // Check the aggregate using the opened files before any decode. Decode
    // serially with an exact stream length so a growing file cannot exceed
    // either budget. Only the original encoded bytes are retained.
    let mut opened = Vec::new();
    let mut total = 0u64;
    for (input, slot, basename, expected_format) in &specs {
        let member = Path::new(INBOX).join(basename);
        let file = scope
            .open_inbox(&member)
            .map_err(|_| "Inbox image is missing or is not a regular project-local copy.")?;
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
        let (artifact, bytes) =
            Route::prepare_ingest(slot, basename, file, Some(stamp.len()), None).map_err(|_| {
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

    let _locks = scope.lock_for_commit(&route)?;
    ensure_empty(&route)?;
    let sources = prepared
        .iter()
        .any(|view| color_for_depth(view.slot).is_some())
        .then(|| verified_view_sources(&scope, character_id, expected_source))
        .transpose()?;
    let recheck_inbox = || -> R<()> {
        for item in &prepared {
            let after = scope
                .open_inbox(&item.member)?
                .metadata()
                .map_err(|_| "Cannot recheck inbox image.")?;
            if !same_object(&item.stamp, &after) {
                return Err("Inbox image changed during verification.".into());
            }
        }
        Ok(())
    };
    recheck_inbox()?;
    let records = prepared
        .iter()
        .map(|p| (p.slot, &p.artifact, p.bytes.as_slice()))
        .collect::<Vec<_>>();
    let result = if let Some(sources) = &sources {
        route.record_depth_ingest_set_checked(&scope.folder, &records, || {
            recheck_inbox()?;
            recheck_view_sources(&scope, sources)
        })
    } else {
        route.record_ingest_set(&scope.folder, &records)
    }
    .map_err(|error| {
        if color_only {
            "Could not save the color view in native production storage.".into()
        } else if matches!(
            error.as_str(),
            PARENT_REQUIRED
                | PARENT_UNVERIFIED
                | PARENT_DRIFT
                | SOURCE_UNVERIFIED
                | "Inbox image changed during verification."
        ) {
            error
        } else {
            "Could not publish the view batch in native production storage.".into()
        }
    })?;
    Ok((result, prepared))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TextureReferenceImageRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    group_id: String,
    slot: String,
    expected_lineage_hash: String,
    file_name: String,
    expected_sha256: String,
}

/// This confirms the selected local input, not human texture approval.
pub(crate) fn stage_texture_reference_image(
    root: &Path, project: &str, req: TextureReferenceImageRequest,
) -> R<Value> {
    use super::{Face, manual_view_prompts::ViewPromptScope};
    if !valid_digest(&req.expected_lineage_hash) || !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact texture reference lineage and image SHA-256.".into());
    }
    let scope = Scope::new(root, project, &req.project_id, &req.character_id,
        req.expected_revision, &req.expected_source_sha256s)?;
    let route = scope.load()?;
    let slot = slot_for(&req.slot).filter(|slot| matches!(slot, Slot::Texture(_, Face::Front | Face::Back)))
        .ok_or("Choose an exact front or back texture reference slot.")?;
    let owner = ViewPromptScope {
        root: root.to_owned(), project: project.to_owned(), card: req.character_id.clone(),
        revision: req.expected_revision, source: req.expected_source_sha256s.clone(),
        texture_group: Some(req.group_id.clone()),
    };
    let context = owner.texture_turn_context(slot)?;
    if context.description["lineageHash"].as_str() != Some(req.expected_lineage_hash.as_str()) {
        return Err("The exact texture reference lineage changed. Read the current group context again.".into());
    }
    let (name, format) = image_basename(&req.file_name)?;
    let member = Path::new(INBOX).join(name);
    let file = scope.open_inbox(&member)?;
    let before = file.metadata().map_err(|_| "Cannot inspect inbox reference image.")?;
    let (artifact, bytes) = Route::prepare_ingest(slot, name, file, Some(before.len()), None)?;
    if artifact.extension != format || artifact.sha256 != req.expected_sha256 {
        return Err("Inbox image format or SHA-256 does not match the request.".into());
    }
    let _locks = scope.lock_for_commit(&route)?;
    // The first lease can create lock files next to checked inputs. Capture
    // the final object and directory identities only after taking both leases.
    let current = owner.texture_turn_context(slot)?;
    if current.description != context.description || current.files != context.files {
        return Err("The exact texture reference inputs changed before saving.".into());
    }
    current.recheck()?;
    let after = scope.open_inbox(&member)?.metadata().map_err(|_| "Cannot recheck inbox reference image.")?;
    if !same_object(&before, &after) {
        return Err("Inbox reference image changed during verification.".into());
    }
    let saved = route.record_ingest_set(&scope.folder, &[(slot, &artifact, bytes.as_slice())])?;
    Ok(json!({"projectId":project,"characterId":req.character_id,"revision":saved.revision,
        "stage":STEPS[8].0,"groupId":req.group_id,"slot":slot.key(),
        "lineageHash":req.expected_lineage_hash,"imageSha256":artifact.sha256,
        "status":"pending-review","reviewApproved":false,"stageAdvanced":false}))
}
