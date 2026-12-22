//! Narrow native counterparts to submitting staged color and depth views.
//! The caller can name an inbox member; never a source or destination path.
use super::mesh_pair_return::{Receipt, receipt_for};
use super::staged_return::{Scope, plain_basename};
use super::view_pairing::{
    PARENT_DRIFT, PARENT_REQUIRED, PARENT_UNVERIFIED, SOURCE_UNVERIFIED, color_for_depth,
    recheck_view_sources, verified_view_sources, verify_view,
};
use super::{Artifact, MAX_IMAGE, R, Route, STEPS, Slot, slot_for, valid_digest};
use crate::viewer_inspect::same_object;
use serde::{Deserialize, Serialize};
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
    reconstruction_note: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ViewBatchRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    views: Vec<ViewInput>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ViewInput {
    slot: String,
    file_name: String,
    expected_sha256: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    reconstruction_note: Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    expected_current_version: Option<usize>,
    #[serde(skip_serializing_if="Option::is_none")]
    expected_current_sha256: Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    expected_color_version: Option<usize>,
    #[serde(skip_serializing_if="Option::is_none")]
    expected_color_sha256: Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    correction_note: Option<String>,
}

impl ViewInput {
    fn revision_pin(&self, slot: Slot) -> R<Option<(usize,&str)>> {
        let pair=self.expected_color_version.is_some() || self.expected_color_sha256.is_some();
        match (self.expected_current_version,self.expected_current_sha256.as_deref()){
            (None,None) if !pair=>Ok(None),
            (Some(v),Some(sha)) if v<8 && valid_digest(sha)=>{
                if color_for_depth(slot).is_some() { self.depth_color_pin()?; }
                else if pair {return Err("Paired Color pins apply to a pending Depth replacement only.".into());}
                Ok(Some((v,sha)))
            }
            _=>Err("Use both exact current revision pins; Depth replacement also needs paired Color pins.".into()),
        }
    }

    fn depth_color_pin(&self)->R<(usize,&str)> {
        match (self.expected_color_version,self.expected_color_sha256.as_deref()){
            (Some(v),Some(sha)) if v<8 && valid_digest(sha)=>Ok((v,sha)),
            _=>Err("Supply the exact paired Color version and SHA-256 for pending Depth.".into()),
        }
    }

