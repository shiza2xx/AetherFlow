//! Native return of an initial or segmented mesh pair; neither provider nor ZIP support.
use super::staged_return::{Scope, plain_basename};
use super::{Artifact, MAX_MODEL, Part, R, Route, STEPS, Slot, valid_digest};
use crate::viewer_inspect::same_object;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub(crate) const MESH_PAIR_BYTES: u64 = 192 * 1024 * 1024;
pub(super) const INBOX: &str = "production-model-inbox";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    #[serde(default)]
    expected_stage: MeshPairStage,
    #[serde(default)]
    idempotency_key: Option<String>,
    head: Input,
    body: Input,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum MeshPairStage {
    #[default]
    ReceiveMesh,
    ReceiveSegments,
}

impl MeshPairStage {
    fn segmented(self) -> bool { matches!(self, Self::ReceiveSegments) }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    file_name: String,
    expected_sha256: String,
    #[serde(default)]
    obj_manifest: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gltf_manifest: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub(super) published_revision: u64,
    request_sha256: String,
}

fn pinned_format(input: &Input) -> &'static str {
    let ext = Path::new(&input.file_name).extension();
    if ext.is_some_and(|e| e.eq_ignore_ascii_case("obj")) { "obj" }
    else if ext.is_some_and(|e| e.eq_ignore_ascii_case("fbx")) { "fbx" }
    else if ext.is_some_and(|e| e.eq_ignore_ascii_case("gltf")) { "gltf" }
    else { "glb" }
}

fn pair_result(route: &Route, req: &Request) -> Value {
    let pure_glb = pinned_format(&req.head) == "glb" && pinned_format(&req.body) == "glb";
    let dual_obj = pinned_format(&req.head) == "obj" && pinned_format(&req.body) == "obj";
    let models = [(Part::Head, &req.head), (Part::Body, &req.body)].into_iter()
        .map(|(part, input)| {
            let slot = Slot::Mesh(part, req.expected_stage.segmented());
            let mut model = json!({"slot":slot.key(),"artifact":route.get(slot)});
            if !pure_glb {
                model["sourceFormat"] = json!(pinned_format(input));
                model["originalSha256"] = json!(input.expected_sha256);
            }
            if let Some(manifest)=&input.gltf_manifest {
                model["sourceMemberCount"] = json!(manifest.len());
            }
            if dual_obj {
                model["sourceMemberCount"] = json!(input.obj_manifest.as_ref().map_or(0, BTreeMap::len));
            }
            model
        }).collect::<Vec<_>>();
    json!({"projectId":req.project_id,"characterId":req.character_id,"revision":route.revision,
        "stage":STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "reviewApproved":false,"stageAdvanced":false,"providerOriginVerified":false,"anatomicalRoleVerified":false})
}

fn request_receipt(req: &Request) -> R<Option<Receipt>> {
    receipt_for(req.idempotency_key.as_deref(), req.expected_revision, req)
}

pub(super) fn receipt_for<T: Serialize>(
    key: Option<&str>, expected_revision: u64, request: &T,
) -> R<Option<Receipt>> {
    let Some(key) = key else { return Ok(None); };
    if key.is_empty() || key.len() > 96 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        return Err("Use an idempotency key of 1–96 ASCII letters, digits, hyphens, underscores or periods.".into());
    }
    let published_revision = expected_revision.checked_add(1).ok_or("Production revision limit reached.")?;
    let bytes = serde_json::to_vec(request).map_err(|_| "Cannot encode the exact mesh-pair request.")?;
    Ok(Some(Receipt { published_revision, request_sha256: super::digest(&bytes) }))
}

