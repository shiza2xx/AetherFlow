//! Inspect current handoff inputs or materialize one exact texture group.
use super::*;
use crate::production::view_pairing::{
    DepthPairState, SOURCE_UNVERIFIED, color_for_depth, recheck_view_sources, verified_view_sources,
};
use crate::production::{manual_view_prompts::ViewPromptScope, rig::RigMcpScope};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HandoffInspection {
    project_id: String,
    id: String,
    expected_revision: u64,
    group: Option<String>,
    #[serde(default)]
    all_groups: bool,
    expected_partition_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HandoffPreparation {
    project_id: String,
    id: String,
    expected_revision: u64,
    group: Option<String>,
    #[serde(default)]
    all_groups: bool,
    expected_partition_sha256: String,
}

pub(super) fn exact_texture_group<'a>(
    route: &'a Route,
    group: &str,
    partition: &str,
) -> R<(u8, &'a GroupRun, &'a Group)> {
    if !group_id(group) || !valid_digest(partition) {
        return Err(
            "Use an exact group key and partition SHA-256 from guided_workflow_get.".into(),
        );
    }
    let run = route
        .group_run()
        .filter(|run| run.manifest.sha256 == partition)
        .ok_or("The active texture partition changed. Read guided_workflow_get again.")?;
    let (i, group) = run
        .groups
        .iter()
        .enumerate()
        .find(|(_, g)| g.id == group)
        .ok_or("Choose an exact group in the active texture partition.")?;
    Ok((i as u8, run, group))
}

pub(in crate::production) fn texture_binding<'a>(
    scope: &RigMcpScope<'_>,
    route: &'a Route,
    run: &'a GroupRun,
) -> R<Vec<(&'a Artifact, fs::Metadata)>> {
    let mut stamps = list::verify_partition_receipts(scope, route, run)?.to_vec();
    for a in route.group_sources()? {
        stamps.push((a, scope.verify(a, io::sink(), "segmented source GLB")?));
    }
    Ok(stamps)
}

pub(crate) fn prepare_handoff(root: &Path, project: &str, req: HandoffPreparation) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if route.completed != 8 {
        return Err(
            "This handoff preparation requires the active Prepare texture references stage.".into(),
        );
    }
    match (req.group.as_deref(),req.all_groups) {
        (None,true)=>return prepare_handoff_batch(root,project,&req,&scope,&references,&route),
        (Some(_),true)=>return Err("Choose one group or explicitly set allGroups, not both.".into()),
        (None,false)=>return Err("Choose an exact group or explicitly set allGroups.".into()),
        (Some(_),false)=>(),
    }
    let (index, run, group) =
        exact_texture_group(&route, req.group.as_deref().unwrap(), &req.expected_partition_sha256)?;
    let approved = |face| {
        let slot = Slot::Texture(index, face);
        route
            .get(slot)
            .filter(|_| route.texture_accepted(slot))
            .ok_or_else(|| {
                format!(
                    "Accept {} before preparing the group package.",
                    route.slot_label(slot)
                )
            })
    };
    let members = [
        ("group-model", &group.model),
        ("front-paint", approved(Face::Front)?),
        ("back-paint", approved(Face::Back)?),
    ];
    let stamps = texture_binding(&scope, &route, run)?;
    let prompts = ViewPromptScope {
        root: root.to_owned(),
        project: project.to_owned(),
        card: req.id.clone(),
        revision: route.revision,
        source: references.clone(),
        texture_group: Some(group.id.clone()),
    };
    // The desktop's existing writer holds the same catalog and route guards
    // as direct review. Recheck the saved binding before publishing or reusing
    // a package, not just before taking those guards.
    let (package, _guards) = prompts
        .prepare_texture_group_package_with(index, &run.manifest.sha256, None, || {
            scope.recheck(&references, &route, &stamps)
        })
        .map_err(|_| "Could not verify or prepare the local texture package. Use guided_handoff_inspect to check its inputs and package. No package was replaced.")?;
    let directory = package
        .directory
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or("The verified package directory is not project-relative.")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let files = members.into_iter().zip(&package.files)
        .map(|((role, a), (name, _))| {
            json!({"role":role,"name":name,"sha256":a.sha256,"bytes":a.bytes,"format":a.extension})
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[8].0,"group":group.id,"partitionSha256":run.manifest.sha256,
        "localPackage":{"status":"verified","directory":directory,"lineage":package.lineage,"files":files},
        "deliveryVerification":"notChecked","stageAdvanced":false,
    }))
}

