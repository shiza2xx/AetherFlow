//! Receive one manually textured GLB for one exact current group. No review,
//! material correspondence, provider connection or generated handoff.
use super::{handoff_inspect::exact_texture_group, list::verify_partition_receipts, *};
use crate::{
    production::{
        mesh_pair_return::receipt_for,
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
        "tool":"guided_texture_return_stage","batchTool":"guided_texture_return_batch_stage","revision":route.revision,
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

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TextureReturnBatch {
    project_id:String, character_id:String, expected_revision:u64, expected_partition_sha256:String,
    returns:Vec<TextureReturnMember>,
    idempotency_key:Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextureReturnMember {
    group:String, relative_path:String, expected_sha256:String,
}

fn return_batch_result(project:&str, req:&TextureReturnBatch, revision:u64, rows:Vec<Value>)->Value{
    json!({"projectId":project,"characterId":req.character_id,"revision":revision,
        "currentStepKey":STEPS[STAGE].0,"partitionSha256":req.expected_partition_sha256,
        "status":"pending","returns":rows,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"geometryMatchVerified":false})
}

fn return_row(group:&str, asset:&Artifact)->Value{
    json!({"group":group,"sha256":asset.sha256,"bytes":asset.bytes,"format":asset.extension,
        "triangles":asset.triangles})
}

pub(crate) fn stage_texture_return_batch(root:&Path,project:&str,req:TextureReturnBatch)->R<Value>{
    const BATCH_BYTES:u64 = 256 * 1024 * 1024;
    if req.project_id!=project {
        return Err("The requested project does not match this session.".into());
    }
    if !(2..=8).contains(&req.returns.len()){
        return Err("Select between two and eight distinct group returns.".into());
    }
    let receipt = receipt_for(req.idempotency_key.as_deref(), req.expected_revision, &("texture-return-batch-v1", &req))?;
    if let Some(exact) = &receipt {
        let current = RigMcpScope::new(root,project,&req.character_id,exact.published_revision)?;
        if let Ok((references, route)) = current.load() {
            if route.mesh_pair_receipt.is_some() {
                if route.mesh_pair_receipt.as_ref() != Some(exact) {
                    return Err("The exact texture-return retry does not match the saved request.".into());
                }
                if route.completed != STAGE {
                    return Err("The saved texture returns are no longer pending in Assembly and head fit.".into());
                }
                let binding=Scope::new(root,project,&req.project_id,&req.character_id,route.revision,&references)?;
                let _guards=binding.lock_for_commit(&route)?;
                let run=route.group_run().filter(|r|r.manifest.sha256==req.expected_partition_sha256)
                    .ok_or("The active texture partition changed.")?;
                let mut seals=verify_partition_receipts(&current,&route,run)?.to_vec();
                let mut rows=Vec::with_capacity(req.returns.len());
                for row in &req.returns {
                    let (index,_,group)=exact_texture_group(&route,&row.group,&req.expected_partition_sha256)?;
                    let slot=Slot::Return(index);
                    let asset=route.get(slot).ok_or("A saved texture return is missing.")?;
                    let file=mesh_path(&row.relative_path)?.file_name().and_then(|name|name.to_str())
                        .ok_or("Invalid saved texture-return original name.")?;
                    if !matches!(group_status(&route,slot),GroupStatus::Pending)
                        || asset.sha256!=row.expected_sha256 || asset.original!=file {
                        return Err("The saved texture return does not match the pending request.".into());
                    }
                    seals.push((&group.model,current.verify(&group.model,io::sink(),"group FBX")?));
                    seals.push((asset,current.verify(asset,io::sink(),"saved texture return")?));
                    rows.push(return_row(&row.group,asset));
                }
                current.recheck(&references,&route,&seals)?;
                return Ok(return_batch_result(project,&req,route.revision,rows));
            }
        }
    }
    let bound=RigMcpScope::new(root,project,&req.character_id,req.expected_revision)?;
    let (references,route)=bound.load()?;
    if route.completed!=STAGE {
        return Err("Open the active Assembly and head fit stage.".into());
    }
    let binding=Scope::new(root,project,&req.project_id,&req.character_id,req.expected_revision,&references)?;
    let run=route.group_run().filter(|r|r.manifest.sha256==req.expected_partition_sha256)
        .ok_or("The active texture partition changed. Read guided_workflow_get again.")?;
    let mut receipts=verify_partition_receipts(&bound,&route,run)?.to_vec();
    let mut groups=BTreeSet::new();
    let mut paths=BTreeSet::new();
    let mut total=0u64;
    let mut inputs=Vec::with_capacity(req.returns.len());
    for row in &req.returns {
        let (index,_,group)=exact_texture_group(&route,&row.group,&req.expected_partition_sha256)?;
        let slot=Slot::Return(index);
        let member=mesh_path(&row.relative_path)?;
        if !groups.insert(index) || !paths.insert(member) {
            return Err("Each group and inbox file must be selected at most once.".into());
        }
        if !matches!(group_status(&route,slot),GroupStatus::Empty|GroupStatus::Rejected){
            return Err(format!("Group {} cannot take a new return. No replacement was made.",group.id));
        }
        if !valid_digest(&row.expected_sha256){return Err("Supply the exact GLB SHA-256 for every group.".into());}
        let file=binding.open_inbox(member)?;
        let meta=file.metadata().map_err(|_|"Cannot inspect inbox GLB.")?;
        if meta.len()==0 || meta.len()>MESH_SLOT_BYTES {
            return Err("A selected GLB is empty or exceeds 192 MiB.".into());
        }
        total=total.checked_add(meta.len()).filter(|v|*v<=BATCH_BYTES)
            .ok_or("The selected group batch exceeds 256 MiB.")?;
        receipts.push((&group.model,bound.verify(&group.model,io::sink(),"group FBX")?));
        inputs.push((row,slot,member,file,meta));
    }
    let mut prepared=Vec::with_capacity(inputs.len());
    for (row,slot,member,file,meta) in inputs {
        let (artifact,bytes)=Route::prepare_ingest(slot,member,file,Some(meta.len()),Some(&row.expected_sha256))
            .map_err(|_| format!("Group {} needs the exact readable self-contained GLB bytes with embedded Base Color.",row.group))?;
        prepared.push((row,slot,member,meta,artifact,bytes));
    }
    let _guards=binding.lock_for_commit(&route)?;
    bound.recheck(&references,&route,&receipts)?;
    for (_,_,member,meta,_,_) in &prepared {
        let after=binding.open_inbox(member)?.metadata().map_err(|_|"Cannot recheck inbox GLB.")?;
        if !same_object(meta,&after){return Err("A selected inbox GLB changed during batch verification.".into());}
    }
    let inputs=prepared.iter().map(|(_,slot,_,_,a,b)|(*slot,a,b.as_slice())).collect::<Vec<_>>();
    let mut publication=route.clone();
    publication.mesh_pair_receipt=receipt;
    let next=publication.record_ingest_set(&binding.folder,&inputs)
        .map_err(|_|"Could not publish the selected batch of pending GLBs.")?;
    Ok(return_batch_result(project,&req,next.revision,
        prepared.iter().map(|(row,_,_,_,asset,_)|return_row(&row.group,asset)).collect()))
}
