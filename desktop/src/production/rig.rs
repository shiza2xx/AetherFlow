//! Mesh-only derivative for manual rigging; a verified handoff never pretends
//! that Tripo has built or returned a skeleton.
use super::{groups::*, *};
use serde_json::{Value, json};
use std::time::Duration;
mod returned;

const VERIFY: &str = include_str!("stage11_verify.py");
const FINGERPRINT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py"
);
const MAX_RIG_REVISIONS: usize = 12;
const POSITION_TOLERANCE: f64 = 0.000025;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RigState {
    sources: Vec<RigSource>,
    handoffs: Vec<RigHandoff>,
    source: Option<usize>,
    handoff: Option<usize>,
    #[serde(default)]
    returned: returned::ReturnedState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigSource {
    pub mesh: Artifact,
    pub baseline: Artifact,
    pub geometry: Artifact,
    pub surface: Artifact,
    pub triangles: usize,
    pub groups: usize,
    fit: String,
    fit_report: String,
    partition: String,
}
impl RigSource {
    fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.mesh, &self.baseline, &self.geometry, &self.surface].into_iter()
    }

    fn handoff_document(&self) -> Value {
        json!({"format":1,"step":"rig-manual","submitted":false,"remoteRigVerified":false,
          "upload":{"path":"rig-source.fbx","sha256":self.mesh.sha256,"bytes":self.mesh.bytes},
          "fittedModelSha256":self.fit,"fitReportSha256":self.fit_report,
          "rigBaselineSha256":self.baseline.sha256,"surfaceBaselineSha256":self.surface.sha256,
          "geometryBaselineSha256":self.geometry.sha256,"partitionSha256":self.partition,
          "triangles":self.triangles,"groups":self.groups})
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigHandoff {
    source: usize,
    pub receipt: Artifact,
}

pub(super) struct RigMcpScope<'a> {
    root: &'a Path,
    project_id: &'a str,
    character_id: &'a str,
    expected_revision: u64,
    folder: PathBuf,
}
impl<'a> RigMcpScope<'a> {
    pub(super) fn new(
        root: &'a Path,
        project_id: &'a str,
        character_id: &'a str,
        expected_revision: u64,
    ) -> R<Self> {
        if !crate::characters::valid_id(character_id) {
            return Err("Use an exact native character card ID.".into());
        }
        let folder = Path::new("characters").join(character_id);
        Ok(Self {
            root,
            project_id,
            character_id,
            expected_revision,
            folder,
        })
    }
    pub(super) fn load(&self) -> R<(Vec<String>, Route)> {
        let Self {
            root,
            project_id,
            character_id,
            expected_revision,
            folder,
        } = self;
        let (actual, info) = crate::projects::inspect_project(root)
            .map_err(|_| "Cannot read the MCP project. Reconnect.")?;
        if actual != *root || info.id != *project_id {
            return Err("The MCP project has changed. Reconnect.".to_owned());
        }
        let catalog =
            crate::projects::open_regular_member(root, Path::new(crate::characters::INDEX))
                .and_then(crate::characters::Catalog::from_stream)
                .map_err(|_| "Cannot read the saved character catalog.")?;
        let card = catalog
            .get(character_id)
            .ok_or("Character not found in this project.")?;
        let route = match crate::projects::checked(root, &folder.join(INDEX))
            .map_err(|_| "Cannot inspect the production index.")?
        {
            None => Route::default(),
            Some(_) => crate::projects::open_regular_member(root, &folder.join(INDEX))
                .and_then(Route::from_stream)
                .map_err(|_| "Cannot read the saved production index.")?,
        };
        let references = card
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect::<Vec<_>>();
        route.check_source(&references)?;
        if route.revision != *expected_revision {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        Ok((references, route))
    }

    fn open(&self, a: &Artifact) -> R<File> {
        crate::projects::open_regular_member(self.root, &a.path(&self.folder))
            .map_err(|_| "Cannot open the registered rig handoff file or return evidence.".into())
    }

    pub(super) fn verify(&self, a: &Artifact, sink: impl Write, label: &str) -> R<fs::Metadata> {
        let file = self.open(a)?;
        let stamp = file
            .metadata()
            .map_err(|_| format!("Cannot read {label} metadata."))?;
        if stamp.len() != a.bytes
            || crate::projects::stream(file, sink, a.bytes)
                .map_err(|_| format!("Cannot verify {label} bytes."))?
                .1
                != a.sha256
        {
            return Err(format!("Saved {label} failed its SHA-256 check."));
        }
        Ok(stamp)
    }

    fn receipt(&self, a: &Artifact, source: &RigSource) -> R<fs::Metadata> {
        if a.bytes > 32 * 1024 {
            return Err("Saved rig handoff receipt is too large.".into());
        }
        let mut recipe = Vec::new();
        let stamp = self.verify(a, &mut recipe, "rig handoff receipt")?;
        if serde_json::from_slice::<Value>(&recipe).ok().as_ref()
            != Some(&source.handoff_document())
        {
            return Err(
                "Saved rig receipt does not match the active FBX and its source binding.".into(),
            );
        }
        Ok(stamp)
    }

    pub(super) fn recheck(
        &self,
        references: &[String],
        route: &Route,
        files: &[(&Artifact, fs::Metadata)],
    ) -> R<()> {
        let (after_references, after_route) = self.load()?;
        if after_references != references || after_route != *route {
            return Err("The rig binding changed during verification.".into());
        }
        for (file, before) in files {
            let after = self
                .open(file)?
                .metadata()
                .map_err(|_| "Cannot recheck a verified rig file.")?;
            if !crate::viewer_inspect::same_object(before, &after) {
                return Err("A rig file changed during verification.".into());
            }
        }
        Ok(())
    }
}

fn verified_rig_file(a: &Artifact) -> Value {
    json!({"sha256":a.sha256,"sizeBytes":a.bytes,"byteVerification":"sha256Matched"})
}

/// The scope is the registered recipe and managed upload bytes, not a local
/// export directory, an upload to a provider, or a rig-quality check.
pub(crate) fn verify_saved_handoff(
    root: &Path,
    project_id: &str,
    character_id: &str,
    expected_revision: u64,
    expected_receipt_sha: &str,
) -> R<Value> {
    if !valid_digest(expected_receipt_sha) {
        return Err("Use the exact 64-character receipt SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project_id, character_id, expected_revision)?;
    let (references, route) = scope.load()?;
    let receipt = route
        .rig_handoff_receipt()
        .ok_or("No active saved rig handoff.")?;
    if receipt.sha256 != expected_receipt_sha {
        return Err("The requested SHA-256 is not the active rig handoff receipt.".into());
    }
    let source = route.rig_source().ok_or("No active saved rig source.")?;
    let fbx = &source.mesh;
    let recipe_stamp = scope.receipt(receipt, source)?;
    let mesh_stamp = scope.verify(fbx, io::sink(), "rig-source FBX")?;
    scope.recheck(
        &references,
        &route,
        &[(receipt, recipe_stamp), (fbx, mesh_stamp)],
    )?;
    Ok(json!({
        "scope":"savedLocalRigHandoff","projectId":project_id,"characterId":character_id,
        "revision":route.revision,"handoffStep":"rig-manual",
        "receipt":verified_rig_file(receipt), "fbx":verified_rig_file(fbx),
        "binding":{"fittedModelSha256":source.fit,"partitionSha256":source.partition,
          "recordedTriangles":source.triangles,"recordedGroups":source.groups},
        "exportDirectoryChecked":false,"providerSubmissionVerified":false,"returnedRigVerified":false,
    }))
}
const LOCAL_RIG_HANDOFF_README: &str = "Upload only rig-source.fbx to Tripo Studio for manual rigging.
Do not remesh or substitute the original source. Keep handoff.json locally with the exported rig.
Creating this folder does not submit a job or verify a returned rig.
";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PrepareRigHandoffMcp {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_fbx_sha256: String,
}

fn verify_local_rig_handoff<const N: usize>(
    root: &Path,
    directory: &Path,
    files: [(&str, u64, &str); N],
) -> R<()> {
    let relative = directory.strip_prefix(root).map_err(err)?;
    if crate::projects::checked(root, relative)?.is_none()
        || crate::projects::directory(directory)? != directory
        || fs::read_dir(directory).map_err(err)?.count() != files.len()
    {
        return Err("The local rig packet is not the exact verified directory.".into());
    }
    for (name, bytes, sha) in files {
        let f = crate::projects::open_regular_member(root, &relative.join(name))?;
        if f.metadata().map_err(err)?.len() != bytes
            || crate::projects::stream(f, io::sink(), bytes)?.1 != sha
        {
            return Err("The local rig packet contains a missing or changed file.".into());
        }
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct ExportSavedHandoff {
    project_id:String,
    id:String,
    expected_revision:u64,
    expected_receipt_sha256:String,
}

/// Materialize the same retained rig handoff from its registered bytes.
/// Unlike preparing a handoff, this can neither allocate a receipt nor
/// update the production route. A nonempty damaged destination is a refusal.
pub(crate) fn export_saved_rig_handoff(
    root:&Path, session:&str, req:ExportSavedHandoff,
)->R<Value>{
    if req.project_id!=session {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_digest(&req.expected_receipt_sha256){
        return Err("Use the exact saved rig handoff receipt SHA-256.".into());
    }
    let scope=RigMcpScope::new(root,session,&req.id,req.expected_revision)?;
    let (references,before)=scope.load()?;
    let receipt=before.rig_handoff_receipt()
        .filter(|r|r.sha256==req.expected_receipt_sha256)
        .ok_or("The requested SHA-256 is not the active rig handoff receipt.")?;
    let source=before.rig_source().ok_or("No active saved rig source.")?;
    let binding=super::staged_return::Scope::new(root,session,&req.project_id,
        &req.id,req.expected_revision,&references)?;
    let _locks=binding.lock_for_commit(&before)?;
    before.verify_package_source(&binding.folder,source)?;
    let recipe_stamp=scope.receipt(receipt,source)?;
    let input_stamp=scope.verify(&source.mesh,io::sink(),"rig-source FBX")?;
    let guard=||scope.recheck(&references,&before,&[(receipt,recipe_stamp.clone()),(&source.mesh,input_stamp.clone())]);
    let readme=LOCAL_RIG_HANDOFF_README.as_bytes();
    let readme_sha=digest(readme);
    let files=[
        ("rig-source.fbx",source.mesh.bytes,source.mesh.sha256.as_str()),
        ("handoff.json",receipt.bytes,receipt.sha256.as_str()),
        ("README.txt",readme.len() as u64,readme_sha.as_str()),
    ];
    let parent=binding.folder.join("rig-handoffs");
    let directory=parent.join(&receipt.sha256);
    let relative=directory.strip_prefix(root).map_err(err)?;
    let existed=crate::projects::checked(root,relative)?.is_some();
    if existed{
        verify_local_rig_handoff(root,&directory,files)
            .map_err(|_|"The existing rig handoff directory is not exact; no file was overwritten.")?;
        guard()?;
    }else{
        owned_dir(&parent,true)?;
        let temp=tempfile::Builder::new().prefix(".rig-handoff-reissue-").tempdir_in(&parent).map_err(err)?;
        copy_checked(&source.mesh.path(&binding.folder),&temp.path().join("rig-source.fbx"),&source.mesh)?;
        copy_checked(&receipt.path(&binding.folder),&temp.path().join("handoff.json"),receipt)?;
        let mut readme_file=OpenOptions::new().write(true).create_new(true).open(temp.path().join("README.txt")).map_err(err)?;
        readme_file.write_all(readme).and_then(|_|readme_file.sync_all()).map_err(err)?;
        drop(readme_file);
        verify_local_rig_handoff(root,temp.path(),files)?;
        sync_dir(temp.path());
        guard()?;
        owned_dir(&parent,false)?;
        super::publish_reference_folder(temp.path(),&directory).map_err(err)?;
        sync_dir(&parent);
        verify_local_rig_handoff(root,&directory,files)?;
    }
    let path=relative.to_str().ok_or("Invalid project-relative rig handoff path.")?
        .replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":session,"characterId":req.id,"revision":before.revision,
        "scope":"savedLocalRigHandoff","receiptSha256":receipt.sha256,"packageDirectory":path,
        "files":files.into_iter().map(|(name,bytes,sha)|json!({"name":name,"bytes":bytes,"sha256":sha})).collect::<Vec<_>>(),
        "status":if existed{"already-intact"}else{"reissued-exact"},
        "stageAdvanced":false,"newReceiptRegistered":false,"startsBlender":false}))
}

/// Restore the legacy manual-rig ZIP without changing the saved package or stage.
pub(crate) fn prepare_manual_rig_archive(
    root: &Path,
    session: &str,
    req: ExportSavedHandoff,
) -> R<Value> {
    const LEAF: &str = "rig-studio-handoff.zip";
    if req.project_id != session || !valid_digest(&req.expected_receipt_sha256) {
        return Err("Use the exact project and saved manual-rig receipt.".into());
    }
    let scope = RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (refs, route) = scope.load()?;
    let source = route.rig_source().filter(|_| route.completed == 11)
        .ok_or("Open the exact active manual Rig handoff first.")?;
    let receipt = route.rig_handoff_receipt().filter(|r| r.sha256 == req.expected_receipt_sha256)
        .ok_or("Prepare the exact local manual rig receipt first.")?;
    if source.mesh.extension != "fbx" || source.baseline.extension != "blend" {
        return Err("The verified manual rig source must be an FBX and editable Blender baseline.".into());
    }
    let binding = super::staged_return::Scope::new(root, session, &req.project_id,
        &req.id, req.expected_revision, &refs)?;
    let _guard = binding.lock_for_commit(&route)?;
    route.verify_package_source(&binding.folder, source)?;
    let members = [
        ("character-mesh-only.fbx".to_owned(), &source.mesh),
        ("geometry-baseline.blend".to_owned(), &source.baseline),
    ];
    let stamps = [
        (receipt, scope.receipt(receipt, source)?),
        (&source.mesh, scope.verify(&source.mesh, io::sink(), "mesh-only FBX")?),
        (&source.baseline, scope.verify(&source.baseline, io::sink(), "geometry baseline BLEND")?),
    ];
    let parent = binding.folder.join("rig-studio-archives");
    owned_dir(&parent, true)?;
    let work = tempfile::Builder::new().prefix(".rig-studio-archive-").tempdir_in(&parent).map_err(err)?;
    let parent_stamp = fs::symlink_metadata(&parent).map_err(err)?;
    let (size, sha) = super::early_handoff_directory::write_exact_archive(root, &scope, work.path(), LEAF, &members)?;
    let files = members.iter().map(|(name,a)| json!({"name":name,"bytes":a.bytes,"sha256":a.sha256})).collect::<Vec<_>>();
    let manifest = serde_json::to_vec_pretty(&json!({
        "format":1,"kind":"character-manual-rig-zip","sourceReceiptSha256":receipt.sha256,
        "archive":{"name":LEAF,"bytes":size,"sha256":sha},"members":files,
    })).map_err(err)?;
    let digest = digest(&manifest);
    let directory = parent.join(&digest);
    let relative = directory.strip_prefix(root).map_err(err)?;
    let verify = |dir: &Path| verify_local_rig_handoff(root, dir, [
        (LEAF, size, sha.as_str()), ("handoff.json", manifest.len() as u64, digest.as_str()),
    ]).map_err(|_| "The manual rig ZIP folder is not exact; no files were overwritten.".to_owned());
    let existed = crate::projects::checked(root, relative)?.is_some();
    if !existed {
        OpenOptions::new().create_new(true).write(true).open(work.path().join("handoff.json"))
            .and_then(|mut f| { f.write_all(&manifest)?; f.sync_all() }).map_err(err)?;
        verify(work.path())?;
        scope.recheck(&refs, &route, &stamps)?;
        super::manual_view_prompts::publish_reference_folder_checked(work.path(), &directory, &parent_stamp).map_err(err)?;
        sync_dir(&parent);
    }
    verify(&directory)?;
    scope.recheck(&refs, &route, &stamps)?;
    let package = relative.to_str().ok_or("Invalid manual rig archive path.")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    Ok(json!({"projectId":session,"characterId":req.id,"workflowRevision":route.revision,
        "receiptSha256":digest,"sourceReceiptSha256":receipt.sha256,"packageDirectory":package,
        "archive":{"name":LEAF,"bytes":size,"sha256":sha,"members":files},
        "status":if existed{"already-intact"}else{"materialized-exact"},
        "stageAdvanced":false,"startsBlender":false,"uploaded":false}))
}

pub(crate) fn prepare_local_rig_handoff(
    root: &Path,
    session: &str,
    req: PrepareRigHandoffMcp,
) -> R<Value> {
    if req.project_id != session {
        return Err("The requested project does not match this session.".into());
    }
    let initial = RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (references, before) = initial.load()?;
    let source = before.rig_source().filter(|_| before.completed == 11)
        .ok_or("Use the active manual Rig handoff with a verified rig-source FBX.")?;
    if source.mesh.sha256 != req.expected_fbx_sha256 {
        return Err("Select the exact verified rig-source FBX SHA-256.".into());
    }
    let scope = super::staged_return::Scope::new(
        root, session, &req.project_id, &req.id, req.expected_revision, &references,
    )?;
    let _locks = scope.lock_for_commit(&before)?;
    let dir = &scope.folder;
    before.verify_package_source(dir, source)?;
    let source_index = before.rig.source.ok_or("Missing rig-source revision.")?;
    let saved = before.rig.handoff.or_else(|| {
        before.rig.handoffs.iter().rposition(|h| h.source == source_index)
    });
    let recipe = source.handoff_document();
    let recipe_bytes = serde_json::to_vec_pretty(&recipe).map_err(err)?;
    let receipt_sha = digest(&recipe_bytes);
    if let Some(i) = saved {
        let receipt = &before.rig.handoffs[i].receipt;
        Route::verify_package_receipt(dir, receipt, source)?;
        if receipt.sha256 != receipt_sha {
            return Err("The exact saved rig receipt uses different bytes. Use the existing native handoff export.".into());
        }
    } else if before.rig.handoffs.len() >= MAX_RIG_REVISIONS {
        return Err("Rig handoff history is full.".into());
    }
    let readme = LOCAL_RIG_HANDOFF_README.as_bytes();
    let readme_sha = digest(readme);
    let members = [
        ("rig-source.fbx", source.mesh.bytes, source.mesh.sha256.as_str()),
        ("handoff.json", recipe_bytes.len() as u64, receipt_sha.as_str()),
        ("README.txt", readme.len() as u64, readme_sha.as_str()),
    ];
    let parent = dir.join("rig-handoffs");
    let managed = parent.join(&receipt_sha);
    let relative = managed.strip_prefix(root).map_err(err)?;
    let exists = crate::projects::checked(root, relative)?.is_some();
    if exists {
        verify_local_rig_handoff(root, &managed, members)?;
    } else {
        owned_dir(&parent, true)?;
        let tmp = tempfile::Builder::new().prefix(".rig-handoff-").tempdir_in(&parent).map_err(err)?;
        copy_checked(&source.mesh.path(dir), &tmp.path().join("rig-source.fbx"), &source.mesh)?;
        for (name, bytes) in [("handoff.json", recipe_bytes.as_slice()), ("README.txt", readme)] {
            let mut f = OpenOptions::new().write(true).create_new(true).open(tmp.path().join(name)).map_err(err)?;
            f.write_all(bytes).and_then(|_| f.sync_all()).map_err(err)?;
        }
        verify_local_rig_handoff(root, tmp.path(), members)?;
        sync_dir(tmp.path());
        if scope.load()? != before {
            return Err("The rig-source scope changed while preparing the packet.".into());
        }
        before.verify_package_source(dir, source)?;
        owned_dir(&parent, false)?;
        super::publish_reference_folder(tmp.path(), &managed).map_err(err)?;
        sync_dir(&parent);
    }
    verify_local_rig_handoff(root, &managed, members)?;
    let mut next = before.clone();
    if let Some(i) = saved {
        if next.rig.handoff != Some(i) {
            next.rig.handoff = Some(i);
            next.save(dir)?;
        }
    } else {
        let manifest = store_json(dir, "rig-studio-handoff.json", &recipe)?;
        if manifest.sha256 != receipt_sha {
            return Err("The managed receipt changed while registering the verified packet.".into());
        }
        next.rig.handoff = Some(next.rig.handoffs.len());
        next.rig.handoffs.push(RigHandoff { source: source_index, receipt: manifest });
        next.save(dir)?;
    }
    let path = relative.to_str().ok_or("Invalid project-relative rig handoff path.")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    Ok(json!({
        "projectId":session,"id":req.id,"workflowRevision":next.revision,"completed":next.completed,
        "packageDirectory":path,"receiptSha256":receipt_sha,
        "files":members.into_iter().map(|(name,bytes,sha)|json!({"name":name,"bytes":bytes,"sha256":sha})).collect::<Vec<_>>(),
        "reused":exists,"submitted":false,"remoteRigVerified":false,"stageAdvanced":false,
    }))
}

pub(crate) use returned::{
    AuditReceiveRigMcp, StageRigReturnMcp, audit_receive_rig_mcp, audit_rig_return, file_rig_return, restore_rig_return, stage_rig_return_mcp, verify_saved_return,
};

fn validated_counts(
    proof: &Value,
    source: &str,
    baseline: &str,
    mesh: &str,
    run: &GroupRun,
    triangles: usize,
) -> R<()> {
    if proof["schemaVersion"] != 1
        || proof["autoexec"] != "disabled"
        || proof["sourceHash"] != source
        || proof["baselineHash"] != baseline
        || proof["fbxHash"] != mesh
        || proof["triangles"] != triangles
        || triangles == 0
        || !proof["blenderVersion"]
            .as_str()
            .and_then(|v| v.split_whitespace().next())
            .is_some_and(ok_version)
        || ![
            "reopenedFbx",
            "staticMeshOnly",
            "baselineSurfacesPreserved",
            "fbxGeometryPreserved",
            "meshMaterialsAndAnimationAbsent",
        ]
        .iter()
        .all(|k| proof[*k] == true)
        // Blender can use scientific notation; JSON Number equality here is lexical.
        || proof["tolerance"].as_f64() != Some(POSITION_TOLERANCE)
        || !proof["maxPositionError"]
            .as_f64()
            .is_some_and(|v| (0.0..=POSITION_TOLERANCE).contains(&v))
    {
        return Err("Independently reopened rig FBX or its baseline did not verify.".into());
    }
    let groups = rows(proof, "groups")?;
    let expected = run
        .groups
        .iter()
        .map(|g| format!("Atelier_{}", g.id))
        .collect::<std::collections::BTreeSet<_>>();
    let mut group_names = std::collections::BTreeSet::new();
    let mut count = 0usize;
    for row in groups {
        if !group_names.insert(text(row, "name")?.to_owned())
            || !["geometrySha256", "surfaceSha256"]
                .iter()
                .all(|k| row[*k].as_str().is_some_and(valid_digest))
            || !["baselineMaxError", "fbxMaxError"].iter().all(|k| {
                row[*k]
                    .as_f64()
                    .is_some_and(|v| (0.0..=POSITION_TOLERANCE).contains(&v))
            })
        {
            return Err("Malformed rig-source mesh correspondence proof.".into());
        }
        let tris = row["triangles"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("Missing source triangle counts.")?;
        if row["fbxMatchedTriangles"] != tris
            || row["vertices"].as_u64().unwrap_or(0) < 3
            || row["fbxVertices"].as_u64().unwrap_or(0) < 3
            || row["uvLayers"].as_array().is_none()
        {
            return Err("A rig source group did not completely round-trip.".into());
        }
        count = count
            .checked_add(usize::try_from(tris).map_err(err)?)
            .ok_or("Triangle count overflow.")?;
    }
    if expected != group_names || count != triangles {
        return Err("Rig-source proof does not cover every approved mesh.".into());
    }
    Ok(())
}

impl Route {
    pub fn rig_source(&self) -> Option<&RigSource> {
        self.rig.source.and_then(|i| self.rig.sources.get(i))
    }
    pub fn rig_handoff_receipt(&self) -> Option<&Artifact> {
        self.rig
            .handoff
            .and_then(|i| self.rig.handoffs.get(i))
            .map(|r| &r.receipt)
    }
    pub(super) fn rig_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.rig
            .sources
            .iter()
            .flat_map(RigSource::artifacts)
            .chain(self.rig.handoffs.iter().map(|h| &h.receipt))
            .chain(self.returned_artifacts())
    }
    pub(super) fn reopen_rig(&mut self, phase: usize) {
        self.reopen_returned(phase);
        if phase <= 10 {
            self.rig.source = None;
        }
        if phase <= 11 {
            self.rig.handoff = None;
        }
    }
    pub(super) fn validate_rig(&self, return_revision: u64) -> R<()> {
        let r = &self.rig;
        if r.sources.len() > MAX_RIG_REVISIONS
            || r.handoffs.len() > MAX_RIG_REVISIONS
            || r.source.is_some() && self.rig_source().is_none()
            || r.handoff.is_some() && self.rig_handoff_receipt().is_none()
            || (self.completed > 10) != r.source.is_some()
            || (self.completed < 11 && r.handoff.is_some())
            || (self.completed > 11 && r.handoff.is_none())
        {
            return Err("Invalid rig-source history or stage approval.".into());
        }
        for s in &r.sources {
            if !artifact_shape(&s.mesh, "fbx")
                || !artifact_shape(&s.baseline, "blend")
                || !artifact_shape(&s.geometry, "json")
                || !artifact_shape(&s.surface, "json")
                || ![&s.fit, &s.fit_report, &s.partition]
                    .into_iter()
                    .all(|h| valid_digest(h))
                || s.triangles == 0
                || !(1..=48).contains(&s.groups)
            {
                return Err("Malformed saved rig source.".into());
            }
        }
        if let Some(s) = self.rig_source() {
            if !self.fitted().is_some_and(|f| {
                f.model.sha256 == s.fit
                    && f.proof.sha256 == s.fit_report
                    && f.preview.triangles == Some(s.triangles)
            }) || !self
                .group_run()
                .is_some_and(|g| g.manifest.sha256 == s.partition && g.groups.len() == s.groups)
            {
                return Err("Rig source does not belong to the approved fitted assembly.".into());
            }
        }
        for h in &r.handoffs {
            if r.sources.get(h.source).is_none() || !artifact_shape(&h.receipt, "json") {
                return Err("Malformed rig handoff receipt.".into());
            }
        }
        if let Some(i) = r.handoff
            && Some(r.handoffs[i].source) != r.source
        {
            return Err("Rig handoff does not match the current FBX export.".into());
        }
        self.validate_returned(return_revision)
    }

    pub fn prepare_rig_source(&self, dir: &Path) -> R<Self> {
        self.prepare_rig_source_checked(dir, || self.guard(dir))
    }

    pub(in crate::production) fn prepare_rig_source_checked<G>(
        &self, dir: &Path, lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
        if self.completed != 10 {
            return Err("Approve the fitted assembly before generating the mesh-only FBX.".into());
        }
        if self.rig.sources.len() >= MAX_RIG_REVISIONS {
            return Err("Rig-source history is full.".into());
        }
        self.verify_fitted(dir)?;
        let fit = self
            .fitted()
            .ok_or("Missing the approved fitted assembly.")?;
        let groups = self
            .group_run()
            .ok_or("Missing the associated partition.")?;
        let triangles = fit
            .preview
            .triangles
            .ok_or("Missing fitted triangle count.")?;
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-rig-source-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        let input = work.join("approved-fit.blend");
        copy_checked(&fit.model.path(dir), &input, &fit.model)?;
        let req = json!({"mode":"rig-source","inputs":[{"path":input,"hash":fit.model.sha256,"source":"fitted"}],
            "outputDirectory":work.join("outputs"),"report":work.join("report.json")});
        let report = blender_report(
            &work,
            &req,
            "rig-source",
            &[("fitted", fit.model.sha256.clone())],
        )?;
        let list = rows(&report, "outputs")?;
        if list.len() != 3 || report["triangulatedDerivative"] != true {
            return Err("Rig source output did not include its verified local baseline.".into());
        }
        let output = |role: &str| -> R<&Value> {
            let exact = list
                .iter()
                .filter(|row| row["role"] == role)
                .collect::<Vec<_>>();
            if exact.len() != 1 {
                return Err(format!("Missing or duplicated output: {role}"));
            }
            Ok(exact[0])
        };
        let mesh = output("rig-source")?;
        let baseline = output("rig-baseline")?;
        let surface = output("surface-baseline")?;
        if report["baselineHash"] != baseline["hash"] {
            return Err("Rig baseline receipt does not match baseline bytes.".into());
        }
        for (row, ext) in [(mesh, "fbx"), (baseline, "blend"), (surface, "json")] {
            let path = PathBuf::from(text(row, "path")?);
            if path.canonicalize().map_err(err)?.parent() != Some(work.join("outputs").as_path())
                || path.extension().is_none_or(|e| e != ext)
                || marked(&path)?.metadata().map_err(err)?.len() > MAX_MODEL
                || !valid_digest(text(row, "hash")?)
            {
                return Err("Rig source output path or metadata failed verification.".into());
            }
        }
        let proof_path = work.join("rig-verification.json");
        let wanted = groups.groups.iter().map(|g| &g.id).collect::<Vec<_>>();
        let verify = json!({"source":input,"baseline":baseline["path"],"fbx":mesh["path"],"report":proof_path,
            "hashes":{"source":fit.model.sha256,"baseline":baseline["hash"],"fbx":mesh["hash"]},"groups":wanted});
        write_json(&work.join("verify-request.json"), &verify)?;
        fs::write(work.join("stage11_verify.py"), VERIFY).map_err(err)?;
        fs::write(work.join("preservation_fingerprint.py"), FINGERPRINT).map_err(err)?;
        let args = [
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--threads",
            "1",
            "--python-exit-code",
            "2",
            "--python",
            "stage11_verify.py",
            "--",
            "verify-request.json",
        ]
        .map(std::ffi::OsStr::new);
        let status = run_blender(&work, &args, "rig-verify.log", Duration::from_secs(300));
        let proof = match json_read(&proof_path, 2 * 1024 * 1024) {
            Ok(p) => p,
            Err(e) => {
                status?;
                return Err(format!("Rig FBX reopen did not return verification: {e}"));
            }
        };
        if let Some(e) = proof["error"].as_str() {
            return Err(format!("Rig export rejected: {e}"));
        }
        status?;
        validated_counts(
            &proof,
            &fit.model.sha256,
            text(baseline, "hash")?,
            text(mesh, "hash")?,
            groups,
            triangles,
        )?;
        let snapshot = json_read(Path::new(text(surface, "path")?), 2 * 1024 * 1024)?;
        if snapshot["schemaVersion"] != 1
            || snapshot["triangulatedDerivative"] != true
            || snapshot["sourceHash"] != fit.model.sha256
            || snapshot["baselineHash"] != baseline["hash"]
        {
            return Err("Surface baseline is not tied to this approved fit.".into());
        }
        let _lock = lock_for_commit()?;
        self.verify_fitted(dir)?;
        let mesh = store_output(dir, &work, mesh, "fbx")?;
        let baseline = store_output(dir, &work, baseline, "blend")?;
        let surface = store_output(dir, &work, surface, "json")?;
        let mut proof = proof;
        proof["fitReportHash"] = json!(fit.proof.sha256);
        proof["partitionHash"] = json!(groups.manifest.sha256);
        proof["surfaceBaselineHash"] = json!(surface.sha256);
        let geometry = store_json(dir, "geometry-baseline.json", &proof)?;
        let new = RigSource {
            mesh,
            baseline,
            geometry,
            surface,
            triangles,
            groups: groups.groups.len(),
            fit: fit.model.sha256.clone(),
            fit_report: fit.proof.sha256.clone(),
            partition: groups.manifest.sha256.clone(),
        };
        let mut next = self.clone();
        next.rig.source = Some(next.rig.sources.len());
        next.rig.sources.push(new);
        next.completed += 1;
        next.save(dir)?;
        Ok(next)
    }

    fn verify_package_source(&self, dir: &Path, source: &RigSource) -> R<()> {
        let fit = self.fitted().ok_or("Missing the approved fitted model.")?;
        for a in source.artifacts().chain([&fit.model, &fit.proof]) {
            let path = a.path(dir);
            let file =
                crate::projects::open_regular_member(dir, path.strip_prefix(dir).map_err(err)?)?;
            if file.metadata().map_err(err)?.len() != a.bytes
                || crate::projects::stream(file, io::sink(), a.bytes)?.1 != a.sha256
            {
                return Err(format!(
                    "Saved rig input {} failed its SHA-256 check.",
                    a.original
                ));
            }
        }
        Ok(())
    }

    fn verify_package_receipt(dir: &Path, receipt: &Artifact, source: &RigSource) -> R<()> {
        if receipt.bytes > 32 * 1024 {
            return Err("Saved rig handoff receipt is too large.".into());
        }
        let path = receipt.path(dir);
        let file = crate::projects::open_regular_member(dir, path.strip_prefix(dir).map_err(err)?)?;
        let mut bytes = Vec::new();
        if crate::projects::stream(file, &mut bytes, receipt.bytes)?.1 != receipt.sha256 {
            return Err("Saved rig handoff receipt failed its SHA-256 check.".into());
        }
        if serde_json::from_slice::<Value>(&bytes).ok().as_ref() != Some(&source.handoff_document())
        {
            return Err(
                "Saved rig receipt does not match the active FBX and its source binding.".into(),
            );
        }
        Ok(())
    }

    pub(super) fn verify_manual_rig_continue(&self, dir: &Path) -> R<()> {
        let receipt = self
            .rig_handoff_receipt()
            .ok_or("Create a local Tripo rig package first.")?;
        let source = self.rig_source().ok_or("No verified rig-source FBX.")?;
        self.verify_package_source(dir, source)?;
        Self::verify_package_receipt(dir, receipt, source)
    }

    pub(super) fn rig_handoff(&self, dir: &Path, destination: &Path) -> R<(Self, PathBuf)> {
        if self.completed != 11 {
            return Err("Open the manual rig handoff stage.".into());
        }
        let source = self.rig_source().ok_or("No verified rig-source FBX.")?;
        let source_index = self.rig.source.ok_or("Missing rig-source revision.")?;
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        self.verify_package_source(dir, source)?;
        let saved = self.rig.handoff.or_else(|| {
            self.rig
                .handoffs
                .iter()
                .rposition(|h| h.source == source_index)
        });
        let manifest = if let Some(index) = saved {
            let a = &self.rig.handoffs[index].receipt;
            Self::verify_package_receipt(dir, a, source)?;
            a.clone()
        } else {
            if self.rig.handoffs.len() >= MAX_RIG_REVISIONS {
                return Err("Rig handoff history is full.".into());
            }
            store_json(dir, "rig-studio-handoff.json", &source.handoff_document())?
        };
        let package = tempfile::Builder::new()
            .prefix("Tripo-Rig-")
            .tempdir_in(&target)
            .map_err(err)?;
        let file_name = "rig-source.fbx";
        copy_checked(
            &source.mesh.path(dir),
            &package.path().join(file_name),
            &source.mesh,
        )?;
        copy_checked(
            &manifest.path(dir),
            &package.path().join("handoff.json"),
            &manifest,
        )?;
        let mut readme = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(package.path().join("README.txt"))
            .map_err(err)?;
        readme.write_all(b"Upload only rig-source.fbx to Tripo Studio for manual rigging.\nDo not remesh or substitute the original source. Keep handoff.json locally with the exported rig.\nCreating this folder does not submit a job or verify a returned rig.\n").map_err(err)?;
        readme.sync_all().map_err(err)?;
        sync_dir(package.path());
        let mut next = self.clone();
        if let Some(index) = saved {
            if self.rig.handoff != Some(index) {
                next.rig.handoff = Some(index);
                next.save(dir)?;
            }
        } else {
            next.rig.handoff = Some(next.rig.handoffs.len());
            next.rig.handoffs.push(RigHandoff {
                source: source_index,
                receipt: manifest,
            });
            next.save(dir)?;
        }
        let path = package.keep();
        sync_dir(&target);
        Ok((next, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_both_json_spellings_of_rig_position_tolerance() {
        let source = "a".repeat(64);
        let baseline = "b".repeat(64);
        let mesh = "c".repeat(64);
        let fbx = json!({"sha256":mesh,"original":"head.fbx","extension":"fbx","bytes":1});
        let preview =
            json!({"sha256":"d".repeat(64),"original":"head.png","extension":"png","bytes":1});
        let run: GroupRun = serde_json::from_value(json!({
            "inventory":0, "baseline":fbx, "manifest":fbx,
            "groups":[{
                "id":"head", "name":"Head", "source":"head", "components":1, "swatch":[0,0,0],
                "model":fbx,"front":preview,"back":preview
            }],
            "overview":[preview,preview,preview,preview]
        }))
        .unwrap();
        let original = json!({
            "schemaVersion":1, "autoexec":"disabled", "sourceHash":source,
            "baselineHash":baseline, "fbxHash":mesh, "triangles":1, "blenderVersion":"5.3.1",
            "reopenedFbx":true, "staticMeshOnly":true, "baselineSurfacesPreserved":true,
            "fbxGeometryPreserved":true, "meshMaterialsAndAnimationAbsent":true,
            "maxPositionError":8.146e-7,
            "groups":[{
                "name":"Atelier_head", "geometrySha256":"e".repeat(64),"surfaceSha256":"f".repeat(64),
                "baselineMaxError":0.0,"fbxMaxError":8.146e-7,"triangles":1,"fbxMatchedTriangles":1,
                "vertices":3,"fbxVertices":3,"uvLayers":[]
            }]
        });
        let verify = |p: &Value| validated_counts(p, &source, &baseline, &mesh, &run, 1);
        assert!(verify(&original).is_err(), "missing tolerance");
        for value in ["null", "\"2.5e-05\"", "2.5e-04", "0.000024"] {
            let mut report = original.clone();
            report["tolerance"] = serde_json::from_str(value).unwrap();
            assert!(verify(&report).is_err(), "invalid tolerance {value}");
        }
        for value in ["0.000025", "2.5e-05"] {
            let mut report = original.clone();
            report["tolerance"] = serde_json::from_str(value).unwrap();
            assert_eq!(verify(&report), Ok(()), "equal tolerance {value}");
            report["maxPositionError"] = json!(0.000026);
            assert!(verify(&report).is_err(), "position error above tolerance");
            report["maxPositionError"] = json!(0.0);
            report["groups"][0]["fbxMaxError"] = json!(0.000026);
            assert!(verify(&report).is_err(), "group error above tolerance");
        }
    }
}

#[cfg(test)]
mod reissue_tests {
    use super::*;

    #[test]
    #[ignore="requires the approved Stage16 portable Character fixture"]
    fn saved_rig_handoff_reissue_copies_exact_receipt_without_advancing_or_replacing() {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=crate::projects::Library::at(temp.path().join("library"));
        let project=lib.restore(&seed).unwrap();
        let roster=crate::characters::Catalog::open(&project.root).unwrap();
        let card=roster.selected().or_else(||roster.entries.first()).unwrap();
        let folder=card.path(&project.root);
        let route=Route::open(&folder).unwrap();
        let receipt=route.rig_handoff_receipt().unwrap();
        let source=route.rig_source().unwrap();
        let original_recipe=fs::read(receipt.path(&folder)).unwrap();
        let original_mesh=fs::read(source.mesh.path(&folder)).unwrap();
        let original_route=fs::read(folder.join(INDEX)).unwrap();
        let parent=folder.join("rig-handoffs");
        let target=parent.join(&receipt.sha256);
        if target.exists(){fs::rename(&target,temp.path().join("known-detached-fixture")).unwrap();}
        let request=|sha:&str,rev:u64|ExportSavedHandoff{project_id:project.info.id.clone(),
            id:card.id.clone(),expected_revision:rev,expected_receipt_sha256:sha.into()};
        let run=|r:ExportSavedHandoff|->R<Value>{
            if let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY"){
                use std::process::{Command,Stdio};
                let mut child=Command::new(bin).arg("--project-mcp").arg(&project.root)
                    .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(err)?;
                let mut input=child.stdin.take().ok_or("Native stdio input is unavailable.")?;
                for frame in [
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                    json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                        "name":"guided_handoff_export_directory","arguments":r}}),
                ]{writeln!(input,"{frame}").map_err(err)?;}
                drop(input);
                let result=child.wait_with_output().map_err(err)?;
                if !result.status.success(){return Err("Native stdio command did not exit cleanly.".into());}
                let frame:Value=serde_json::from_slice(result.stdout.split(|b|*b==b'\n')
                    .rfind(|frame|!frame.is_empty()).ok_or("No native handoff response.")?).map_err(err)?;
                let result:Value=serde_json::from_str(frame["result"]["content"][0]["text"].as_str()
                    .ok_or("Missing native handoff result.")?).map_err(err)?;
                if result["ok"]==true {Ok(result["data"].clone())}
                else {Err(result["error"]["message"].as_str().unwrap_or("Native handoff rejected.").into())}
            }else{
                export_saved_rig_handoff(&project.root,&project.info.id,r)
            }
        };
        assert!(run(request(&"a".repeat(64),route.revision)).is_err());
        assert!(run(request(&receipt.sha256,route.revision-1)).is_err());
        assert!(!target.exists());
        let one=run(request(&receipt.sha256,route.revision)).unwrap();
        assert_eq!(one["status"],"reissued-exact");
        assert_eq!(one["stageAdvanced"],false);
        assert_eq!(one["newReceiptRegistered"],false);
        assert_eq!(one["startsBlender"],false);
        assert_eq!(one["files"].as_array().unwrap().len(),3);
        assert_eq!(fs::read(target.join("handoff.json")).unwrap(),original_recipe);
        assert_eq!(fs::read(target.join("rig-source.fbx")).unwrap(),original_mesh);
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(),original_route);
        assert_eq!(run(request(&receipt.sha256,route.revision)).unwrap()["status"],"already-intact");
        fs::write(target.join("keep.txt"),b"unrelated partial directory").unwrap();
        assert!(run(request(&receipt.sha256,route.revision)).unwrap_err().contains("no file was overwritten"));
        assert_eq!(fs::read(target.join("keep.txt")).unwrap(),b"unrelated partial directory");
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(),original_route);
        assert_eq!(fs::read(receipt.path(&folder)).unwrap(),original_recipe);
        assert_eq!(fs::read(source.mesh.path(&folder)).unwrap(),original_mesh);
    }
}