fn prepare_handoff_batch(
    root:&Path, project:&str, req:&HandoffPreparation, scope:&RigMcpScope<'_>,
    references:&[String], route:&Route,
)->R<Value>{
    if !valid_digest(&req.expected_partition_sha256){
        return Err("Use the exact active partition SHA-256 from guided_workflow_get.".into());
    }
    let run=route.group_run().filter(|r|r.manifest.sha256==req.expected_partition_sha256)
        .ok_or("The active texture partition changed. Read guided_workflow_get again.")?;
    if run.groups.is_empty(){return Err("There are no saved texture groups in this partition.".into());}
    let keys=run.groups.iter().map(|g|g.id.clone()).collect::<Vec<_>>();
    let (_, failures)=inspect_texture_groups(root,project,&req.id,req.expected_revision,
        &req.expected_partition_sha256,&keys)?;
    if !failures.is_empty(){
        return Err(format!("No packages were prepared. Review or inspect the blocked texture groups: {}.",failures.join(", ")));
    }
    scope.recheck(references,route,&[])?;
    let mut results=Vec::with_capacity(keys.len());
    for group in &keys{
        match prepare_handoff(root,project,HandoffPreparation{
            project_id:req.project_id.clone(),id:req.id.clone(),group:Some(group.clone()),all_groups:false,
            expected_revision:req.expected_revision,expected_partition_sha256:req.expected_partition_sha256.clone(),
        }){
            Ok(result)=>results.push(result),
            Err(e)=>{
                return Ok(json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,
                    "partitionSha256":run.manifest.sha256,"status":"interrupted","failedGroup":group,
                    "reason":e,"verifiedCount":results.len(),"groupCount":keys.len(),
                    "groups":results,"deliveryVerification":"notChecked","stageAdvanced":false}));
            }
        }
    }
    Ok(json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[8].0,"partitionSha256":run.manifest.sha256,"status":"verified",
        "verifiedCount":results.len(),"groupCount":keys.len(),"groups":results,
        "deliveryVerification":"notChecked","stageAdvanced":false}))
}

// Match the actual preparation gate. A checked missing output is ready for
// preparation; a damaged existing output must not be overwritten.
fn inspect_texture_groups(
    root: &Path, project: &str, id: &str, revision: u64, partition: &str, keys: &[String],
) -> R<(Vec<Value>, Vec<String>)> {
    let mut results = Vec::with_capacity(keys.len());
    let mut blocked = Vec::new();
    for group in keys {
        let check = inspect_handoff(root, project, HandoffInspection {
            project_id: project.into(), id: id.into(), expected_revision: revision,
            group: Some(group.clone()), all_groups: false,
            expected_partition_sha256: Some(partition.into()),
        })?;
        let status = check["localPackage"]["status"].as_str().unwrap_or("notChecked");
        if check["inputsReady"] != true || !matches!(status, "missing" | "verified") {
            blocked.push(group.clone());
        }
        results.push(check);
    }
    Ok((results, blocked))
}

