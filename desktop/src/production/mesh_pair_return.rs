//! Native return of an initial or segmented mesh pair; neither provider nor ZIP support.
use super::staged_return::{Scope, plain_basename};
use super::{Artifact, MAX_MODEL, Part, R, Route, STEPS, Slot, valid_digest};
use crate::viewer_inspect::same_object;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub(crate) const MESH_PAIR_BYTES: u64 = 192 * 1024 * 1024;
pub(super) const INBOX: &str = "production-model-inbox";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    #[serde(default)]
    expected_stage: MeshPairStage,
    head: Input,
    body: Input,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum MeshPairStage {
    #[default]
    ReceiveMesh,
    ReceiveSegments,
}

impl MeshPairStage {
    fn segmented(self) -> bool { matches!(self, Self::ReceiveSegments) }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    file_name: String,
    expected_sha256: String,
    #[serde(default)]
    obj_manifest: Option<BTreeMap<String, String>>,
}

fn glb_name(name: &str) -> R<&Path> {
    let file = plain_basename(name)
        .ok_or("Use a plain file name from this project's production-model-inbox.")?;
    if !file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
    {
        return Err(
            "Choose self-contained GLB files; ZIP and other formats are not supported.".into(),
        );
    }
    Ok(file)
}

pub(crate) fn stage_mesh_pair(root: &Path, session: &str, req: Request) -> R<Value> {
    let scope = Scope::new(
        root,
        session,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )?;
    if !valid_digest(&req.head.expected_sha256) || !valid_digest(&req.body.expected_sha256) {
        return Err("Supply exact SHA-256 values for both original mesh files.".into());
    }
    if req.head.expected_sha256 == req.body.expected_sha256 {
        return Err("Head and body must be distinct mesh files.".into());
    }
    let segmented = req.expected_stage.segmented();
    let uses = |input: &Input, format: &str| {
        Path::new(&input.file_name).extension().is_some_and(|e| e.eq_ignore_ascii_case(format))
    };
    if (&req.head.obj_manifest).is_some() && !uses(&req.head, "obj")
        || (&req.body.obj_manifest).is_some() && !uses(&req.body, "obj")
    {
        return Err("An OBJ manifest is only accepted for its matching loose OBJ input.".into());
    }
    match (uses(&req.head, "obj"), uses(&req.body, "obj")) {
        (true,true) => return stage_obj_pair(root,session,&scope,&req),
        (true,false) if uses(&req.body,"fbx") => return stage_obj_fbx_pair(root,session,&scope,&req,Part::Head),
        (true,false) => return stage_obj_glb_pair(root, session, &scope, &req, Part::Head),
        (false,true) if uses(&req.head,"fbx") => return stage_obj_fbx_pair(root,session,&scope,&req,Part::Body),
        (false,true) => return stage_obj_glb_pair(root, session, &scope, &req, Part::Body),
        (false,false) => {}
    }
    let is_fbx = |input: &Input| {
        Path::new(&input.file_name).extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx"))
    };
    match (is_fbx(&req.head), is_fbx(&req.body)) {
        (true, true) => return stage_fbx_pair(root, session, &scope, &req),
        (true, false) => return stage_mixed_pair(root, session, &scope, &req, Part::Head),
        (false, true) => return stage_mixed_pair(root, session, &scope, &req, Part::Body),
        (false, false) => {}
    }
    let inputs = [
        (
            Slot::Mesh(Part::Head, segmented),
            &req.head,
            glb_name(&req.head.file_name)?,
        ),
        (
            Slot::Mesh(Part::Body, segmented),
            &req.body,
            glb_name(&req.body.file_name)?,
        ),
    ];
    let route = scope.load()?;
    check_empty_for(&route, segmented)?;
    let mut opened = Vec::new();
    let mut total = 0u64;
    for (slot, input, name) in inputs {
        let member = Path::new(INBOX).join(name);
        let file = scope.open_inbox(&member)?;
        let stamp = file.metadata().map_err(|_| "Cannot inspect inbox GLB.")?;
        if stamp.len() == 0 || stamp.len() > MAX_MODEL {
            return Err("An inbox GLB is empty or exceeds production limits.".into());
        }
        total += stamp.len();
        if total > MESH_PAIR_BYTES {
            return Err("The GLB pair exceeds the 192 MiB total input limit.".into());
        }
        opened.push((slot, input, name, member, file, stamp));
    }
    let mut prepared = Vec::new();
    for (slot, input, name, member, file, stamp) in opened {
        let (artifact, bytes) = Route::prepare_ingest(
            slot,
            name,
            file,
            Some(stamp.len()),
            Some(&input.expected_sha256),
        )
        .map_err(|error| {
            if error.contains("SHA-256") {
                format!("{} inbox GLB SHA-256 or size does not match.", slot.key())
            } else {
                format!(
                    "{} must be a readable self-contained GLB within production limits.",
                    slot.key()
                )
            }
        })?;
        prepared.push((slot, artifact, bytes, member, stamp));
    }

    let _locks = scope.lock_for_commit(&route)?;
    check_empty_for(&route, segmented)?;
    for (_, _, _, member, stamp) in &prepared {
        let after = scope
            .open_inbox(member)?
            .metadata()
            .map_err(|_| "Cannot recheck inbox GLB.")?;
        if !same_object(stamp, &after) {
            return Err("An inbox GLB changed during verification.".into());
        }
    }
    let records = prepared
        .iter()
        .map(|(slot, a, bytes, ..)| (*slot, a, bytes.as_slice()))
        .collect::<Vec<_>>();
    publish_pair(&scope, &route, session, &req.character_id, &records)
}

