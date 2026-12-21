//! Assign one explicit project-local mesh to one empty active manual mesh slot.
use super::{
    R, Route, STEPS, Slot,
    mesh_pair_return::{INBOX, MESH_PAIR_BYTES},
    slot_for,
    staged_return::{Scope, plain_basename},
    valid_digest,
};
use crate::viewer_inspect::same_object;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub(crate) const MESH_SLOT_BYTES: u64 = MESH_PAIR_BYTES;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    slot: String,
    relative_path: String,
    expected_sha256: String,
    #[serde(default)]
    obj_manifest: Option<BTreeMap<String, String>>,
    gltf_manifest: Option<BTreeMap<String, String>>,
}

pub(crate) fn mesh_path(path: &str) -> R<&Path> {
    inbox_model_path(path, "glb")
}

pub(crate) fn inbox_model_path<'a>(path: &'a str, format: &str) -> R<&'a Path> {
    let relative = Path::new(path);
    let prefix = "production-model-inbox/";
    let name = path
        .strip_prefix(prefix)
        .and_then(plain_basename)
        .ok_or_else(|| format!("Use a relative path production-model-inbox/<filename>.{format} in this project."))?;
    if !name
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(format))
    {
        return Err(if format == "glb" {
            "The selected slot input must be a self-contained GLB.".into()
        } else { format!("The selected inbox input must have a .{format} extension.") });
    }
    Ok(relative)
}

fn check_target(route: &Route, slot: Slot) -> R<()> {
    route.check_stage(slot)?;
    if route.get(slot).is_some() {
        return Err(
            "The exact mesh slot already has a current model; no replacement was made.".into(),
        );
    }
    if route.revision == u64::MAX || route.items.get(&slot.key()).is_some_and(|v| v.len() >= 8) {
        return Err("The selected mesh slot reached its immutable revision limit.".into());
    }
    Ok(())
}

pub(crate) fn mesh_slot_options(route: &Route, references: &[String]) -> Option<Value> {
    if !matches!(route.completed, 4 | 6) || route.check_source(references).is_err() {
        return None;
    }
    let slots = route.stage_slots(route.completed);
    Some(json!({
        "expectedSourceSha256s":references,
        "eligibleSlots":slots.iter().copied().filter(|s|check_target(route,*s).is_ok())
            .map(Slot::key).collect::<Vec<_>>(),
        "rejectedSlots":slots.iter().copied().filter(|s|route.rejected_mesh(*s).is_some())
            .map(Slot::key).collect::<Vec<_>>(),
        "inbox":INBOX,
        "relativePathExample":"production-model-inbox/model.glb",
        "maxInputBytes":MESH_SLOT_BYTES,"formats":["glb","fbx","obj","gltf"],
        "objRequiresExactManifest":true,"gltfRequiresExactManifest":true,
    }))
}

pub(crate) fn stage_mesh_slot(root: &Path, session: &str, req: Request) -> R<Value> {
    let scope = Scope::new(
        root,
        session,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )?;
    let slot = slot_for(&req.slot).filter(|s| matches!(s,Slot::Mesh(..)))
        .ok_or("Choose one exact manual mesh slot: mesh-head, mesh-body, segmented-head or segmented-body.")?;
    let extension = Path::new(&req.relative_path).extension();
    if req.gltf_manifest.is_some() && !extension.is_some_and(|e| e.eq_ignore_ascii_case("gltf")) {
        return Err("The glTF manifest is only valid for a loose glTF input.".into());
    }
    if extension.is_some_and(|e| e.eq_ignore_ascii_case("obj")) {
        return stage_mesh_slot_obj(root, session, &scope, slot, &req);
    }
    if req.obj_manifest.is_some() {
        return Err("The OBJ manifest is only valid for a loose OBJ input.".into());
    }
    if extension.is_some_and(|e| e.eq_ignore_ascii_case("gltf")) {
        return stage_mesh_slot_gltf(root, session, &scope, slot, &req);
    }
    if extension.is_some_and(|e| e.eq_ignore_ascii_case("fbx")) {
        return stage_mesh_slot_fbx(root, session, &scope, slot, &req);
    }
    if !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact GLB SHA-256.".into());
    }
    let member = mesh_path(&req.relative_path)?;
    let route = scope.load()?;
    check_target(&route, slot)?;
    let file = scope.open_inbox(member)?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox GLB.")?;
    if stamp.len() == 0 || stamp.len() > MESH_SLOT_BYTES {
        return Err("The selected GLB is empty or exceeds 192 MiB.".into());
    }
    let (artifact,bytes) = Route::prepare_ingest(
        slot, member, file, Some(stamp.len()), Some(&req.expected_sha256),
    ).map_err(|error| {
        if error.contains("SHA-256") || error.contains("changed before decoding") {
            "The selected inbox GLB SHA-256 or size does not match."
        } else {
            "The selected inbox file must be a readable self-contained GLB within production limits."
        }
    })?;
    let _locks = scope.lock_for_commit(&route)?;
    check_target(&route, slot)?;
    let after = scope
        .open_inbox(member)?
        .metadata()
        .map_err(|_| "Cannot recheck inbox GLB.")?;
    if !same_object(&stamp, &after) {
        return Err("The selected inbox GLB changed during verification.".into());
    }
    let next = route
        .record_ingest_set(&scope.folder, &[(slot, &artifact, bytes.as_slice())])
        .map_err(|_| "Could not publish that GLB into the selected mesh slot.")?;
    Ok(json!({
        "projectId":session, "characterId":req.character_id,
        "revision":next.revision, "stage":STEPS[slot.phase()].0,
        "slot":slot.key(), "artifact":artifact,
        "byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,
        "providerOriginVerified":false,"anatomicalRoleVerified":false,
    }))
}