pub(crate) fn inspect_handoff(root: &Path, project: &str, req: HandoffInspection) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if req.all_groups {
        if req.group.is_some() {
            return Err("Choose one group or explicitly set allGroups, not both.".into());
        }
        if route.completed != 8 {
            return Err("Batch inspection requires the active Prepare texture references stage.".into());
        }
        let partition = req.expected_partition_sha256.as_deref().filter(|v| valid_digest(v))
            .ok_or("Use the exact active partition SHA-256 from guided_workflow_get.")?;
        let run = route.group_run().filter(|r| r.manifest.sha256 == partition)
            .ok_or("The active texture partition changed. Read guided_workflow_get again.")?;
        if run.groups.is_empty() {
            return Err("There are no saved texture groups in this partition.".into());
        }
        let keys = run.groups.iter().map(|g| g.id.clone()).collect::<Vec<_>>();
        let (groups, blocked) = inspect_texture_groups(root, project, &req.id, route.revision, partition, &keys)?;
        scope.recheck(&references, &route, &[])?;
        let mut result = json!({"projectId":project,"characterId":req.id,
            "workflowRevision":route.revision,"currentStepKey":STEPS[8].0,
            "partitionSha256":partition,"readyForPreparation":blocked.is_empty(),
            "blockedGroupKeys":blocked,"groups":groups,"groupCount":keys.len(),
            "deliveryVerification":"notChecked","stageAdvanced":false});
        if blocked.is_empty() {
            result["batchPrepare"] = json!({"tool":"guided_handoff_prepare","arguments":{
                "projectId":project,"id":req.id,"expectedRevision":route.revision,
                "expectedPartitionSha256":partition,"allGroups":true}});
        }
        if let Some(pins) = verified_delivery_pins(result["groups"].as_array().ok_or("Missing group status.")?) {
            let receipt = batch_delivery_receipt(project,&req.id,route.revision,partition,&pins)?;
            result["batchDirectoryExport"] = json!({"tool":"guided_handoff_export_directory","arguments":{
                "mode":"texture-groups","projectId":project,"id":req.id,"expectedRevision":route.revision,
                "expectedPartitionSha256":partition,"expectedReceiptSha256":receipt}});
        }
        return Ok(result);
    }
    if let Some(inputs) = early_handoff_slots(route.completed) {
        if req.group.is_some() || req.expected_partition_sha256.is_some() {
            return Err("Do not supply a texture group or partition for an early handoff.".into());
        }
        let relative = Path::new("characters").join(&req.id);
        let mut blockers = Vec::new();
        let mut files = Vec::new();
        let mut stamps = Vec::new();
        for slot in inputs {
            let key = slot.key();
            let (verification, artifact) = match route.get(slot) {
                Some(a) => match scope.verify(a, io::sink(), &key) {
                    Ok(stamp) => {
                        stamps.push((a, stamp));
                        (
                            "sha256Matched",
                            json!({"sha256":a.sha256,"bytes":a.bytes,"format":a.extension}),
                        )
                    }
                    Err(_) => {
                        let missing =
                            matches!(crate::projects::checked(root, &a.path(&relative)), Ok(None));
                        let (code, message) = if missing {
                            ("missing", "The registered input file is missing.")
                        } else {
                            (
                                "unverified",
                                "The registered input is unsafe or does not match its saved bytes.",
                            )
                        };
                        blockers.push(json!({"slot":key,"code":code,"message":message}));
                        (
                            if missing {
                                "notAvailable"
                            } else {
                                "unverified"
                            },
                            Value::Null,
                        )
                    }
                },
                None => {
                    blockers.push(json!({"slot":key,"code":"missing","message":"No current input is registered in this slot."}));
                    ("notAvailable", Value::Null)
                }
            };
            files.push(
                json!({"role":key,"slot":key,"byteVerification":verification,"artifact":artifact}),
            );
        }
        if route.completed == 3 {
            // Byte integrity and exact Color/Depth pairing are separate. A
            // healthy legacy map is still not eligible for a fresh handoff.
            let matched = files
                .iter()
                .filter(|row| row["byteVerification"] == "sha256Matched")
                .filter_map(|row| row["slot"].as_str().map(str::to_owned))
                .collect::<std::collections::BTreeSet<_>>();
            for row in &mut files {
                let Some(slot) = row["slot"].as_str().and_then(slot_for) else {
                    continue;
                };
                let Some(color) = color_for_depth(slot) else {
                    continue;
                };
                let pair = route.depth_pair_state(slot, None);
                let parent_unverified =
                    pair == DepthPairState::Matched && !matched.contains(&color.key());
                let code = if parent_unverified {
                    "depthParentUnverified"
                } else {
                    pair.code()
                };
                row["depthPairing"] = json!({"status":code,"colorSlot":color.key()});
                if parent_unverified
                    || !matches!(pair, DepthPairState::Matched | DepthPairState::MissingDepth)
                {
                    let message = if parent_unverified {
                        "The matching Color file could not be verified."
                    } else {
                        pair.label()
                    };
                    blockers.push(json!({"slot":slot.key(),"code":code,"message":message}));
                }
            }
        }
        if route.completed == 3 {
            let views = ViewPromptScope {
                root: root.to_owned(),
                project: project.into(),
                card: req.id.clone(),
                revision: route.revision,
                source: references.clone(),
                texture_group: None,
            };
            let native = views.scope()?;
            let source = verified_view_sources(&native, &req.id, &references);
            scope.recheck(&references, &route, &stamps)?;
            if source
                .and_then(|sealed| recheck_view_sources(&native, &sealed))
                .is_err()
            {
                blockers.push(json!({
                    "role":"sourceArtwork","code":"sourceUnverified","message":SOURCE_UNVERIFIED
                }));
            }
        } else {
            scope.recheck(&references, &route, &stamps)?;
        }
        let mut result=json!({
            "projectId":project,"characterId":req.id,"workflowRevision":route.revision,
            "currentStepKey":STEPS[route.completed].0,"inputsReady":blockers.is_empty(),
            "localPackage":{"status":"notChecked"},"deliveryVerification":"notChecked",
            "files":files,"blockers":blockers,
        });
        if blockers.is_empty(){
            let args=crate::production::early_handoff_directory::prepare_arguments(project,&req.id,&route,&references)?;
            result["directoryExport"]=json!({"tool":"guided_handoff_export_directory","arguments":args});
            if route.completed==3 {
                let mut zip=args;
                zip["mode"]=json!("depth-archives");
                result["depthArchivePrepare"]=json!({"tool":"guided_handoff_archive_prepare","arguments":zip});
            } else if route.completed==5 {
                let mut zip=args;
                zip["mode"]=json!("segmentation-archive");
                result["segmentationArchivePrepare"]=json!({"tool":"guided_handoff_archive_prepare","arguments":zip});
            }
        }
        return Ok(result);
    }
    if route.completed != 8 {
        return Err(
            "This handoff inspection requires the active Prepare texture references stage or an early mesh handoff.".into(),
        );
    }
    let (Some(group_key), Some(partition_sha)) = (
        req.group.as_deref(),
        req.expected_partition_sha256.as_deref(),
    ) else {
        return Err(
            "Use an exact group key and partition SHA-256 from guided_workflow_get.".into(),
        );
    };
    let (i, run, group) = exact_texture_group(&route, group_key, partition_sha)?;
    let mut stamps = texture_binding(&scope, &route, run)?;
    let mut blockers = Vec::new();
    let mut files = Vec::new();
    let paint = |role, face| {
        let slot = Slot::Texture(i, face);
        let candidate = route.get(slot);
        let (state, why) = if route.texture_accepted(slot) {
            ("accepted", "")
        } else if candidate.is_some() {
            (
                "pending",
                "Accept the current paint reference before packaging.",
            )
        } else if route.rejected_texture(slot).is_some() {
            ("rejected", "This paint reference was returned for changes.")
        } else {
            ("missing", "Import a paint reference for this face.")
        };
        (role, Some(slot), candidate, state, why)
    };
    for (role, slot, a, state, why) in [
        ("group-model", None, Some(&group.model), "registered", ""),
        paint("front-paint", Face::Front),
        paint("back-paint", Face::Back),
    ] {
        let (integrity, artifact) = match a {
            Some(a) => match scope.verify(a, io::sink(), role) {
                Ok(stamp) => {
                    stamps.push((a, stamp));
                    (
                        "sha256Matched",
                        json!({"sha256":a.sha256,"bytes":a.bytes,"format":a.extension}),
                    )
                }
                Err(_) => {
                    blockers.push(json!({"role":role,"code":"unverified","message":"The registered file is missing, unsafe or does not match its saved bytes."}));
                    ("unverified", Value::Null)
                }
            },
            None => ("notAvailable", Value::Null),
        };
        if !why.is_empty() {
            blockers.push(json!({"role":role,"code":state,"message":why}));
        }
        files.push(
            json!({"role":role,"slot":slot.map(Slot::key),"reviewStatus":state,
            "byteVerification":integrity,"artifact":artifact}),
        );
    }
    let mut local_package = json!({"status":"notChecked"});
    if blockers.is_empty() {
        let prompts = ViewPromptScope {
            root: root.to_owned(),
            project: project.to_owned(),
            card: req.id.clone(),
            revision: route.revision,
            source: references.clone(),
            texture_group: Some(group.id.clone()),
        };
        match prompts.inspect_texture_package(&route, i, &group.id, &run.manifest.sha256) {
            Ok(package) => local_package = serde_json::to_value(package).map_err(err)?,
            Err(_) => blockers.push(json!({"role":"context","code":"unverified",
                "message":"The source artwork, accepted same-part views or group projection guides could not be verified."})),
        }
    }
    scope.recheck(&references, &route, &stamps)?;
    let mut out=json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[8].0,"group":group.id,"groupName":group.name,
        "source":group.source,"partitionSha256":run.manifest.sha256,
        "inputsReady":blockers.is_empty(),"localPackage":local_package,"deliveryVerification":"notChecked",
        "files":files,"blockers":blockers});
    if blockers.is_empty() && local_package["status"]=="verified"{
        out["textureDirectoryExport"]=json!({"tool":"guided_handoff_export_directory","arguments":{
            "projectId":project,"id":req.id,"expectedRevision":route.revision,"mode":"texture-group",
            "group":group.id,"expectedPartitionSha256":run.manifest.sha256,"expectedReceiptSha256":local_package["lineage"]}});
        out["textureArchivePrepare"]=json!({"tool":"guided_handoff_archive_prepare","arguments":{
            "projectId":project,"id":req.id,"expectedRevision":route.revision,"mode":"texture-archive",
            "group":group.id,"expectedPartitionSha256":run.manifest.sha256,"expectedReceiptSha256":local_package["lineage"]}});
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct TextureArchivePreparation {
    project_id:String,id:String,expected_revision:u64,group:String,
    expected_partition_sha256:String,expected_receipt_sha256:String,
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct TextureDeliveryBatch {
    project_id:String,id:String,expected_revision:u64,
    expected_partition_sha256:String,expected_receipt_sha256:String,
}

fn verified_delivery_pins(rows:&[Value])->Option<Vec<(&str,&str)>>{
    rows.iter().map(|row|{
        if row["inputsReady"]!=true || row["localPackage"]["status"]!="verified" {return None;}
        Some((row["group"].as_str()?,row["localPackage"]["lineage"].as_str()?))
    }).collect()
}

fn batch_delivery_receipt(project:&str,id:&str,revision:u64,partition:&str,pins:&[(&str,&str)])->R<String>{
    serde_json::to_vec(&json!({"kind":"stage9-texture-batch-receipt","projectId":project,"id":id,
        "revision":revision,"partition":partition,"orderedGroups":pins}))
        .map(|bytes|digest(&bytes)).map_err(err)
}

pub(crate) fn export_texture_group_batch(root:&Path,project:&str,req:TextureDeliveryBatch)->R<Value>{
    if req.project_id!=project || !valid_digest(&req.expected_receipt_sha256) {
        return Err("Use this project and the verified texture batch receipt.".into());
    }
    let checked=inspect_handoff(root,project,HandoffInspection{project_id:project.into(),id:req.id.clone(),
        expected_revision:req.expected_revision,group:None,all_groups:true,
        expected_partition_sha256:Some(req.expected_partition_sha256.clone())})?;
    let rows=checked["groups"].as_array().ok_or("Missing group status.")?;
    let pins=verified_delivery_pins(rows).ok_or("Verify every prepared texture group before exporting. No group was exported.")?;
    let receipt=batch_delivery_receipt(project,&req.id,req.expected_revision,&req.expected_partition_sha256,&pins)?;
    if receipt!=req.expected_receipt_sha256 {
        return Err("The exact batch delivery receipt changed. Inspect all groups again.".into());
    }
    let mut delivered=Vec::with_capacity(pins.len());
    for (group,lineage) in &pins {
        match export_texture_group(root,project,TextureArchivePreparation{project_id:project.into(),
            id:req.id.clone(),expected_revision:req.expected_revision, group:(*group).into(),
            expected_partition_sha256:req.expected_partition_sha256.clone(),expected_receipt_sha256:(*lineage).into()}) {
            Ok(row)=>delivered.push(row),
            Err(reason)=>return Ok(json!({"projectId":project,"characterId":req.id,
                "workflowRevision":req.expected_revision,"batchReceiptSha256":receipt,"status":"interrupted",
                "failedGroup":group,"reason":reason,"verifiedCount":delivered.len(),"groupCount":pins.len(),
                "groups":delivered,"stageAdvanced":false,"uploaded":false})),
        }
    }
    Ok(json!({"projectId":project,"characterId":req.id,"workflowRevision":req.expected_revision,
        "batchReceiptSha256":receipt,"status":"verified","verifiedCount":delivered.len(),"groupCount":pins.len(),
        "groups":delivered,"stageAdvanced":false,"uploaded":false}))
}

pub(crate) fn export_texture_group(root:&Path, project:&str, req:TextureArchivePreparation)->R<Value>{
    use crate::production::manual_view_prompts::TextureCopyTarget;
    if req.project_id != project || !valid_digest(&req.expected_receipt_sha256) {
        return Err("Use this project and the exact verified group package lineage.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if route.completed != 8 {
        return Err("The exact active Texture references stage is required.".into());
    }
    let (index, run, group) = exact_texture_group(&route, &req.group, &req.expected_partition_sha256)?;
    let target = TextureCopyTarget {
        scope: ViewPromptScope { root:root.into(), project:project.into(), card:req.id, revision:route.revision,
            source:references, texture_group:Some(group.id.clone()) },
        index, partition:run.manifest.sha256.clone(), lineage:req.expected_receipt_sha256,
    };
    target.verify()?.export_managed()
}

pub(crate) fn prepare_texture_archive(root:&Path,project:&str,req:TextureArchivePreparation)->R<Value>{
    use crate::{production::early_handoff_directory::write_exact_archive,projects};
    use std::io::Write;
    const LEAF:&str="texture-group.zip";
    if req.project_id!=project||!valid_digest(&req.expected_receipt_sha256) {
        return Err("Use this project and the exact verified group package lineage.".into());
    }
    let scope=RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (references,route)=scope.load()?;
    if route.completed!=8 {return Err("The exact active Texture references stage is required.".into());}
    let (i,run,group)=exact_texture_group(&route,&req.group,&req.expected_partition_sha256)?;
    let approved=|face|{
        let slot=Slot::Texture(i,face);
        route.get(slot).filter(|_|route.texture_accepted(slot)).ok_or("Accept both current paint references first.")
    };
    let front=approved(Face::Front)?;let back=approved(Face::Back)?;
    let members=vec![(format!("{}.fbx",group.id),&group.model),
        (format!("front-paint-reference.{}",front.extension),front),(format!("back-paint-reference.{}",back.extension),back)];
    let mut stamps=texture_binding(&scope,&route,run)?;
    for (name,a) in &members {stamps.push((*a,scope.verify(a,io::sink(),name)?));}
    let check=||scope.recheck(&references,&route,&stamps);
    let prompts=ViewPromptScope{root:root.into(),project:project.into(),card:req.id.clone(),revision:route.revision,
        source:references.clone(),texture_group:Some(group.id.clone())};
    let (package,_guards)=prompts.prepare_texture_group_package_with(i,&run.manifest.sha256,Some(&req.expected_receipt_sha256),check)
        .map_err(|_|"Prepare the exact texture group folder first; a missing or changed package is not replaced.")?;
    let card=Path::new("characters").join(&req.id);
    let (_,package_reads)=projects::capture_project_reads(root,||{
        for ((_,a),(_,file)) in members.iter().zip(&package.files){
            let sub=file.strip_prefix(root).map_err(err)?;
            let (bytes,sha)=projects::stream(projects::open_regular_member(root,sub)?,io::sink(),a.bytes)?;
            if bytes!=a.bytes||sha!=a.sha256{return Err("The verified texture folder no longer contains its exact approved input bytes.".into());}
        }
        Ok(())
    })?;
    let parent=root.join(&card).join("texture-group-archives");
    owned_dir(&parent,true)?;
    let work=tempfile::Builder::new().prefix(".texture-archive-").tempdir_in(&parent).map_err(err)?;
    let parent_stamp=fs::symlink_metadata(&parent).map_err(err)?;
    let (bytes,sha)=write_exact_archive(root,&scope,work.path(),LEAF,&members)?;
    let files=members.iter().map(|(name,a)|json!({"name":name,"bytes":a.bytes,"sha256":a.sha256})).collect::<Vec<_>>();
    let manifest=serde_json::to_vec_pretty(&json!({"format":1,"kind":"character-texture-group-zip","group":group.id,
        "partitionSha256":run.manifest.sha256,"sourcePackageLineage":package.lineage,
        "archive":{"name":LEAF,"bytes":bytes,"sha256":sha},"members":files})).map_err(err)?;
    let receipt=digest(&manifest);
    let directory=parent.join(&receipt);let rel=directory.strip_prefix(root).map_err(err)?;
    let verify=|folder:&Path|->R<()>{
        let relative=folder.strip_prefix(root).map_err(err)?;
        if projects::directory(folder)?!=folder || fs::read_dir(folder).map_err(err)?.count()!=2 {
            return Err("The existing texture archive folder is not exact; no files were overwritten.".into());
        }
        for (name,size,expected) in [(LEAF,bytes,sha.as_str()),("handoff.json",manifest.len() as u64,receipt.as_str())]{
            let (actual,hash)=projects::stream(projects::open_regular_member(root,&relative.join(name))?,io::sink(),size)?;
            if actual!=size||hash!=expected {return Err("The existing texture archive changed; no files were overwritten.".into());}
        }
        Ok(())
    };
    let existed=projects::checked(root,rel)?.is_some();
    if !existed{
        fs::OpenOptions::new().create_new(true).write(true).open(work.path().join("handoff.json"))
            .and_then(|mut f|{f.write_all(&manifest)?;f.sync_all()}).map_err(err)?;
        verify(work.path())?;
        check()?;package_reads.recheck(root)?;
        crate::production::manual_view_prompts::publish_reference_folder_checked(work.path(),&directory,&parent_stamp).map_err(err)?;
        sync_dir(&parent);
    }
    verify(&directory)?;check()?;package_reads.recheck(root)?;
    let folder=rel.to_str().ok_or("Invalid texture archive path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,"group":group.id,
        "receiptSha256":receipt,"packageDirectory":folder,"archive":{"name":LEAF,"bytes":bytes,"sha256":sha,"members":files},
        "status":if existed{"already-intact"}else{"materialized-exact"},"stageAdvanced":false,"startsBlender":false,"uploaded":false}))
}