fn stage_mixed_pair(
    root: &Path, session: &str, scope: &Scope, req: &Request, fbx_part: Part,
) -> R<Value> {
    use super::FbxSourceSnapshot;
    let (fbx_input, glb_input, glb_part) = if fbx_part == Part::Head {
        (&req.head, &req.body, Part::Body)
    } else {
        (&req.body, &req.head, Part::Head)
    };
    let fbx_name = plain_basename(&fbx_input.file_name)
        .ok_or("Use a plain FBX file name from this project's production-model-inbox.")?;
    let glb_name = glb_name(&glb_input.file_name)?;
    let fbx_member = Path::new(INBOX).join(fbx_name);
    let glb_member = Path::new(INBOX).join(glb_name);
    let segmented = req.expected_stage.segmented();
    let fbx_slot = Slot::Mesh(fbx_part, segmented);
    let glb_slot = Slot::Mesh(glb_part, segmented);
    let route = scope.load()?;
    check_empty_for(&route, segmented)?;
    let file = scope.open_inbox(&glb_member)?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox GLB.")?;
    if stamp.len() == 0 || stamp.len() > MAX_MODEL || stamp.len() >= MESH_PAIR_BYTES {
        return Err("The inbox GLB is empty or exceeds the mixed pair budget.".into());
    }
    let source = FbxSourceSnapshot::from_inbox(
        root, &fbx_member, MESH_PAIR_BYTES - stamp.len(), &fbx_input.expected_sha256,
    )?;
    let (glb, glb_bytes) = Route::prepare_ingest(
        glb_slot, glb_name, file, Some(stamp.len()), Some(&glb_input.expected_sha256),
    ).map_err(|_| "The second mesh GLB could not be verified against its exact SHA-256 and shape.")?;
    let fbx = source.prepare_mesh()?;
    let _locks = scope.lock_for_commit(&route)?;
    check_empty_for(&route, segmented)?;
    source.check_source()?;
    let after = scope.open_inbox(&glb_member)?.metadata()
        .map_err(|_| "Cannot recheck inbox GLB.")?;
    if !same_object(&stamp, &after) {
        return Err("An inbox mesh changed during verification.".into());
    }
    let next = route.publish_mixed_mesh_pair(&scope.folder, fbx_slot, &fbx, glb_slot, &glb, &glb_bytes)?;
    let models = [Slot::Mesh(Part::Head, segmented), Slot::Mesh(Part::Body, segmented)]
        .into_iter().map(|slot| json!({
            "slot":slot.key(),"artifact":next.get(slot),
            "sourceFormat":if slot == fbx_slot {"fbx"} else {"glb"},
            "originalSha256":if slot == fbx_slot {&source.original.sha256} else {&glb_input.expected_sha256},
        })).collect::<Vec<_>>();
    Ok(json!({
        "projectId":session,"characterId":req.character_id,"revision":next.revision,
        "stage":STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"providerOriginVerified":false,
        "anatomicalRoleVerified":false,
    }))
}