fn with_receipt(route: &Route, req: &Request) -> R<Route> {
    let mut next = route.clone();
    next.mesh_pair_receipt = request_receipt(req)?;
    Ok(next)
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
    if let Some(receipt) = request_receipt(&req)? {
        let current = scope.load_snapshot()?;
        if current.revision == receipt.published_revision && current.mesh_pair_receipt.is_some() {
            if current.mesh_pair_receipt.as_ref() != Some(&receipt) {
                return Err("The exact mesh-pair retry does not match the saved request.".into());
            }
            let _locks = scope.lock_snapshot(&current)?;
            for (part, input) in [(Part::Head, &req.head), (Part::Body, &req.body)] {
                let slot = Slot::Mesh(part, segmented);
                current.check_stage(slot)?;
                let model = current.get(slot).ok_or("The saved mesh pair is no longer available.")?;
                let key = slot.key();
                let version = current.items[&key].len() - 1;
                super::check_artifact(&scope.folder, model)?;
                match pinned_format(input) {
                    "obj" => {
                        let originals = &current.obj_inputs.iter().find(|r| r.slot == key && r.version == version)
                            .ok_or("Missing saved OBJ originals.")?.originals;
                        let manifest = input.obj_manifest.as_ref().ok_or("Missing original OBJ manifest.")?;
                        if originals.len() != manifest.len() || originals.iter().any(|a| manifest.get(&a.original) != Some(&a.sha256)) {
                            return Err("Saved OBJ originals do not match the request.".into());
                        }
                        for a in originals { super::check_artifact(&scope.folder, a)?; }
                    }
                    "gltf" => {
                        let originals = &current.gltf_inputs.iter().find(|r| r.slot == key && r.version == version)
                            .ok_or("Missing saved glTF originals.")?.originals;
                        let manifest = input.gltf_manifest.as_ref().ok_or("Missing original glTF manifest.")?;
                        if originals.len() != manifest.len() || originals.iter().any(|a| manifest.get(&a.original) != Some(&a.sha256)) {
                            return Err("Saved glTF originals do not match the request.".into());
                        }
                        for a in originals { super::check_artifact(&scope.folder, a)?; }
                    }
                    "fbx" => {
                        let original = &current.fbx_inputs.iter().find(|r| r.slot == key && r.version == version)
                            .ok_or("Missing saved FBX original.")?.source;
                        if original.sha256 != input.expected_sha256 {
                            return Err("Saved FBX original does not match the request.".into());
                        }
                        super::check_artifact(&scope.folder, original)?;
                    }
                    _ if model.sha256 != input.expected_sha256 => return Err("Saved GLB does not match the request.".into()),
                    _ => {}
                }
            }
            return Ok(pair_result(&current,&req));
        }
    }
    let uses = |input: &Input, format: &str| {
        Path::new(&input.file_name).extension().is_some_and(|e| e.eq_ignore_ascii_case(format))
    };
    if (&req.head.obj_manifest).is_some() && !uses(&req.head, "obj")
        || (&req.body.obj_manifest).is_some() && !uses(&req.body, "obj")
    {
        return Err("An OBJ manifest is only accepted for its matching loose OBJ input.".into());
    }
    if [&req.head,&req.body].iter().any(|i| i.gltf_manifest.is_some() && !uses(i,"gltf")) {
        return Err("A glTF manifest is only accepted for its matching loose glTF input.".into());
    }
    if uses(&req.head,"gltf") || uses(&req.body,"gltf") {
        if [&req.head,&req.body].iter().any(|i| !uses(i,"gltf") && !uses(i,"glb") && !uses(i,"fbx") && !uses(i,"obj")) {
            return Err("Pair a loose glTF with another loose glTF, a self-contained GLB, a loose OBJ, or a static binary FBX.".into());
        }
        return stage_gltf_pair(root,&scope,&req);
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
    let next = with_receipt(&route, &req)?.record_ingest_set(&scope.folder, &records)?;
    Ok(pair_result(&next, &req))
}

fn stage_gltf_pair(root:&Path, scope:&Scope, req:&Request)->R<Value>{
    use super::mesh_gltf::{PairMesh, PinnedGltf};
    let segmented=req.expected_stage.segmented();
    let route=scope.load()?;
    check_empty_for(&route,segmented)?;
    let mut budget=MESH_PAIR_BYTES;
    let mut inputs=Vec::with_capacity(2);
    let mut fbx_sources=Vec::new();
    for (part,input) in [(Part::Head,&req.head),(Part::Body,&req.body)] {
        let slot=Slot::Mesh(part,segmented);
        let name=plain_basename(&input.file_name).ok_or("Use a plain mesh filename from production-model-inbox.")?;
        let member=Path::new(INBOX).join(name);
        let (value, used, stamp)=if pinned_format(input)=="gltf" {
            let pins=input.gltf_manifest.clone().ok_or("Provide the exact glTF and sidecar manifest for each loose glTF.")?;
            let loaded=PinnedGltf::from_inbox(root,&member,budget,pins,&input.expected_sha256,slot)?;
            let used=loaded.encoded_bytes();
            (PairMesh::Gltf(loaded), used, None)
        } else if pinned_format(input)=="fbx" {
            let source=super::FbxSourceSnapshot::from_inbox(root,&member,budget,&input.expected_sha256)?;
            let used=source.original.bytes;
            let prepared=source.prepare_mesh()?;
            fbx_sources.push(source);
            (PairMesh::Fbx(prepared), used, None)
        } else if pinned_format(input)=="obj" {
            let manifest=input.obj_manifest.clone().ok_or("Provide the exact loose OBJ source manifest.")?;
            if manifest.get(input.file_name.as_str())!=Some(&input.expected_sha256){
                return Err("The manifest must pin the same exact original OBJ SHA-256.".into());
            }
            let source=super::ObjSourceSnapshot::from_inbox(root,&member,budget,manifest)?;
            let used=source.encoded_size();
            let scene=source.scene()?;
            let model=Artifact{original:source.name().into(),sha256:super::digest(&scene.bytes),
                extension:"glb".into(),bytes:scene.bytes.len() as u64,triangles:Some(scene.triangles)};
            (PairMesh::Obj(source,model,scene),used,None)
        } else {
            let file=scope.open_inbox(&member)?;
            let stamp=file.metadata().map_err(|_|"Cannot inspect pair inbox GLB.")?;
            let used=stamp.len();
            if used==0 || used>budget || used>MAX_MODEL {
                return Err("The selected mixed pair exceeds the total input budget.".into());
            }
            let (artifact,bytes)=Route::prepare_ingest(slot,&member,file,Some(used),Some(&input.expected_sha256))
                .map_err(|_|"The selected pair GLB does not match the exact SHA-256 or cannot be read.")?;
            (PairMesh::Glb(artifact,bytes),used,Some(stamp))
        };
        budget=budget.checked_sub(used).ok_or("The selected mixed pair exceeds the total input budget.")?;
        inputs.push((slot,value,member,stamp));
    }
    let _locks=scope.lock_for_commit(&route)?;
    check_empty_for(&route,segmented)?;
    for source in &fbx_sources { source.check_source()?; }
    for (_,value,member,stamp) in &inputs{
        value.recheck()?;
        if let Some(stamp)=stamp {
            let now=scope.open_inbox(member)?.metadata().map_err(|_|"Cannot recheck pair inbox GLB.")?;
            if !same_object(stamp,&now){return Err("The selected pair GLB changed during verification.".into());}
        }
    }
    let rows=inputs.iter().map(|(slot,value,_,_)|(*slot,value)).collect::<Vec<_>>();
    let next=with_receipt(&route,req)?.publish_gltf_pair(&scope.folder,&rows)?;
    Ok(pair_result(&next,req))
}

fn stage_mixed_pair(
    root: &Path, _session: &str, scope: &Scope, req: &Request, fbx_part: Part,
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
    let next = with_receipt(&route, req)?.publish_mixed_mesh_pair(&scope.folder, fbx_slot, &fbx, glb_slot, &glb, &glb_bytes)?;
    Ok(pair_result(&next, req))
}

fn stage_fbx_pair(root: &Path, _session: &str, scope: &Scope, req: &Request) -> R<Value> {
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
    let next = with_receipt(&route, req)?.publish_fbx_mesh_pair(&scope.folder, segmented, &fbx_head, &fbx_body)?;
    Ok(pair_result(&next, req))
}

fn stage_obj_glb_pair(root: &Path, _session: &str, scope: &Scope, req: &Request, part: Part) -> R<Value> {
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
    let next = with_receipt(&route, req)?.publish_obj_glb_mesh_pair(&scope.folder,obj_slot,&obj,scene,glb_slot,&glb,&bytes)?;
    Ok(pair_result(&next, req))
}

fn stage_obj_pair(root:&Path,_session: &str,scope:&Scope,req:&Request) -> R<Value> {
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
    let next = with_receipt(&route, req)?.publish_obj_mesh_pair(&scope.folder,segmented,(&head,head_scene),(&body,body_scene))?;
    Ok(pair_result(&next, req))
}

fn stage_obj_fbx_pair(root:&Path,_session: &str,scope:&Scope,req:&Request,obj_part:Part)->R<Value>{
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
    let next = with_receipt(&route, req)?.publish_obj_fbx_mesh_pair(&scope.folder,obj_part,segmented,&obj,obj_scene,&fbx_mesh)?;
    Ok(pair_result(&next, req))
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

