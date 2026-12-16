//! Receive one manually textured GLB for one exact current group. No review,
//! material correspondence, provider connection or generated handoff.
use super::{handoff_inspect::exact_texture_group, list::verify_partition_receipts, *};
use crate::{
    production::{
        mesh_slot_return::{MESH_SLOT_BYTES, mesh_path},
        rig::RigMcpScope,
        staged_return::Scope,
    },
    viewer_inspect::same_object,
};

const STAGE: usize = 9;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TextureReturnStaging {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_partition_sha256: String,
    group: String,
    relative_path: String,
    expected_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
enum GroupStatus {
    Empty,
    Rejected,
    Pending,
    Accepted,
    HistoryFull,
}

fn group_status(route: &Route, slot: Slot) -> GroupStatus {
    if route.return_accepted(slot) {
        GroupStatus::Accepted
    } else if route.get(slot).is_some() {
        GroupStatus::Pending
    } else if route.revision == u64::MAX
        || route.items.get(&slot.key()).is_some_and(|v| v.len() >= 8)
    {
        GroupStatus::HistoryFull
    } else if route.rejected_return(slot).is_some() {
        GroupStatus::Rejected
    } else {
        GroupStatus::Empty
    }
}

pub(crate) fn texture_return_staging(route: &Route, references: &[String]) -> Option<Value> {
    if route.completed != STAGE || route.check_source(references).is_err() {
        return None;
    }
    let run = route.group_run()?;
    Some(json!({
        "tool":"guided_texture_return_stage","revision":route.revision,
        "partitionSha256":run.manifest.sha256,"byteVerification":"notChecked",
        "groups":run.groups.iter().enumerate().map(|(i,g)|
            json!({"group":g.id,"status":group_status(route,Slot::Return(i as u8))})
        ).collect::<Vec<_>>(),
    }))
}

pub(crate) fn stage_texture_return(
    root: &Path,
    project: &str,
    req: TextureReturnStaging,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.character_id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if route.completed != STAGE {
        return Err("Open the active Assembly and head fit stage.".into());
    }
    let (index, run, group) =
        exact_texture_group(&route, &req.group, &req.expected_partition_sha256)?;
    let slot = Slot::Return(index);
    match group_status(&route, slot) {
        GroupStatus::Empty | GroupStatus::Rejected => {}
        GroupStatus::Accepted | GroupStatus::Pending => {
            return Err(
                "The group already has a current texture return; no replacement was made.".into(),
            );
        }
        GroupStatus::HistoryFull => {
            return Err("The group reached its immutable return history limit.".into());
        }
    }
    if !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact GLB SHA-256.".into());
    }
    let member = mesh_path(&req.relative_path)?;
    let binding = Scope::new(
        root,
        project,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &references,
    )?;
    let [inventory, manifest] = verify_partition_receipts(&scope, &route, run)?;
    let group_stamp = scope.verify(&group.model, io::sink(), "group FBX")?;
    let file = binding.open_inbox(member)?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox GLB.")?;
    if stamp.len() == 0 || stamp.len() > MESH_SLOT_BYTES {
        return Err("The selected GLB is empty or exceeds 192 MiB.".into());
    }
    let (artifact, bytes) =
        Route::prepare_ingest(slot, member, file, Some(stamp.len()), Some(&req.expected_sha256))
            .map_err(|error| {
                if error.contains("SHA-256") || error.contains("changed before decoding") {
                    "The selected inbox GLB SHA-256 or size does not match."
                } else if error.contains("embedded Base Color") {
                    "The selected GLB needs embedded Base Color used by its mesh."
                } else {
                    "The selected inbox file must be a readable self-contained GLB within production limits."
                }
            })?;

    // External inputs and receipt bytes are checked before either lease. Pin
    // their file identity and the entire scoped route under both leases.
    let _guards = binding.lock_for_commit(&route)?;
    scope.recheck(
        &references,
        &route,
        &[inventory, manifest, (&group.model, group_stamp)],
    )?;
    let after = binding
        .open_inbox(member)?
        .metadata()
        .map_err(|_| "Cannot recheck inbox GLB.")?;
    if !same_object(&stamp, &after) {
        return Err("The selected inbox GLB changed during verification.".into());
    }
    let next = route
        .record_ingest_set(&binding.folder, &[(slot, &artifact, bytes.as_slice())])
        .map_err(|_| "Could not publish a pending GLB for the selected group.")?;
    Ok(json!({
        "projectId":project,"characterId":req.character_id,"revision":next.revision,
        "currentStepKey":STEPS[STAGE].0,"group":group.id,"partitionSha256":run.manifest.sha256,
        "status":"pending","artifact":{
            "sha256":artifact.sha256,"bytes":artifact.bytes,"format":artifact.extension,
            "triangles":artifact.triangles,
        },
        "byteVerification":"sha256Matched","reviewApproved":false,"stageAdvanced":false,
        "geometryMatchVerified":false,
    }))
}