fn stage_fbx_pair(root: &Path, session: &str, scope: &Scope, req: &Request) -> R<Value> {
    use super::FbxSourceSnapshot;
    let segmented = req.expected_stage.segmented();
    let route = scope.load()?;
    check_empty_for(&route, segmented)?;
    let head = plain_basename(&req.head.file_name)
        .ok_or("Use a plain Head FBX name from this project's production-model-inbox.")?;
    let body = plain_basename(&req.body.file_name)
        .ok_or("Use a plain Body FBX name from this project's production-model-inbox.")?;
    if req.head.file_name.eq_ignore_ascii_case(&req.body.file_name) {
        return Err("Head and body must use distinct inbox FBX filenames.".into());
    }
    let head = FbxSourceSnapshot::from_inbox(root, &Path::new(INBOX).join(head),
        MESH_PAIR_BYTES, &req.head.expected_sha256)?;
    let body = FbxSourceSnapshot::from_inbox(root, &Path::new(INBOX).join(body),
        MESH_PAIR_BYTES - head.original.bytes, &req.body.expected_sha256)?;
    let fbx_head = head.prepare_mesh()?;
    let fbx_body = body.prepare_mesh()?;
    let _locks = scope.lock_for_commit(&route)?;
    check_empty_for(&route, segmented)?;
    head.check_source()?;
    body.check_source()?;
    let next = route.publish_fbx_mesh_pair(&scope.folder, segmented, &fbx_head, &fbx_body)?;
    let models = [(Part::Head, &head.original), (Part::Body, &body.original)]
        .into_iter().map(|(part, source)| {
            let slot = Slot::Mesh(part, segmented);
            json!({"slot":slot.key(),"artifact":next.get(slot),"sourceFormat":"fbx","originalSha256":source.sha256})
        }).collect::<Vec<_>>();
    Ok(json!({
        "projectId":session,"characterId":req.character_id,"revision":next.revision,
        "stage":STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"providerOriginVerified":false,
        "anatomicalRoleVerified":false,
    }))
}