fn stage_mesh_slot_gltf(root: &Path, session: &str, scope: &Scope, slot: Slot, req: &Request) -> R<Value> {
    let member = inbox_model_path(&req.relative_path, "gltf")?;
    let pins = req.gltf_manifest.clone().ok_or("Provide the exact glTF and sidecar manifest.")?;
    let route = scope.load()?;
    check_target(&route, slot)?;
    let prepared = super::mesh_gltf::PinnedGltf::from_inbox(
        root, member, MESH_SLOT_BYTES, pins, &req.expected_sha256, slot)?;
    let _locks = scope.lock_for_commit(&route)?;
    check_target(&route, slot)?;
    let next = prepared.publish(&route, &scope.folder, slot)?;
    let artifact = next.get(slot).ok_or("Missing saved glTF version.")?;
    Ok(json!({"projectId":session,"characterId":req.character_id,"revision":next.revision,
        "stage":STEPS[slot.phase()].0,"slot":slot.key(),"artifact":artifact,
        "sourceFormat":"gltf","originalSha256":req.expected_sha256,"sourceMemberCount":prepared.member_count(),
        "byteVerification":"sha256Matched","reviewApproved":false,"stageAdvanced":false,
        "providerOriginVerified":false,"anatomicalRoleVerified":false}))
}

fn stage_mesh_slot_fbx(
    root: &Path, session: &str, scope: &Scope, slot: Slot, req: &Request,
) -> R<Value> {
    use super::{FbxSourceSnapshot, STATIC_FBX_BYTES};
    if !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact original FBX SHA-256.".into());
    }
    let member = inbox_model_path(&req.relative_path, "fbx")?;
    let route = scope.load()?;
    check_target(&route, slot)?;
    let snapshot = FbxSourceSnapshot::from_inbox(root, member, STATIC_FBX_BYTES, &req.expected_sha256)?;
    let prepared = snapshot.prepare_mesh()?;
    let _locks = scope.lock_for_commit(&route)?;
    check_target(&route, slot)?;
    snapshot.check_source()?;
    let next = route.publish_prepared_fbx(&scope.folder, slot, prepared)?;
    let artifact = next.get(slot).ok_or("The pending Character mesh is missing.")?;
    Ok(json!({
        "projectId":session, "characterId":req.character_id, "revision":next.revision,
        "stage":STEPS[slot.phase()].0, "slot":slot.key(), "artifact":artifact,
        "sourceFormat":"fbx", "originalSha256":snapshot.original.sha256, "originalBytes":snapshot.original.bytes,
        "byteVerification":"sha256Matched","reviewApproved":false,"stageAdvanced":false,
        "providerOriginVerified":false,"anatomicalRoleVerified":false
    }))
}

fn stage_mesh_slot_obj(
    root: &Path, session: &str, scope: &Scope, slot: Slot, req: &Request,
) -> R<Value> {
    use super::ObjSourceSnapshot;
    let member = inbox_model_path(&req.relative_path, "obj")?;
    let name = member.file_name().and_then(|n| n.to_str()).ok_or("Invalid OBJ basename.")?;
    let manifest = req.obj_manifest.as_ref().ok_or("Provide the exact OBJ and sidecar manifest.")?;
    if !valid_digest(&req.expected_sha256) || manifest.get(name) != Some(&req.expected_sha256) {
        return Err("The manifest must pin the same exact original OBJ SHA-256.".into());
    }
    let route = scope.load()?;
    check_target(&route, slot)?;
    let snapshot = ObjSourceSnapshot::from_inbox(root, member, MESH_SLOT_BYTES, manifest.clone())?;
    let scene = snapshot.scene()?;
    let _locks = scope.lock_for_commit(&route)?;
    check_target(&route, slot)?;
    snapshot.check_input_members()?;
    let next = route.publish_prepared_obj(&scope.folder, slot, &snapshot, scene)?;
    let artifact = next.get(slot).ok_or("The pending Character mesh is missing.")?;
    Ok(json!({
        "projectId":session, "characterId":req.character_id, "revision":next.revision,
        "stage":STEPS[slot.phase()].0, "slot":slot.key(), "artifact":artifact,
        "sourceFormat":"obj", "originalSha256":req.expected_sha256,
        "sourceMemberCount":snapshot.originals().count(),
        "byteVerification":"sha256Matched","reviewApproved":false,"stageAdvanced":false,
        "providerOriginVerified":false,"anatomicalRoleVerified":false
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_mesh_path_has_only_the_inbox_and_a_plain_glb_basename() {
        assert_eq!(
            mesh_path("production-model-inbox/My model.GLB").unwrap(),
            Path::new("production-model-inbox/My model.GLB")
        );
        for bad in [
            "model.glb",
            "Production-model-inbox/model.glb",
            "./production-model-inbox/model.glb",
            "/production-model-inbox/model.glb",
            "production-model-inbox//model.glb",
            "production-model-inbox/sub/model.glb",
            "production-model-inbox/../model.glb",
            "production-model-inbox/..\\model.glb",
            "production-model-inbox/model.fbx",
            "production-model-inbox/model.glb:secret",
            "production-model-inbox/model.glb ",
            "production-model-inbox/https://example.test/model.glb",
        ] {
            assert!(mesh_path(bad).is_err(), "{bad}");
        }
    }
}
