//! A durable, scoped checkpoint and editable copy; never submits a candidate.
use super::*;
use crate::production::rig::RigMcpScope;
use std::collections::{BTreeMap, BTreeSet};

const OPERATIONS: &str = "workbench-corrections";
const CHECKPOINT: &str = "checkpoint.blend";
const OPERATION: &str = "operation.json";
const MAX_OPERATIONS: usize = 12;
const MAX_PREVIEW_JSON: usize = 16 * 1024 * 1024;
const MAX_RECEIPT: u64 = 128 * 1024;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Recipe {
    format: u8,
    binding: Binding,
    preview: String,
    purpose: String,
    note: String,
    targets: Vec<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    masked_request_id:Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Operation {
    operation_id: String,
    recipe: Recipe,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BeginCharacterCorrection {
    project_id: String,
    id: String,
    expected_revision: u64,
    artifact_id: String,
    expected_source_hash: String,
    purpose: String,
    note: String,
    target_objects: Vec<String>,
    #[serde(default)]
    masked_request_id:Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SubmitCharacterWorkbench {
    project_id: String,
    id: String,
    expected_revision: u64,
    operation_id: String,
}

pub(crate) fn submit_character_workbench(
    root: &Path,
    project: &str,
    req: SubmitCharacterWorkbench,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    submit_managed(root, project, &req.id, req.expected_revision, &req.operation_id)
}

fn valid_note(note: &str) -> bool {
    note.trim() == note
        && !note.is_empty()
        && note.chars().count() <= 4000
        && !note
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn targets(names: &[String]) -> R<Vec<String>> {
    if !(1..=128).contains(&names.len()) {
        return Err("Declare between 1 and 128 exact mesh target objects.".into());
    }
    let mut exact = BTreeSet::new();
    for name in names {
        if !label(name, 255) || name.trim() != name || !exact.insert(name.clone()) {
            return Err("Declare unique, non-empty exact mesh target names.".into());
        }
    }
    Ok(exact.into_iter().collect())
}

#[derive(Default)]
struct PreviewPrefix(Vec<u8>);

impl Write for PreviewPrefix {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let keep = ((MAX_PREVIEW_JSON + 20) - self.0.len()).min(bytes.len());
        self.0.extend_from_slice(&bytes[..keep]);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn header_word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Only look at names on mesh nodes within the verified preview scene, without
/// decoding texture pixels. Submit must verify them against the saved BLEND too.
fn preview_objects(mut file: impl Read, artifact_len: u64) -> R<BTreeMap<String, usize>> {
    let mut header = [0u8; 20];
    file.read_exact(&mut header)
        .map_err(|_| "Missing Workbench GLB header.")?;
    let len = header_word(&header, 12) as usize;
    if &header[..4] != b"glTF"
        || header_word(&header, 4) != 2
        || u64::from(header_word(&header, 8)) != artifact_len
        || &header[16..20] != b"JSON"
        || !(1..=MAX_PREVIEW_JSON).contains(&len)
        || len as u64 + 20 > artifact_len
    {
        return Err("Workbench preview has an invalid or oversized GLB scene index.".into());
    }
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)
        .map_err(|_| "Truncated Workbench preview scene index.")?;
    let doc: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid Workbench preview scene index.")?;
    let nodes = rows(&doc, "nodes")?;
    let meshes = rows(&doc, "meshes")?;
    let index = |v: &Value| -> R<usize> {
        v.as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("Invalid Workbench preview node index.".to_owned())
    };
    let scene = if doc["scene"].is_null() {
        0
    } else {
        index(&doc["scene"])?
    };
    let roots = rows(&doc, "scenes")?
        .get(scene)
        .ok_or("Missing Workbench preview scene.")?;
    let mut visit = rows(roots, "nodes")?
        .iter()
        .map(index)
        .collect::<R<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    let mut names = BTreeMap::new();
    while let Some(i) = visit.pop() {
        if !seen.insert(i) {
            continue;
        }
        let node = nodes.get(i).ok_or("Invalid Workbench preview node.")?;
        if node.get("mesh").is_some() {
            let mesh = meshes
                .get(index(&node["mesh"])?)
                .ok_or("Invalid Workbench preview mesh.")?;
            if let Some(name) = node["name"].as_str().filter(|n| label(n, 255))
                && !rows(mesh, "primitives")?.is_empty()
            {
                *names.entry(name.to_owned()).or_default() += 1;
            }
        }
        if let Some(children) = node.get("children") {
            visit.extend(
                children
                    .as_array()
                    .ok_or("Invalid Workbench preview children.")?
                    .iter()
                    .map(index)
                    .collect::<R<Vec<_>>>()?,
            );
        }
    }
    Ok(names)
}

fn managed(root: &Path, path: &Path) -> R<File> {
    crate::projects::open_regular_member(root, path)
        .map_err(|_| "Cannot open an exact managed Workbench operation file.".into())
}

fn verify_operation(
    root: &Path,
    relative: &Path,
    operation: &Operation,
    model: &Artifact,
) -> R<bool> {
    if read_operation(root, relative)? != *operation {
        return Err("Saved Workbench operation no longer matches the exact request.".into());
    }
    verify_checkpoint(root, relative, model)?;
    let work = managed(root, &relative.join(COPY))?;
    let n = work.metadata().map_err(err)?.len();
    if n == 0 || n > MAX_MODEL {
        return Err("Saved editable Workbench copy is empty or too large.".into());
    }
    Ok(n != model.bytes
        || crate::projects::stream(work, io::sink(), model.bytes)?.1 != model.sha256)
}

fn read_operation(root: &Path, relative: &Path) -> R<Operation> {
    let file = managed(root, &relative.join(OPERATION))?;
    let mut bytes = Vec::new();
    file.take(MAX_RECEIPT + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 > MAX_RECEIPT {
        return Err("Saved Workbench operation receipt is too large.".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Malformed Workbench operation receipt.".into())
}

fn verify_checkpoint(root: &Path, relative: &Path, model: &Artifact) -> R<()> {
    let stored = managed(root, &relative.join(CHECKPOINT))?;
    if stored.metadata().map_err(err)?.len() != model.bytes
        || crate::projects::stream(stored, io::sink(), model.bytes)?.1 != model.sha256
    {
        return Err("Workbench checkpoint no longer matches its original model.".into());
    }
    Ok(())
}

fn operation_result(operation: &Operation, relative: &Path, reused: bool, edited: bool) -> Value {
    let recipe = &operation.recipe;
    let pin = &recipe.binding;
    // Forward-slash paths are relative to the MCP project's known root on both platforms.
    let directory = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let mut result=json!({
        "operationId":operation.operation_id,"status":"editing","purpose":"textures",
        "projectId":pin.project,"characterId":pin.character,"sourceId":pin.source,
        "sourceHash":pin.source,"workflowRevision":pin.revision,"targetObjects":recipe.targets,
        "targetEvidence":"verifiedPreviewMeshNames",
        "checkpoint":{"relativePath":format!("{directory}/{CHECKPOINT}"),"sha256":pin.source},
        "workingCopy":{"relativePath":format!("{directory}/{COPY}"),"edited":edited},
        "idempotent":reused,"submitted":false,"reviewApproved":false,
    });
    if let Some(id)=&recipe.masked_request_id {result["maskedRequestId"]=json!(id);}
    result
}

pub(crate) fn begin_character_correction(
    root: &Path,
    project_id: &str,
    req: BeginCharacterCorrection,
) -> R<Value> {
    let BeginCharacterCorrection {
        project_id: requested,
        id,
        expected_revision,
        artifact_id,
        expected_source_hash,
        purpose,
        note,
        target_objects,
        masked_request_id,
    } = req;
    if requested != project_id {
        return Err("The requested project does not match this session.".into());
    }
    if purpose != "textures" {
        return Err("This native Workbench operation currently supports textures only.".into());
    }
    if !valid_digest(&expected_source_hash) || expected_source_hash != artifact_id {
        return Err("Expected source hash must match the exact Workbench artifact ID.".into());
    }
    let note = note.trim();
    if !valid_note(note) {
        return Err("Write a correction note between 1 and 4000 characters.".into());
    }
    let targets = targets(&target_objects)?;
    let scope = RigMcpScope::new(root, project_id, &id, expected_revision)?;
    let (references, route) = scope.load()?;
    if route.pending_character_correction().is_some() {
        return Err(
            "Review the pending Workbench correction in the app before starting another.".into(),
        );
    }
    let context =
        character_workbench_context(root, project_id, &id, expected_revision, &artifact_id)?;
    let (model, preview) = route
        .texture_base()
        .ok_or("Missing approved Workbench source.")?;
    if model.sha256 != artifact_id || context["source"]["previewSha256"] != preview.sha256 {
        return Err("Workbench source changed before preparing the copy.".into());
    }
    // Names come from the same byte stream whose complete checksum was verified.
    let mut prefix = PreviewPrefix::default();
    let preview_stamp = scope.verify(preview, &mut prefix, "Workbench target preview")?;
    let names = preview_objects(prefix.0.as_slice(), preview.bytes)?;
    if targets.iter().any(|name| names.get(name) != Some(&1)) {
        return Err(
            "Each Workbench target must name one unambiguous mesh object in the verified preview."
                .into(),
        );
    }
    let relative_card = Path::new("characters").join(&id);
    let dir = root.join(&relative_card);
    let lock = route.guard(&dir)?;
    scope.recheck(&references, &route, &[])?;
    let pin = route.workbench_binding(&dir)?;
    if let Some(request_id)=masked_request_id.as_deref(){
        super::super::super::masked_return::MaskedReturn::open(root,&id,&model.sha256,&route,request_id)?;
    }
    let recipe = Recipe {
        masked_request_id,
        format: 1,
        binding: pin,
        preview: preview.sha256.clone(),
        purpose,
        note: note.to_owned(),
        targets,
    };
    let operation = Operation {
        operation_id: digest(&serde_json::to_vec(&recipe).map_err(err)?),
        recipe,
    };
    let parent = relative_card.join(OPERATIONS);
    let relative = parent.join(&operation.operation_id);
    let target = root.join(&relative);
    let storage = owned_dir(&root.join(&parent), true)?;
    let result = if crate::projects::checked(root, &relative)
        .map_err(|_| "Unsafe saved Workbench operation folder.")?
        .is_some()
    {
        let edited = verify_operation(root, &relative, &operation, model)?;
        let model_stamp = scope.verify(model, io::sink(), "Workbench source BLEND")?;
        scope.recheck(
            &references,
            &route,
            &[(preview, preview_stamp), (model, model_stamp)],
        )?;
        operation_result(&operation, &relative, true, edited)
    } else {
        if fs::read_dir(&storage)
            .map_err(err)?
            .take(MAX_OPERATIONS)
            .count()
            >= MAX_OPERATIONS
        {
            return Err("This character's Workbench already has 12 saved corrections.".into());
        }
        let draft = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&storage)
            .map_err(err)?;
        let file = |name: &str| -> R<File> {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(draft.path().join(name))
                .map_err(err)
        };
        let mut checkpoint = file(CHECKPOINT)?;
        let model_stamp = scope.verify(model, &mut checkpoint, "Workbench source BLEND")?;
        checkpoint.sync_all().map_err(err)?;
        drop(checkpoint);
        copy_checked(
            &draft.path().join(CHECKPOINT),
            &draft.path().join(COPY),
            model,
        )?;
        write_json(&draft.path().join(OPERATION), &json!(operation))?;
        sync_dir(draft.path());
        scope.recheck(
            &references,
            &route,
            &[(preview, preview_stamp), (model, model_stamp)],
        )?;
        owned_dir(&storage, false)?;
        fs::rename(draft.path(), target).map_err(err)?;
        sync_dir(&storage);
        operation_result(&operation, &relative, false, false)
    };
    drop(lock);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_target_names_are_mesh_only_scene_scoped_and_ambiguity_is_visible() {
        let doc = serde_json::to_vec(&json!({
            "scene":1, "scenes":[{"nodes":[4]},{"nodes":[0,2,3]}],
            "nodes":[{"children":[1],"name":"Armature"},{"name":"Hair","mesh":0},
                     {"name":"Doubled","mesh":0},{"name":"Doubled","mesh":1},
                     {"name":"Other Scene","mesh":1}],
            "meshes":[{"primitives":[{}]},{"primitives":[{}]}],
        }))
        .unwrap();
        let len = 20 + doc.len();
        let mut glb = b"glTF".to_vec();
        for word in [2, len as u32, doc.len() as u32] {
            glb.extend(word.to_le_bytes());
        }
        glb.extend(b"JSON");
        glb.extend(doc);
        let names = preview_objects(glb.as_slice(), len as u64).unwrap();
        assert_eq!(
            names,
            BTreeMap::from([("Doubled".into(), 2), ("Hair".into(), 1)])
        );
        assert!(preview_objects(glb.as_slice(), len as u64 + 1).is_err());
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct ReauditScopedWorkbenchMcp {
    project_id:String,
    id:String,
    expected_revision:u64,
    step_key:String,
    choice:String,
    operation_id:String,
    expected_texture_model_sha256:String,
    expected_texture_audit_sha256:String,
    expected_preview_sha256:String,
    expected_mask_request_id:Option<String>,
}

fn saved_scoped_proof(proof:&Value,masked:bool)->bool {
    proof["mode"]=="workbench-scoped-audit" && proof["choice"]=="workbench"
        && (proof.get("maskedReturn").is_some()==masked)
        && proof["changedMaps"].as_array().is_some_and(|maps|
            !maps.is_empty() && maps.iter().all(|row|row.is_object() && row.get("packedBytes").is_none()))
}

fn direct_pending(route:&Route)->Option<&Correction> {
    if route.completed!=13 || route.accepted_character_correction().is_some(){return None;}
    let c=route.pending_character_correction()?;
    let rig=route.returned_rig()?;
    (!c.accepted && c.parent==rig.model.sha256 && c.parent_proof==rig.proof.sha256
        && c.rig==rig.model.sha256 && c.rig_proof==rig.proof.sha256).then_some(c)
}

fn scoped_relative(id:&str,key:&str)->R<PathBuf> {
    if !crate::characters::valid_id(id) || !valid_digest(key) {
        return Err("Use an exact Character and recorded Workbench operation ID.".into());
    }
    Ok(Path::new("characters").join(id).join(OPERATIONS).join(key))
}

fn scoped_reaudit_recipe(root:&Path,project:&str,id:&str,route:&Route,c:&Correction,key:&str,proof:&Value)->R<(PathBuf,Operation)> {
    let relative=scoped_relative(id,key)?;
    let operation=read_operation(root,&relative)?;
    let recipe=&operation.recipe;
    let rig=route.returned_rig().ok_or("Missing exact scoped Workbench source.")?;
    if !saved_scoped_proof(proof,recipe.masked_request_id.is_some())
        || operation.operation_id!=key || digest(&serde_json::to_vec(recipe).map_err(err)?)!=key
        || recipe.format!=1 || recipe.binding.format!=1 || recipe.purpose!="textures"
        || !valid_note(&recipe.note) || targets(&recipe.targets)?!=recipe.targets
        || recipe.binding.project!=project || recipe.binding.character!=id
        || recipe.binding.revision>=route.revision || recipe.preview!=rig.preview.sha256
        || proof["binding"]!=json!(recipe.binding)
        || !scoped_receipt_matches(proof,&operation,&c.model.sha256) {
        return Err("Saved Workbench proof is not the exact supported unmasked scoped operation.".into());
    }
    verify_correction_report(proof,c)?;
    Ok((relative,operation))
}

impl Route {
    pub(crate) fn scoped_workbench_reaudit_args(&self,root:&Path,project:&str,id:&str)->Option<Value> {
        let c=direct_pending(self)?;
        let scope=RigMcpScope::new(root,project,id,self.revision).ok()?;
        if c.proof.bytes>2*1024*1024{return None;}
        let mut bytes=Vec::new();
        scope.verify(&c.proof,&mut bytes,"saved scoped proof").ok()?;
        let proof:Value=serde_json::from_slice(&bytes).ok()?;
        let key=proof["operationId"].as_str()?;
        let (_,operation)=scoped_reaudit_recipe(root,project,id,self,c,key,&proof).ok()?;
        let mut args=json!({"projectId":project,"id":id,"expectedRevision":self.revision,
            "stepKey":"texture-repair","choice":"reaudit-scoped-workbench","operationId":key,
            "expectedTextureModelSha256":c.model.sha256,"expectedTextureAuditSha256":c.proof.sha256,
            "expectedPreviewSha256":c.preview.sha256});
        if let Some(id)=operation.recipe.masked_request_id {
            args["expectedMaskRequestId"]=json!(id);
        }
        Some(args)
    }
}

pub(crate) fn reaudit_scoped_workbench(root:&Path,project:&str,req:ReauditScopedWorkbenchMcp)->R<Value> {
    if req.project_id!=project || req.step_key!="texture-repair" || req.choice!="reaudit-scoped-workbench" {
        return Err("Choose the exact saved scoped Workbench re-audit.".into());
    }
    let scope=RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (refs,route)=scope.load()?;
    let c=direct_pending(&route).ok_or("Choose the original-rig Pending scoped Workbench revision.")?;
    if c.model.sha256!=req.expected_texture_model_sha256 || c.proof.sha256!=req.expected_texture_audit_sha256
        || c.preview.sha256!=req.expected_preview_sha256 || c.proof.bytes>2*1024*1024 {
        return Err("The exact saved Workbench model, audit or preview changed.".into());
    }
    let relative=scoped_relative(&req.id,&req.operation_id)?;
    let stat=|leaf:&str|managed(root,&relative.join(leaf))?.metadata().map_err(err);
    let recipe_stamp=stat(OPERATION)?;
    let checkpoint_stamp=stat(CHECKPOINT)?;
    let mut body=Vec::new();
    let mut stamps=vec![(&c.proof,scope.verify(&c.proof,&mut body,"saved scoped audit")?)];
    let stored:Value=serde_json::from_slice(&body).map_err(|_|"Malformed saved scoped audit.")?;
    let (_,operation)=scoped_reaudit_recipe(root,project,&req.id,&route,c,&req.operation_id,&stored)?;
    let rig=route.returned_rig().ok_or("Missing exact scoped Workbench input.")?;
    if req.expected_mask_request_id!=operation.recipe.masked_request_id {
        return Err("The exact sealed masked Workbench request does not match this audit.".into());
    }
    let mask=operation.recipe.masked_request_id.as_deref().map(|id|
        super::super::super::masked_return::MaskedReturn::open(root,&req.id,&rig.model.sha256,&route,id)
    ).transpose()?;
    if mask.as_ref().is_some_and(|m|!m.matches_receipt(&stored)) {
        return Err("The saved scoped audit does not match the exact registered masked evidence.".into());
    }
    route.verify_returned(&root.join("characters").join(&req.id))?;
    verify_checkpoint(root,&relative,&rig.model)?;
    let mut prefix=PreviewPrefix::default();
    stamps.push((&rig.preview,scope.verify(&rig.preview,&mut prefix,"verified scoped mesh names")?));
    let names=preview_objects(prefix.0.as_slice(),rig.preview.bytes)?;
    if operation.recipe.targets.iter().any(|name|names.get(name)!=Some(&1)) {
        return Err("Saved scoped targets no longer match unambiguous original preview meshes.".into());
    }
    for a in [&rig.proof,&c.preview] {
        stamps.push((a,scope.verify(a,io::sink(),"saved scoped evidence")?));
    }
    let temp=tempfile::Builder::new().prefix("af-scoped-workbench-reaudit-").tempdir().map_err(err)?;
    let work=temp.path().canonicalize().map_err(err)?;
    setup_polish(&work)?;
    let input=work.join("verified-source.blend");
    // The scoped worker writes packed-map evidence beside its output BLEND.
    let output=work.join("outputs").join("saved-candidate.blend");
    for (a,path) in [(&rig.model,&input),(&c.model,&output)] {
        let mut file=OpenOptions::new().write(true).create_new(true).open(path).map_err(err)?;
        stamps.push((a,scope.verify(a,&mut file,"scoped Workbench BLEND")?));
        file.sync_all().map_err(err)?;
    }
    let preview=work.join("outputs").join("scoped-reaudit.glb");
    let mut fresh=polish_request(&work,"stage14_texture.py","workbench-scoped-audit",&json!({
        "input":input,"inputHash":rig.model.sha256,"output":output,"outputHash":c.model.sha256,
        "preview":preview,"operationId":operation.operation_id,"targetObjects":operation.recipe.targets,
        "maskedPayloadEvidence":mask.is_some()
    })).map_err(|_|"Blender could not independently re-audit the exact scoped Workbench correction.")?;
    if let Some(mask)=&mask {
        fresh["maskedReturn"]=mask.verify_changed_maps(root,&work.join("outputs"),&fresh)?;
        for row in fresh["changedMaps"].as_array_mut().into_iter().flatten() {
            if let Some(change)=row.as_object_mut(){change.remove("packedBytes");}
        }
    }
    if !saved_scoped_proof(&fresh,mask.is_some()) || !scoped_receipt_matches(&fresh,&operation,&c.model.sha256)
        || !texture_audit_ok(&fresh,rig.triangles,rig.bones)
        || !fresh.as_object().is_some_and(|fields|fields.iter().all(|(k,v)|k=="blenderVersion" || stored.get(k)==Some(v))) {
        return Err("Fresh scoped Workbench evidence does not match the registered audit.".into());
    }
    let (_,scene)=checked_preview(preview,&fresh,rig.triangles,rig.bones)?;
    if !c.preview.matches(&scene.bytes){return Err("Fresh scoped preview bytes do not match the saved correction.".into());}
    verify_checkpoint(root,&relative,&rig.model)?;
    if read_operation(root,&relative)?!=operation
        || !crate::viewer_inspect::same_object(&recipe_stamp,&stat(OPERATION)?)
        || !crate::viewer_inspect::same_object(&checkpoint_stamp,&stat(CHECKPOINT)?) {
        return Err("The exact scoped operation or checkpoint changed during the audit.".into());
    }
    if let Some(mask)=&mask {mask.recheck(root)?;}
    scope.recheck(&refs,&route,&stamps)?;
    Ok(json!({"projectId":project,"id":req.id,"stepKey":"texture-repair","choice":"reaudit-scoped-workbench",
        "freshMaskedEvidence":fresh.get("maskedReturn"),
        "operationId":operation.operation_id,"workflowRevision":route.revision,"modelSha256":c.model.sha256,
        "auditSha256":c.proof.sha256,"previewSha256":c.preview.sha256,"targetObjects":operation.recipe.targets,
        "changedObjects":fresh["changedObjects"],"protectedObjectsVerified":true,"packedOnlyVerified":true,
        "blenderRan":true,"restPreviewMatches":true,"status":"pending-review","approved":false,
        "projectFilesChanged":false,"stageAdvanced":false,"deformationQualityVerified":false}))
}

fn scoped_receipt_matches(proof: &Value, operation: &Operation, candidate: &str) -> bool {
    let requested = &operation.recipe.targets;
    proof["operationId"] == operation.operation_id
        && proof["sourceHash"] == operation.recipe.binding.source
        && proof["outputHash"] == candidate
        && proof["targetObjects"] == json!(requested)
        && proof["protectedObjectsVerified"] == true
        && proof["packedOnlyVerified"] == true
        && proof["changedObjects"].as_array().is_some_and(|changed| {
            let mut seen = BTreeSet::new();
            !changed.is_empty()
                && changed.iter().all(|v| {
                    v.as_str().is_some_and(|name| {
                        requested.iter().any(|target| target == name) && seen.insert(name)
                    })
                })
        })
}

fn copy_working(root: &Path, relative: &Path, sink: impl Write) -> R<String> {
    let file = managed(root, &relative.join(COPY))?;
    let bytes = file.metadata().map_err(err)?.len();
    if bytes == 0 || bytes > MAX_MODEL {
        return Err("Saved editable Workbench copy is empty or too large.".into());
    }
    Ok(crate::projects::stream(file, sink, bytes)?.1)
}

/// An exact replay is allowed only while this operation's candidate is pending.
/// Exact project-owned managed editor request; no absolute path input.
#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct ManagedEditorKey {
    pub(crate) project_id:String,
    pub(crate) character_id:String,
    pub(crate) revision:u64,
    pub(crate) source:String,
    pub(crate) operation:String,
}

fn managed_editor_inputs(root:&Path,key:&ManagedEditorKey)->R<(PathBuf,String,crate::projects::DeliveryReads)>{
    if !valid_digest(&key.operation)||!valid_digest(&key.source) {
        return Err("Choose one exact saved Character Workbench operation.".into());
    }
    let scope=RigMcpScope::new(root,&key.project_id,&key.character_id,key.revision)?;
    let (refs,route)=scope.load()?;
    let card=Path::new("characters").join(&key.character_id);
    let relative=card.join(OPERATIONS).join(&key.operation);
    let dir=root.join(&card);
    let model=route.texture_base().ok_or("Missing current Workbench source.")?.0;
    if model.sha256!=key.source || route.pending_character_correction().is_some(){
        return Err("The operation no longer owns the current Texture repair model.".into());
    }
    let (value,reads)=crate::projects::capture_project_reads(root,||{
        let pin=route.workbench_binding(&dir)?;
        let operation=read_operation(root,&relative)?;
        if operation.operation_id!=key.operation || operation.recipe.binding!=pin
            || operation.recipe.format!=1 || operation.recipe.purpose!="textures"
            || !valid_note(&operation.recipe.note) || targets(&operation.recipe.targets)?!=operation.recipe.targets
            || digest(&serde_json::to_vec(&operation.recipe).map_err(err)?)!=key.operation
            || route.texture_base().map(|(_,p)|p.sha256.as_str())!=Some(operation.recipe.preview.as_str())
        {
            return Err("The saved Workbench editing operation does not match this project, source and revision.".into());
        }
        let _=verify_operation(root,&relative,&operation,model)?;
        character_workbench_context(root,&key.project_id,&key.character_id,key.revision,&key.source)?;
        let working=copy_working(root,&relative,io::sink())?;
        scope.recheck(&refs,&route,&[])?;
        Ok(working)
    })?;
    reads.recheck(root)?;
    let folder=root.join(relative);
    if crate::projects::directory(&folder)?!=folder {
        return Err("The exact managed editing folder changed.".into());
    }
    Ok((folder,value,reads))
}

pub(crate) fn managed_working_sha(root:&Path,key:&ManagedEditorKey)->R<String>{
    managed_editor_inputs(root,key).map(|(_,sha,_)|sha)
}

pub(crate) struct ManagedEditor {
    root:PathBuf,
    inputs:crate::projects::DeliveryReads,
    editor:crate::production::local_blender_editor::Editor,
}
impl ManagedEditor {
    pub(crate) fn check(root:&Path,key:&ManagedEditorKey,expected:&str)->R<Self>{
        let (folder,actual,inputs)=managed_editor_inputs(root,key)?;
        if actual!=expected {return Err("The working copy changed since this opening was requested.".into());}
        let editor=crate::production::local_blender_editor::Editor::prepare(&folder)?;
        inputs.recheck(root)?;
        Ok(Self{root:root.into(),inputs,editor})
    }
    pub(crate) fn launch(self)->R<EditorOpen>{
        self.editor.launch(||self.inputs.recheck(&self.root))
    }
    #[cfg(test)]
    pub(crate) fn test_handoff(self)->R<crate::production::TestEditorRequest>{
        self.editor.test_handoff(||self.inputs.recheck(&self.root))
    }
}

fn submit_managed(
    root: &Path,
    project: &str,
    id: &str,
    revision: u64,
    operation_id: &str,
) -> R<Value> {
    if !valid_digest(operation_id) {
        return Err("Use an exact Workbench operation ID.".into());
    }
    let scope = RigMcpScope::new(root, project, id, revision)?;
    let dir = root.join("characters").join(id);
    let relative = Path::new("characters")
        .join(id)
        .join(OPERATIONS)
        .join(operation_id);
    let operation = read_operation(root, &relative)?;
    let recipe = &operation.recipe;
    if operation.operation_id != operation_id
        || digest(&serde_json::to_vec(recipe).map_err(err)?) != operation_id
        || recipe.format != 1
        || recipe.binding.format != 1
        || recipe.purpose != "textures"
        || !valid_note(&recipe.note)
        || targets(&recipe.targets)? != recipe.targets
        || recipe.binding.project != project
        || recipe.binding.character != id
        || recipe.binding.revision != revision
    {
        return Err("The saved Workbench recipe does not match this operation.".into());
    }

    let response = |candidate: &Correction, saved_revision, replay| {
        let mut result=json!({
            "operationId": operation_id, "candidateArtifactId": candidate.model.sha256,
            "auditSha256": candidate.proof.sha256, "status":"pending-review",
            "workflowRevision": saved_revision, "idempotent": replay, "reviewApproved":false
        });
        if let Some(id)=&recipe.masked_request_id {
            result["maskedRequestId"]=json!(id);
            result["outsideMaskPixelsPreserved"]=json!(true);
            result["alphaPreserved"]=json!(true);
        }
        result
    };
    let (references, route) = match scope.load() {
        Ok(pair) => pair,
        Err(original) => {
            let retry = revision.checked_add(1).ok_or_else(|| original.clone())?;
            let retry_scope = RigMcpScope::new(root, project, id, retry)?;
            let (references, route) = retry_scope.load().map_err(|_| original.clone())?;
            let pending = route.pending_character_correction().ok_or(original)?;
            let (source, preview) = route.texture_base().ok_or("Missing Workbench source.")?;
            let _lock = route.guard(&dir)?;
            character_workbench_context(root, project, id, retry, &source.sha256)?;
            if pending.proof.bytes > 2 * 1024 * 1024 {
                return Err("Saved Workbench audit is too large.".into());
            }
            let mut bytes = Vec::new();
            let stamp =
                retry_scope.verify(&pending.proof, &mut bytes, "Workbench correction audit")?;
            let proof: Value = serde_json::from_slice(&bytes).map_err(err)?;
            let rig = route.returned_rig().ok_or("Missing approved rig.")?;
            if proof["binding"] != json!(recipe.binding)
                || preview.sha256 != recipe.preview
                || !scoped_receipt_matches(&proof, &operation, &pending.model.sha256)
                || !texture_audit_ok(&proof, rig.triangles, rig.bones)
            {
                return Err("A different Workbench correction is pending.".into());
            }
            let mut pins=vec![(&pending.proof,stamp)];
            if let Some(id)=&recipe.masked_request_id {
                let mask=super::super::super::masked_return::MaskedReturn::open(root,&recipe.binding.character,&source.sha256,&route,id)?;
                if !mask.matches_receipt(&proof){
                    return Err("The pending candidate is missing its exact saved mask audit.".into());
                }
                let model=retry_scope.verify(&pending.model,io::sink(),"Pending masked Character candidate")?;
                pins.push((&pending.model,model));
                mask.recheck(root)?;
            }
            verify_checkpoint(root, &relative, source)?;
            retry_scope.recheck(&references, &route, &pins)?;
            return Ok(response(pending, retry, true));
        }
    };
    if route.polish.corrections.versions.len() >= MAX_CANDIDATES {
        return Err("The Workbench route changed or its revision history is full.".into());
    }
    let rig = route.returned_rig().ok_or("Missing approved rig.")?;
    let (source, before_preview) = route.texture_base().ok_or("Missing Workbench source.")?;
    let pin = route.workbench_binding(&dir)?;
    if recipe.binding != pin || recipe.preview != before_preview.sha256 {
        return Err("This Workbench operation no longer owns the active source.".into());
    }

    character_workbench_context(root, project, id, revision, &source.sha256)?;
    let mask=recipe.masked_request_id.as_deref().map(|id|
        super::super::super::masked_return::MaskedReturn::open(root,&recipe.binding.character,&source.sha256,&route,id)).transpose()?;
    verify_checkpoint(root, &relative, source)?;
    let scratch = tempfile::Builder::new()
        .prefix("aetherflow-workbench-managed-")
        .tempdir()
        .map_err(err)?;
    let work = scratch.path().canonicalize().map_err(err)?;
    let outputs = work.join("outputs");
    let snapshot_path = work.join("snapshot.blend");
    let output = outputs.join("corrected.blend");
    let input = work.join("source.blend");
    let create = |path: &Path| {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(err)
    };
    let mut snapshot = create(&snapshot_path)?;
    let candidate = copy_working(root, &relative, &mut snapshot)?;
    snapshot.sync_all().map_err(err)?;
    drop(snapshot);
    if candidate == pin.source || candidate == pin.rig {
        return Err("Save a texture change before submitting the Workbench operation.".into());
    }
    let mut baseline = create(&input)?;
    scope.verify(source, &mut baseline, "Workbench source BLEND")?;
    baseline.sync_all().map_err(err)?;
    drop(baseline);
    setup_polish(&work)?;
    fs::rename(snapshot_path, &output).map_err(err)?;
    let preview = outputs.join("corrected.glb");
    let request = json!({
        "input":input, "inputHash":pin.source, "output":output,
        "outputHash":candidate, "preview":preview, "operationId":operation_id, "targetObjects":recipe.targets,
        "maskedPayloadEvidence":mask.is_some()
    });
    let mut proof = polish_request(
        &work,
        "stage14_texture.py",
        "workbench-scoped-audit",
        &request,
    )?;
    if !scoped_receipt_matches(&proof, &operation, &candidate)
        || proof["choice"] != "workbench"
        || !texture_audit_ok(&proof, rig.triangles, rig.bones)
        || !proof["changedMaps"]
            .as_array()
            .is_some_and(|m| !m.is_empty() && m.len() <= MAX_TARGETS)
    {
        return Err("Scoped audit failed to prove this exact Workbench correction.".into());
    }
    if let Some(mask)=&mask {
        proof["maskedReturn"]=mask.verify_changed_maps(root,&outputs,&proof)?;
        // The report records hashes and checked pixel counts, not names of
        // scratch files that no longer exist after the operation returns.
        for row in proof["changedMaps"].as_array_mut().into_iter().flatten() {
            if let Some(change)=row.as_object_mut(){change.remove("packedBytes");}
        }
    }
    let (preview_file, scene) = checked_preview(preview, &proof, rig.triangles, rig.bones)?;
    let _lock = route.guard(&dir)?;
    if let Some(mask)=&mask {mask.recheck(root)?;}
    character_workbench_context(root, project, id, revision, &source.sha256)?;
    if route.workbench_binding(&dir)? != pin
        || read_operation(root, &relative)? != operation
        || copy_working(root, &relative, io::sink())? != candidate
    {
        return Err("The Workbench operation changed during the audit.".into());
    }
    verify_checkpoint(root, &relative, source)?;
    scope.recheck(&references, &route, &[])?;
    let next =
        route.publish_character_correction(&dir, &work, output, pin, proof, preview_file, scene)?;
    Ok(response(
        next.pending_character_correction().unwrap(),
        next.revision,
        false,
    ))
}

#[cfg(test)]
mod submit_tests {
    use super::*;

    fn recipe() -> Recipe {
        Recipe {
            masked_request_id:None,
            format: 1,
            binding: Binding {
                format: 1,
                project: "project-TestWorkbench".into(),
                character: "character-AABBCC".into(),
                revision: 1,
                rig: "a".repeat(64),
                rig_proof: "c".repeat(64),
                source: "a".repeat(64),
                source_proof: "c".repeat(64),
            },
            preview: "d".repeat(64),
            purpose: "textures".into(),
            note: "Clean the spots.".into(),
            targets: vec!["Hair".into(), "Head".into()],
        }
    }

    #[test]
    fn managed_scope_audit_requires_exact_proof_and_unique_changed_subset() {
        let recipe = recipe();
        let operation = Operation {
            operation_id: digest(&serde_json::to_vec(&recipe).unwrap()),
            recipe,
        };
        let hash = "b".repeat(64);
        let proof = json!({
            "operationId":operation.operation_id, "targetObjects":["Hair","Head"],
            "changedObjects":["Head"], "sourceHash":operation.recipe.binding.source,
            "outputHash":hash, "packedOnlyVerified":true, "protectedObjectsVerified":true
        });
        assert!(scoped_receipt_matches(&proof, &operation, &hash));
        for (key, wrong) in [
            ("operationId", json!("wrong")),
            ("sourceHash", json!(hash)),
            ("outputHash", json!(null)),
            ("targetObjects", json!(["Head", "Hair"])),
            ("packedOnlyVerified", json!(false)),
            ("protectedObjectsVerified", json!(false)),
            ("changedObjects", json!([])),
            ("changedObjects", json!(["Body"])),
            ("changedObjects", json!(["Head", "Head"])),
            ("changedObjects", json!([17])),
        ] {
            let mut invalid = proof.clone();
            invalid[key] = wrong;
            assert!(
                !scoped_receipt_matches(&invalid, &operation, &hash),
                "{key}"
            );
        }
    }

    /// Prepare this fixture with tools/test_managed_workbench_submit.py.
    #[test]
    #[ignore = "requires generated phase-13 test project and synthetic Blender runner"]
    #[cfg(unix)]
    fn managed_workbench_submit_fixture() {
        use std::os::unix::fs::symlink;
        let root = PathBuf::from(std::env::var_os("AF_MANAGED_WORKBENCH_FIXTURE").unwrap());
        let project = "project-WbAlpha12345";
        let id = "character-AABBCC";
        let dir = root.join("characters").join(id);
        let index = dir.join(crate::production::INDEX);
        let original_index = fs::read(&index).unwrap();
        let route = Route::open(&dir).unwrap();
        let revision = route.revision;
        let (source, _) = route.texture_base().unwrap();
        let source_path = source.path(&dir);
        let original = fs::read(&source_path).unwrap();
        let begin = begin_character_correction(
            &root,
            project,
            BeginCharacterCorrection {
                project_id: project.into(),
                id: id.into(),
                expected_revision: revision,
                artifact_id: source.sha256.clone(),
                expected_source_hash: source.sha256.clone(),
                purpose: "textures".into(),
                note: "Scoped correction fixture.".into(),
                target_objects: vec!["Atelier_head".into(), "Atelier_hair".into()],
                masked_request_id:None,
            },
        )
        .unwrap();
        let operation = begin["operationId"].as_str().unwrap();
        let folder = dir.join(OPERATIONS).join(operation);
        let working = folder.join(COPY);
        let checkpoint = folder.join(CHECKPOINT);
        let receipt = folder.join(OPERATION);
        let submit = || submit_managed(&root, project, id, revision, operation);
        let fail = |out: R<Value>, expected: &str| {
            let problem = out.unwrap_err();
            assert!(problem.contains(expected), "{expected}: {problem}");
            assert_eq!(fs::read(&index).unwrap(), original_index);
            assert_eq!(fs::read(&source_path).unwrap(), original);
        };
        fail(
            submit_managed(&root, project, id, revision, "../working.blend"),
            "exact Workbench operation ID",
        );
        fail(
            submit_managed(&root, "project-WbBeta123456", id, revision, operation),
            "does not match",
        );
        fail(
            submit_managed(&root, project, id, revision - 1, operation),
            "does not match",
        );
        fail(submit(), "Save a texture change");
        let raw = fs::read(&receipt).unwrap();
        let mut changed: Value = serde_json::from_slice(&raw).unwrap();
        changed["recipe"]["note"] = json!("tampered");
        fs::write(&receipt, serde_json::to_vec(&changed).unwrap()).unwrap();
        fail(submit(), "does not match");
        fs::write(&receipt, raw).unwrap();
        fs::write(&checkpoint, b"wrong").unwrap();
        fail(submit(), "checkpoint no longer matches");
        fs::write(&checkpoint, &original).unwrap();
        fs::remove_file(&working).unwrap();
        symlink(&source_path, &working).unwrap();
        fail(submit(), "exact managed Workbench operation file");
        fs::remove_file(&working).unwrap();
        let extra = root.join("unrelated.blend");
        fs::write(&extra, &original).unwrap();
        fs::hard_link(&extra, &working).unwrap();
        fail(submit(), "exact managed Workbench operation file");
        fs::remove_file(&working).unwrap();
        for (edit, error) in [
            ("wrong-proof", "Scoped audit failed"),
            ("linked", "Fixture rejects linked"),
            ("shared", "Fixture rejects shared"),
            ("concurrent", "changed during the audit"),
        ] {
            fs::write(&working, [&original[..], edit.as_bytes()].concat()).unwrap();
            fail(submit(), error);
        }
        let edited = [&original[..], b"private texture"].concat();
        fs::write(&working, &edited).unwrap();
        let first = submit().unwrap();
        assert_eq!(first["candidateArtifactId"], digest(&edited));
        assert_eq!(first["status"], "pending-review");
        assert_eq!(first["workflowRevision"], revision + 1);
        assert_eq!(first["idempotent"], false);
        let reloaded = Route::open(&dir).unwrap();
        assert_eq!(reloaded.completed, 13);
        assert!(reloaded.accepted_character_correction().is_none());
        let pending = reloaded.pending_character_correction().unwrap();
        assert_eq!(fs::read(pending.model.path(&dir)).unwrap(), edited);
        assert_eq!(fs::read(&source_path).unwrap(), original);
        assert_eq!(fs::read(&checkpoint).unwrap(), original);
        let pending_index = fs::read(&index).unwrap();
        let second = submit().unwrap();
        assert_eq!(second["candidateArtifactId"], first["candidateArtifactId"]);
        assert_eq!(second["idempotent"], true);
        assert_eq!(fs::read(&index).unwrap(), pending_index);
        reloaded
            .review_character_correction(&dir, &pending.model.sha256, true)
            .unwrap();
        assert!(submit().is_err());
        assert!(
            Route::open(&dir)
                .unwrap()
                .accepted_character_correction()
                .is_some()
        );
    }
}

#[test]
#[ignore="requires the real saved object-scoped Workbench correction produced by Blender"]
fn exact_saved_unmasked_scoped_workbench_reaudit_is_read_only(){
    check_saved_scoped_reaudit("AETHERFLOW_QA_SCOPED_WORKBENCH_PROJECT",false);
}

#[test]
#[ignore="requires genuine native sealed brush request and real masked Blender return"]
fn exact_saved_masked_workbench_reopens_and_verifies_pixels_read_only(){
    check_saved_scoped_reaudit("AETHERFLOW_QA_MASKED_WORKBENCH_PROJECT",true);
}

#[cfg(test)]
fn check_saved_scoped_reaudit(env:&str,masked:bool){
    use std::{io::Write,process::{Command,Stdio}};
    let root=PathBuf::from(std::env::var_os(env).unwrap());
    let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").unwrap();
    let (_,project)=crate::projects::inspect_project(&root).unwrap();
    let cat=crate::characters::Catalog::open(&root).unwrap();
    let card=cat.selected().or_else(||cat.entries.first()).unwrap();
    let dir=card.path(&root);
    let route=Route::open(&dir).unwrap();
    let args=route.scoped_workbench_reaudit_args(&root,&project.id,&card.id).unwrap();
    let c=direct_pending(&route).unwrap();
    let operation_id=args["operationId"].as_str().unwrap();
    let relative=scoped_relative(&card.id,operation_id).unwrap();
    let op=read_operation(&root,&relative).unwrap();
    assert_eq!(op.recipe.masked_request_id.is_some(),masked);
    assert!(!root.join(relative.join(COPY)).exists(),"audit must not require an editable copy");
    assert!(route.saved_workbench_reaudit_pins(&dir).is_none(),"plain Workbench cannot attest a scoped result");
    let capture=||{
        fn walk(root:&Path,dir:&Path,m:&mut BTreeMap<PathBuf,String>){
            for f in fs::read_dir(dir).unwrap(){
                let f=f.unwrap().path();
                if f.is_dir(){walk(root,&f,m);}
                else{m.insert(f.strip_prefix(root).unwrap().to_owned(),digest(&fs::read(&f).unwrap()));}
            }
        }
        let mut m=BTreeMap::new();
        walk(&root,&root,&mut m);
        m
    };
    let run=|calls:Vec<Value>|{
        let mut child=Command::new(&bin).arg("--project-mcp").arg(&root)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut pipe=child.stdin.take().unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        for (i,params) in calls.into_iter().enumerate(){
            writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":i+2,"method":"tools/call","params":params})).unwrap();
        }
        drop(pipe);
        let out=child.wait_with_output().unwrap();assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().lines().skip(1).map(|line|{
            let v:Value=serde_json::from_str(line).unwrap();
            serde_json::from_str::<Value>(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        }).collect::<Vec<_>>()
    };
    let validate=|arguments:Value|json!({"name":"guided_validate","arguments":arguments});
    let mut stale=args.clone();stale["expectedRevision"]=json!(route.revision+1);
    let mut wrong=args.clone();wrong["operationId"]=json!("0".repeat(64));
    let mut wrong_model=args.clone();wrong_model["expectedTextureModelSha256"]=json!(c.proof.sha256);
    let mut wrong_mask=args.clone();
    if masked {wrong_mask.as_object_mut().unwrap().remove("expectedMaskRequestId");}
    else {wrong_mask["expectedMaskRequestId"]=json!("a".repeat(64));}
    let before=capture();
    let replies=run(vec![json!({"name":"guided_workflow_get","arguments":{"id":card.id}}),
        validate(stale),validate(wrong),validate(wrong_model),validate(wrong_mask),validate(args.clone())]);
    assert_eq!(replies[0]["data"]["savedScopedWorkbenchReaudit"]["arguments"],args);
    assert!(replies[0]["data"].get("savedWorkbenchReaudit").is_none());
    for n in 1..=4{assert_eq!(replies[n]["ok"],false,"{:?}",replies[n]);}
    assert_eq!(replies[5]["ok"],true,"{:?}",replies[5]);
    let got=&replies[5]["data"];
    assert_eq!(got["targetObjects"],json!(["Atelier_head"]));
    assert_eq!(got["changedObjects"],json!(["Atelier_head"]));
    for k in ["packedOnlyVerified","protectedObjectsVerified","restPreviewMatches"]{assert_eq!(got[k],true);}
    assert_eq!(capture(),before);
    let mut paths=vec![root.join(relative.join(OPERATION)),root.join(relative.join(CHECKPOINT)),c.preview.path(&dir)];
    if masked {
        let check=&got["freshMaskedEvidence"];
        let id=op.recipe.masked_request_id.as_deref().unwrap();
        assert_eq!(check["requestId"],id);
        assert_eq!(check["outsideMaskPixelsPreserved"],true);
        assert_eq!(check["alphaPreserved"],true);
        assert_eq!(check["maps"][0]["changedPixels"],1);
        let exact=route.masked_requests.iter().find(|m|m.intent_sha256==id).unwrap();
        paths.extend([exact.original.path(&dir),exact.mask.path(&dir)]);
    }else{assert_eq!(got["freshMaskedEvidence"],Value::Null);}
    for path in paths {
        let original=fs::read(&path).unwrap();
        let mut broken=original.clone();broken[12]^=1;fs::write(&path,broken).unwrap();
        let damaged=capture();
        assert_eq!(run(vec![validate(args.clone())])[0]["ok"],false);
        assert_eq!(capture(),damaged);
        fs::write(&path,original).unwrap();
    }
    assert_eq!(capture(),before);
}