fn stage_obj_glb_pair(root: &Path, session: &str, scope: &Scope, req: &Request, part: Part) -> R<Value> {
    use super::ObjSourceSnapshot;
    let (obj_input, glb_input, other) = if part == Part::Head {
        (&req.head, &req.body, Part::Body)
    } else { (&req.body, &req.head, Part::Head) };
    let segmented = req.expected_stage.segmented();
    let route = scope.load()?;
    check_empty_for(&route, segmented)?;
    let base = plain_basename(&obj_input.file_name)
        .ok_or("Use a plain OBJ filename from this project's inbox.")?;
    let name = base.to_str().ok_or("Invalid OBJ filename.")?;
    let bag = obj_input.obj_manifest.as_ref().ok_or("Provide the exact loose OBJ source manifest.")?;
    if bag.get(name) != Some(&obj_input.expected_sha256) {
        return Err("The manifest must pin the same exact original OBJ SHA-256.".into());
    }
    let glb_base = glb_name(&glb_input.file_name)?;
    let glb_member = Path::new(INBOX).join(glb_base);
    let file = scope.open_inbox(&glb_member)?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox GLB.")?;
    if stamp.len() == 0 || stamp.len() > MAX_MODEL || stamp.len() >= MESH_PAIR_BYTES {
        return Err("The inbox GLB is empty or exceeds the mixed pair budget.".into());
    }
    let obj = ObjSourceSnapshot::from_inbox(root, &Path::new(INBOX).join(base),
        MESH_PAIR_BYTES - stamp.len(), bag.clone())?;
    let glb_slot=Slot::Mesh(other,segmented);
    let obj_slot=Slot::Mesh(part,segmented);
    let (glb,bytes) = Route::prepare_ingest(
        glb_slot, glb_base, file, Some(stamp.len()), Some(&glb_input.expected_sha256),
    ).map_err(|_| "The other mesh GLB could not be verified against its exact SHA-256 and shape.")?;
    let scene=obj.scene()?;
    let _locks=scope.lock_for_commit(&route)?;
    check_empty_for(&route,segmented)?;
    let after=scope.open_inbox(&glb_member)?.metadata().map_err(|_| "Cannot recheck inbox GLB.")?;
    if !same_object(&stamp,&after) { return Err("An inbox mesh changed during verification.".into()); }
    let next=route.publish_obj_glb_mesh_pair(&scope.folder,obj_slot,&obj,scene,glb_slot,&glb,&bytes)?;
    let models=[Slot::Mesh(Part::Head,segmented),Slot::Mesh(Part::Body,segmented)]
        .into_iter().map(|slot|json!({"slot":slot.key(),"artifact":next.get(slot),
            "sourceFormat":if slot==obj_slot {"obj"} else {"glb"},
            "originalSha256":if slot==obj_slot {&obj_input.expected_sha256} else {&glb_input.expected_sha256},
        })).collect::<Vec<_>>();
    Ok(json!({
        "projectId":session,"characterId":req.character_id,"revision":next.revision,
        "stage":STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"providerOriginVerified":false,"anatomicalRoleVerified":false,
    }))
}

fn stage_obj_pair(root:&Path,session:&str,scope:&Scope,req:&Request) -> R<Value> {
    use super::ObjSourceSnapshot;
    let segmented=req.expected_stage.segmented();
    let route=scope.load()?;
    check_empty_for(&route,segmented)?;
    if req.head.file_name.eq_ignore_ascii_case(&req.body.file_name) {
        return Err("Head and body must use distinct inbox OBJ filenames.".into());
    }
    let snapshot=|input:&Input,budget:u64| -> R<ObjSourceSnapshot> {
        let base=plain_basename(&input.file_name).ok_or("Use a plain OBJ filename from the project inbox.")?;
        let manifest=input.obj_manifest.as_ref().ok_or("Each OBJ needs its exact source manifest.")?;
        if manifest.get(input.file_name.as_str())!=Some(&input.expected_sha256) {
            return Err("Each OBJ manifest must pin its exact original OBJ SHA-256.".into());
        }
        ObjSourceSnapshot::from_inbox(root,&Path::new(INBOX).join(base),budget,manifest.clone())
    };
    let head=snapshot(&req.head,MESH_PAIR_BYTES)?;
    let body=snapshot(&req.body,MESH_PAIR_BYTES-head.encoded_size())?;
    let head_scene=head.scene()?;
    let body_scene=body.scene()?;
    let _locks=scope.lock_for_commit(&route)?;
    check_empty_for(&route,segmented)?;
    let next=route.publish_obj_mesh_pair(&scope.folder,segmented,(&head,head_scene),(&body,body_scene))?;
    let models=[(Part::Head,&req.head,&head),(Part::Body,&req.body,&body)].into_iter().map(|(part,input,source)| {
        let slot=Slot::Mesh(part,segmented);
        json!({"slot":slot.key(),"artifact":next.get(slot),"sourceFormat":"obj",
               "originalSha256":input.expected_sha256,"sourceMemberCount":source.originals().count()})
    }).collect::<Vec<_>>();
    Ok(json!({"projectId":session,"characterId":req.character_id,"revision":next.revision,
        "stage":STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"providerOriginVerified":false,"anatomicalRoleVerified":false}))
}