    fn current_for_revision<'a>(&self,route:&'a Route,slot:Slot)->R<(usize,&'a Artifact)> {
        if color_for_depth(slot).is_some() {
            let (current,artifact,cv,color)=revise_depth_pins(route,slot)?;
            let (v,sha)=self.depth_color_pin()?;
            if v!=cv || sha!=color.sha256 {return Err("The paired Color version or SHA-256 changed.".into());}
            Ok((current,artifact))
        } else { revise_color_pins(route,slot) }
    }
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
            reconstruction_note: req.reconstruction_note,
            expected_current_version: None,
            expected_current_sha256: None,
            expected_color_version: None,
            expected_color_sha256: None,
            correction_note: None,
        }],
        true,
        None,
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
    reconstruction_note: Option<String>,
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
    let note = req.reconstruction_note.as_deref().map(str::trim);
    if note.is_some_and(|text| !super::view_history::valid_color_reconstruction_note(text)) {
        return Err("Color reconstruction note must contain 1–400 printable UTF-16 units.".into());
    }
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
    let notes = note.map(|text| (slot, text)).into_iter().collect::<Vec<_>>();
    let saved = route.record_view_ingest_with_notes(
        &scope.folder, &[(slot, &candidate, bytes.as_slice())], None, &notes, || {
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DepthRevisionRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    slot: String,
    expected_current_version: usize,
    expected_current_sha256: String,
    expected_color_version: usize,
    expected_color_sha256: String,
    #[serde(default)]
    note: Option<String>,
    file_name: String,
    expected_sha256: String,
}


fn revise_depth_pins(route:&Route,slot:Slot)->R<(usize,&Artifact,usize,&Artifact)>{
    let color_slot=color_for_depth(slot).ok_or("Choose an exact pending Depth view slot.")?;
    route.check_stage(slot)?;
    if route.items.get(&slot.key()).is_some_and(|h|h.len()>=8){
        return Err("This slot already has eight immutable revisions.".into());
    }
    let (version,current)=route.current_view(slot).ok_or("The exact pending Depth view is missing.")?;
    let (cv,color)=route.current_view(color_slot).ok_or(PARENT_REQUIRED)?;
    if route.depth_pair_state(slot,Some(version))!=super::DepthPairState::Matched {
        return Err("The pending Depth is not paired with the current Color. Review the pair in the app.".into());
    }
    Ok((version,current,cv,color))
}

pub(crate) fn pending_depth_revision_targets(route:&Route)->Vec<Value>{
    route.stage_slots(1).into_iter().filter_map(|slot|{
        let (v,a,cv,color)=revise_depth_pins(route,slot).ok()?;
        Some(json!({"slot":slot.key(),"expectedCurrentVersion":v,"expectedCurrentSha256":a.sha256,
            "expectedColorVersion":cv,"expectedColorSha256":color.sha256}))
    }).collect()
}

pub(crate) fn revise_pending_depth(root:&Path,project:&str,req:DepthRevisionRequest)->R<Value>{
    let note=req.note.as_deref().map(str::trim);
    if note.is_some_and(|text|!super::view_history::valid_depth_revision_note(text)){
        return Err("Depth correction note must contain 1–2000 printable characters.".into());
    }
    if ![&req.expected_current_sha256,&req.expected_color_sha256,&req.expected_sha256]
        .into_iter().all(|sha|valid_digest(sha)) {
        return Err("Supply exact current Depth, paired Color and inbox SHA-256 values.".into());
    }
    let scope=Scope::new(root,project,&req.project_id,&req.character_id,req.expected_revision,&req.expected_source_sha256s)?;
    let slot=slot_for(&req.slot).ok_or("Choose an exact pending Depth view slot.")?;
    let route=scope.load()?;
    let (version,current,cv,color)=revise_depth_pins(&route,slot)?;
    if version!=req.expected_current_version || current.sha256!=req.expected_current_sha256 {
        return Err("The current Depth version or SHA-256 changed.".into());
    }
    if cv!=req.expected_color_version || color.sha256!=req.expected_color_sha256 {
        return Err("The paired Color version or SHA-256 changed.".into());
    }
    if route.items.get(&req.slot).is_some_and(|h|h.iter().any(|a|a.sha256==req.expected_sha256)) {
        return Err("That Depth image is already in this slot's history.".into());
    }
    let (name,format)=image_basename(&req.file_name)?;
    let member=Path::new(INBOX).join(name);
    let file=scope.open_inbox(&member)?;
    let stamp=file.metadata().map_err(|_|"Cannot inspect inbox image.")?;
    let (candidate,bytes)=Route::prepare_ingest(slot,name,file,Some(stamp.len()),None)?;
    if candidate.extension!=format || candidate.sha256!=req.expected_sha256 {
        return Err("Inbox image format or SHA-256 does not match the request.".into());
    }
    let _locks=scope.lock_for_commit(&route)?;
    let sources=verified_view_sources(&scope,&req.character_id,&req.expected_source_sha256s)?;
    let original=verify_view(&scope.folder,current)?;
    let color_proof=verify_view(&scope.folder,color).map_err(|_|PARENT_UNVERIFIED)?;
    let notes=note.map(|text|(slot,text)).into_iter().collect::<Vec<_>>();
    let saved=route.record_view_ingest_with_notes(&scope.folder,&[(slot,&candidate,bytes.as_slice())],
        None,&notes,||{
        let after=scope.open_inbox(&member)?.metadata().map_err(|_|"Cannot recheck inbox image.")?;
        if !same_object(&stamp,&after){return Err("Inbox image changed during verification.".into());}
        original.recheck(&scope.folder)?;
        color_proof.recheck(&scope.folder)?;
        recheck_view_sources(&scope,&sources)
    })?;
    let (next_version,_)=saved.current_view(slot).ok_or("The saved Depth is missing.")?;
    Ok(json!({"status":"pending-review","projectId":project,"characterId":req.character_id,
        "revision":saved.revision,"slot":req.slot,"version":next_version,
        "candidateSha256":candidate.sha256,"previousVersion":version,"previousSha256":current.sha256,
        "colorVersion":cv,"colorSha256":color.sha256,"noteRetained":note.is_some(),"reviewApproved":false,"stageAdvanced":false}))
}

fn view_batch_result(session_id: &str, character: &str, revision: u64, views: Vec<Value>) -> Value {
    json!({"projectId":session_id,"characterId":character,"revision":revision,
        "stage":STEPS[1].0,"views":views,"reviewApproved":false,"stageAdvanced":false,
        "byteVerification":"sha256Matched"})
}

pub(crate) fn stage_views(root: &Path, session_id: &str, req: ViewBatchRequest) -> R<Value> {
    let receipt = receipt_for(req.idempotency_key.as_deref(), req.expected_revision, &("view-batch-v1", &req))?;
    if let Some(exact) = &receipt {
        let scope = Scope::new(root, session_id, &req.project_id, &req.character_id, req.expected_revision, &req.expected_source_sha256s)?;
        let current = scope.load_snapshot()?;
        if current.revision == exact.published_revision && current.view_batch_receipt.is_some() {
            if current.view_batch_receipt.as_ref() != Some(exact) {
                return Err("The exact view-batch retry does not match the saved request.".into());
            }
            let _locks = scope.lock_snapshot(&current)?;
            let mut rows = Vec::new();
            let mut stamps = Vec::new();
            let mut requires_verified_sources = false;
            for view in &req.views {
                let slot = slot_for(&view.slot).filter(|s| matches!(s, Slot::View(..)))
                    .ok_or("The saved view batch has an invalid slot.")?;
                current.check_stage(slot)?;
                let (version, artifact) = current.current_view(slot)
                    .ok_or("A saved batch view is no longer available.")?;
                if artifact.sha256 != view.expected_sha256 || artifact.original != view.file_name
                    || current.color_reconstruction_note(slot,version)!=view.reconstruction_note.as_deref().map(str::trim)
                    || current.depth_revision_note(slot,version)!=view.correction_note.as_deref().map(str::trim) {
                    return Err("Saved batch view does not match the request.".into());
                }
                stamps.push(verify_view(&scope.folder, artifact)?);
                if let Some((previous,sha))=view.revision_pin(slot)? {
                    if previous.checked_add(1)!=Some(version) {
                        return Err("Saved view does not follow the exact prior version.".into());
                    }
                    let old=current.view_history(slot).find(|(v,a)| *v==previous && a.sha256==sha)
                        .ok_or("Saved view revision does not match its pinned history.")?.1;
                    stamps.push(verify_view(&scope.folder,old)?);
                    requires_verified_sources=true;
                }
                if let Some(color_slot)=color_for_depth(slot) {
                    if view.expected_current_version.is_some() {
                        let (expected,sha)=view.depth_color_pin()?;
                        if !current.current_view(color_slot).is_some_and(|(v,a)|v==expected && a.sha256==sha) {
                            return Err("Saved Depth no longer has the exact paired Color.".into());
                        }
                    }
                    let (_, parent) = current.restorable_depth_parent(&scope.folder, slot, version)?;
                    stamps.push(parent);
                    requires_verified_sources = true;
                }
                rows.push(json!({"slot":slot.key(),"artifact":artifact}));
            }
            let sources = (requires_verified_sources || req.views.iter().any(|v|v.reconstruction_note.is_some())).then(|| verified_view_sources(&scope, &req.character_id, &req.expected_source_sha256s)).transpose()?;
            for stamp in stamps { stamp.recheck(&scope.folder)?; }
            if let Some(sources) = &sources { recheck_view_sources(&scope, sources)?; }
            return Ok(view_batch_result(session_id, &req.character_id, current.revision, rows));
        }
    }
    let (result, prepared) = stage(
        root,
        session_id,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &req.expected_source_sha256s,
        &req.views,
        false,
        receipt,
    )?;
    Ok(view_batch_result(session_id, &req.character_id, result.revision,
        prepared.iter().map(|view| json!({"slot":view.slot.key(),"artifact":view.artifact})).collect()))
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
    receipt: Option<Receipt>,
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
    let mut notes = Vec::new();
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
        if let Some(note)=input.reconstruction_note.as_deref().map(str::trim) {
            if !matches!(slot,Slot::View(_,_,false)) || !super::view_history::valid_color_reconstruction_note(note) {
                return Err("A reconstruction note requires Color and 1–400 printable characters.".into());
            }
            notes.push((slot,note));
        }
        if let Some(note)=input.correction_note.as_deref().map(str::trim) {
            if color_for_depth(slot).is_none() || input.revision_pin(slot)?.is_none()
                || !super::view_history::valid_depth_revision_note(note) {
                return Err("A correction note requires a pending Depth revision and 1–2000 printable characters.".into());
            }
            notes.push((slot,note));
        }
        let (basename, expected_format) = image_basename(&input.file_name)?;
        specs.push((input, slot, basename, expected_format));
    }

    let check_targets = |route: &Route| -> R<()> {
        for (input, slot, ..) in &specs {
            route.check_stage(*slot)?;
            if let Some((version,sha))=input.revision_pin(*slot)? {
                let (current,artifact)=input.current_for_revision(route,*slot)?;
                let label=if color_for_depth(*slot).is_some() {"Depth"} else {"Color"};
                if version!=current || artifact.sha256!=sha {
                    return Err(format!("The current {label} version or SHA-256 changed."));
                }
                if route.items.get(&slot.key()).is_some_and(|h|h.iter().any(|a|a.sha256==input.expected_sha256)) {
                    return Err(format!("That {label} image is already in this slot's history."));
                }
            } else if route.get(*slot).is_some() {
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
    check_targets(&route)?;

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
    check_targets(&route)?;
    let mut prior=Vec::new();
    for (input,slot,..) in &specs {
        if input.revision_pin(*slot)?.is_some(){
            let (_,artifact)=input.current_for_revision(&route,*slot)?;
            prior.push(verify_view(&scope.folder,artifact)?);
        }
    }
    let sources = (!prior.is_empty() || !notes.is_empty() || prepared.iter().any(|view| color_for_depth(view.slot).is_some()))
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
        route.record_view_ingest_with_notes(&scope.folder, &records, receipt, &notes, || {
            recheck_inbox()?;
            for old in &prior {old.recheck(&scope.folder)?;}
            recheck_view_sources(&scope, sources)
        })
    } else {
        let mut publication = route.clone();
        publication.view_batch_receipt = receipt;
        publication.record_ingest_set(&scope.folder, &records)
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
    expected_current_version: Option<usize>,
    expected_current_sha256: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TextureReferenceBatchRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    images: Vec<TextureReferenceBatchInput>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextureReferenceBatchInput {
    group_id: String,
    slot: String,
    expected_lineage_hash: String,
    file_name: String,
    expected_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_current_version: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_current_sha256: Option<String>,
}

impl TextureReferenceBatchInput {
    fn revision_pin(&self) -> R<Option<(usize, &str)>> {
        match (self.expected_current_version, self.expected_current_sha256.as_deref()) {
            (None, None) => Ok(None),
            (Some(version), Some(sha)) if version < 8 && valid_digest(sha) => Ok(Some((version, sha))),
            _ => Err("Supply both exact pending version and image SHA-256, or neither.".into()),
        }
    }
}

fn stage_texture_reference_set(
    root: &Path, project: &str, request: &TextureReferenceBatchRequest,
) -> R<(Route, Vec<Value>)> {
    use super::{Face, manual_view_prompts::{ViewPromptScope, TextureTurnContext}};
    let scope = Scope::new(root, project, &request.project_id, &request.character_id,
        request.expected_revision, &request.expected_source_sha256s)?;
    let receipt = receipt_for(request.idempotency_key.as_deref(), request.expected_revision,
        &("texture-reference-batch-v1", request))?;
    if let Some(exact) = &receipt {
        let route = scope.load_snapshot()?;
        if route.revision == exact.published_revision && route.view_batch_receipt.is_some() {
            if route.view_batch_receipt.as_ref() != Some(exact) {
                return Err("The exact texture reference retry does not match the saved request.".into());
            }
            let _locks = scope.lock_snapshot(&route)?;
            let mut rows = Vec::new();
            let mut stages = Vec::new();
            let mut previous = Vec::new();
            for item in &request.images {
                let slot = slot_for(&item.slot).filter(|slot| matches!(slot, Slot::Texture(_, Face::Front | Face::Back)))
                    .ok_or("Invalid saved texture reference slot.")?;
                let (current_version,saved) = route.pending_texture(slot).ok_or("A saved texture reference is missing.")?;
                if let Some((version,sha)) = item.revision_pin()? {
                    if version.checked_add(1) != Some(current_version) {
                        return Err("Saved texture reference no longer follows its exact pinned version.".into());
                    }
                    let old=route.view_history(slot).find(|(v,a)| *v==version && a.sha256==sha)
                        .ok_or("The previous texture reference does not match its pinned history.")?.1;
                    previous.push(verify_view(&scope.folder,old)?);
                }
                if saved.sha256 != item.expected_sha256 || saved.original != item.file_name || route.texture_accepted(slot) {
                    return Err("Saved texture reference does not match the pending request.".into());
                }
                let owner = ViewPromptScope {
                    root: root.to_owned(), project: project.to_owned(), card: request.character_id.clone(),
                    revision: route.revision, source: request.expected_source_sha256s.clone(),
                    texture_group: Some(item.group_id.clone()),
                };
                let context = owner.saved_texture_replay_context(slot)?;
                if context.description["lineageHash"].as_str() != Some(item.expected_lineage_hash.as_str()) {
                    return Err("Saved texture reference lineage changed.".into());
                }
                stages.push((context, verify_view(&scope.folder, saved)?));
                rows.push(json!({"groupId":item.group_id,"slot":slot.key(),
                    "lineageHash":item.expected_lineage_hash,"imageSha256":saved.sha256}));
            }
            for (context, image) in stages {
                context.recheck()?;
                image.recheck(&scope.folder)?;
            }
            for prior in previous { prior.recheck(&scope.folder)?; }
            return Ok((route, rows));
        }
    }
    let route = scope.load()?;
    let mut slots = BTreeSet::new();
    let mut total = 0;
    let mut prepared = Vec::<(ViewPromptScope, TextureTurnContext, PreparedView)>::new();
    for item in &request.images {
        if !valid_digest(&item.expected_lineage_hash) || !valid_digest(&item.expected_sha256) {
            return Err("Supply the exact texture reference lineage and image SHA-256.".into());
        }
        let slot = slot_for(&item.slot).filter(|slot| matches!(slot, Slot::Texture(_, Face::Front | Face::Back)))
            .ok_or("Choose an exact front or back texture reference slot.")?;
        if !slots.insert(slot.key()) {
            return Err("A texture reference batch needs distinct exact slots.".into());
        }
        let owner = ViewPromptScope {
            root: root.to_owned(), project: project.to_owned(), card: request.character_id.clone(),
            revision: request.expected_revision, source: request.expected_source_sha256s.clone(),
            texture_group: Some(item.group_id.clone()),
        };
        let context = if let Some((expected_version, expected_sha256)) = item.revision_pin()? {
            let (version, current) = route.pending_texture(slot)
                .ok_or("Only an exact pending Texture reference may be revised here.")?;
            let versions = route.items.get(&slot.key()).ok_or("Missing Texture history.")?;
            if version != expected_version || current.sha256 != expected_sha256 {
                return Err("The exact pending Texture version or SHA-256 changed.".into());
            }
            if version >= 7 || versions.iter().any(|a| a.sha256 == item.expected_sha256) {
                return Err("Use a distinct image in a Texture slot with room for another revision.".into());
            }
            verify_view(&scope.folder, current)?;
            owner.saved_texture_replay_context(slot)?
        } else {
            owner.texture_turn_context(slot)?
        };
        if context.description["lineageHash"].as_str() != Some(item.expected_lineage_hash.as_str()) {
            return Err("The exact texture reference lineage changed. Read the current group context again.".into());
        }
        let (name, format) = image_basename(&item.file_name)?;
        let member = Path::new(INBOX).join(name);
        let file = scope.open_inbox(&member)?;
        let stamp = file.metadata().map_err(|_| "Cannot inspect inbox reference image.")?;
        total = u64::saturating_add(total, stamp.len());
        if total > VIEW_BATCH_BYTES {
            return Err("Texture reference batch exceeds the combined 64 MiB image budget.".into());
        }
        let (artifact, bytes) = Route::prepare_ingest(slot, name, file, Some(stamp.len()), None)?;
        if artifact.extension != format || artifact.sha256 != item.expected_sha256 {
            return Err("Inbox image format or SHA-256 does not match the request.".into());
        }
        prepared.push((owner, context, PreparedView { slot, member, stamp, artifact, bytes }));
    }
    let _locks = scope.lock_for_commit(&route)?;
    let mut final_contexts = Vec::with_capacity(prepared.len());
    // The first lease can create lock files. The final identity checks must
    // start after both leases and verify all rows before publishing anything.
    for (item, (owner, context, view)) in request.images.iter().zip(&prepared) {
        let current = if item.revision_pin()?.is_some() {
            let (_, prior) = route.pending_texture(view.slot)
                .ok_or("The pending Texture image changed before saving.")?;
            verify_view(&scope.folder, prior)?.recheck(&scope.folder)?;
            owner.saved_texture_replay_context(view.slot)?
        } else {
            owner.texture_turn_context(view.slot)?
        };
        if current.description != context.description || current.files != context.files {
            return Err("The exact texture reference inputs changed before saving.".into());
        }
        final_contexts.push(current);
    }
    for (current, (_, _, view)) in final_contexts.iter().zip(&prepared) {
        current.recheck()?;
        let after = scope.open_inbox(&view.member)?.metadata().map_err(|_| "Cannot recheck inbox reference image.")?;
        if !same_object(&view.stamp, &after) {
            return Err("Inbox reference image changed during verification.".into());
        }
    }
    let inputs: Vec<_> = prepared.iter().map(|(_, _, view)|
        (view.slot, &view.artifact, view.bytes.as_slice())
    ).collect();
    let mut publication = route.clone();
    publication.view_batch_receipt = receipt;
    let saved = publication.record_ingest_set(&scope.folder, &inputs)?;
    let rows = request.images.iter().zip(&prepared).map(|(item, (_, _, view))| json!({
        "groupId": item.group_id, "slot": view.slot.key(),
        "lineageHash": item.expected_lineage_hash, "imageSha256": view.artifact.sha256,
    })).collect();
    Ok((saved, rows))
}

/// This confirms the selected local input, not human texture approval.
pub(crate) fn stage_texture_reference_image(
    root: &Path, project: &str, req: TextureReferenceImageRequest,
) -> R<Value> {
    let batch = TextureReferenceBatchRequest {
        project_id: req.project_id, character_id: req.character_id, expected_revision: req.expected_revision,
        expected_source_sha256s: req.expected_source_sha256s,
        idempotency_key: None,
        images: vec![TextureReferenceBatchInput {group_id:req.group_id,slot:req.slot,
            expected_lineage_hash:req.expected_lineage_hash,file_name:req.file_name,expected_sha256:req.expected_sha256,
            expected_current_version:req.expected_current_version,expected_current_sha256:req.expected_current_sha256}],
    };
    let (saved, mut rows) = stage_texture_reference_set(root, project, &batch)?;
    let mut result = rows.pop().ok_or("The saved texture reference receipt is missing.")?;
    result["projectId"] = json!(project);
    result["characterId"] = json!(batch.character_id);
    result["revision"] = json!(saved.revision);
    result["stage"] = json!(STEPS[8].0);
    result["status"] = json!("pending-review");
    result["reviewApproved"] = json!(false);
    result["stageAdvanced"] = json!(false);
    Ok(result)
}

pub(crate) fn stage_texture_reference_batch(
    root: &Path, project: &str, req: TextureReferenceBatchRequest,
) -> R<Value> {
    if !(2..=VIEW_BATCH_ITEMS).contains(&req.images.len()) {
        return Err("Stage two to eight exact texture reference images per batch.".into());
    }
    let (saved, rows) = stage_texture_reference_set(root, project, &req)?;
    Ok(json!({"projectId":project,"characterId":req.character_id,"revision":saved.revision,
        "stage":STEPS[8].0,"images":rows,"status":"pending-review","reviewApproved":false,"stageAdvanced":false}))
}