fn stage_obj_fbx_pair(root:&Path,session:&str,scope:&Scope,req:&Request,obj_part:Part)->R<Value>{
    use super::{FbxSourceSnapshot,ObjSourceSnapshot};
    let (obj_input,fbx_input)=if obj_part==Part::Head {(&req.head,&req.body)} else {(&req.body,&req.head)};
    let segmented=req.expected_stage.segmented();
    let route=scope.load()?;
    check_empty_for(&route,segmented)?;
    let obj_base=plain_basename(&obj_input.file_name).ok_or("Use a plain OBJ filename from this project inbox.")?;
    let fbx_base=plain_basename(&fbx_input.file_name).ok_or("Use a plain FBX filename from this project inbox.")?;
    let manifest=obj_input.obj_manifest.as_ref().ok_or("Provide the exact loose OBJ source manifest.")?;
    if manifest.get(obj_input.file_name.as_str())!=Some(&obj_input.expected_sha256){
        return Err("The manifest must pin the same exact original OBJ SHA-256.".into());
    }
    let fbx=FbxSourceSnapshot::from_inbox(root,&Path::new(INBOX).join(fbx_base),MESH_PAIR_BYTES,
        &fbx_input.expected_sha256)?;
    let obj=ObjSourceSnapshot::from_inbox(root,&Path::new(INBOX).join(obj_base),
        MESH_PAIR_BYTES-fbx.original.bytes,manifest.clone())?;
    let fbx_mesh=fbx.prepare_mesh()?;
    let obj_scene=obj.scene()?;
    let _locks=scope.lock_for_commit(&route)?;
    check_empty_for(&route,segmented)?;
    fbx.check_source()?;
    let next=route.publish_obj_fbx_mesh_pair(&scope.folder,obj_part,segmented,&obj,obj_scene,&fbx_mesh)?;
    let models=[Part::Head,Part::Body].into_iter().map(|part|{
        let slot=Slot::Mesh(part,segmented);
        let (format,original)=if part==obj_part {("obj",&obj_input.expected_sha256)}
            else {("fbx",&fbx_input.expected_sha256)};
        json!({"slot":slot.key(),"artifact":next.get(slot),"sourceFormat":format,"originalSha256":original})
    }).collect::<Vec<_>>();
    Ok(json!({"projectId":session,"characterId":req.character_id,"revision":next.revision,
        "stage":STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"providerOriginVerified":false,"anatomicalRoleVerified":false}))
}

pub(super) fn check_empty(route: &Route) -> R<()> {
    check_empty_for(route, false)
}

pub(super) fn check_empty_for(route: &Route, segmented: bool) -> R<()> {
    for slot in [Slot::Mesh(Part::Head, segmented), Slot::Mesh(Part::Body, segmented)] {
        route.check_stage(slot)?;
        if route.get(slot).is_some() {
            return Err("Both mesh slots must be empty; no replacement was made.".into());
        }
        if route.items.get(&slot.key()).is_some_and(|v| v.len() >= 8) {
            return Err("This slot already has eight immutable revisions.".into());
        }
    }
    if route.revision == u64::MAX {
        return Err("Production revision limit reached.".into());
    }
    Ok(())
}

pub(super) fn publish_pair(
    scope: &Scope<'_>,
    route: &Route,
    session: &str,
    character: &str,
    records: &[(Slot, &Artifact, &[u8])],
) -> R<Value> {
    let next = route
        .record_ingest_set(&scope.folder, records)
        .map_err(|_| "Could not publish both GLBs in native production storage.")?;
    Ok(json!({
        "projectId":session, "characterId":character, "revision":next.revision,
        "stage":STEPS[route.completed].0, "models":records.iter().map(|(slot, a, ..)| json!({
            "slot":slot.key(), "artifact":a
        })).collect::<Vec<_>>(), "byteVerification":"sha256Matched",
        "reviewApproved":false, "stageAdvanced":false, "providerOriginVerified":false,
        "anatomicalRoleVerified":false,
    }))
}
