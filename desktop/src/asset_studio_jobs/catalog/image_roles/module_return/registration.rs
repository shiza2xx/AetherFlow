//! Project MCP registers an item-owned source, not a review candidate.
//! An explicit desktop import remains a separate, human-initiated operation.
use super::super::model_inbox::{InboxGlb, exact_uuid, geometry, lock_geometry};
use super::*;
use std::collections::BTreeSet;

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Sources(Vec<Source>);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Source {
    id: Uuid,
    job_id: String,
    item_id: Uuid,
    operation_id: Uuid,
    lineage_sha256: String,
    sha256: String,
    bytes: u64,
    name: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    fbx: Option<crate::assets_catalog::FbxImport>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    obj: Option<ObjSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zip: Option<crate::assets_catalog::ZipImport>,
}

#[derive(Clone,PartialEq,Serialize,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct ObjSource {
    manifest_sha256:String,
    origin:crate::assets_catalog::ObjImport,
}

fn obj_manifest_hash(manifest:&BTreeMap<String,String>)->R<String> {
    use sha2::Digest;
    Ok(format!("{:x}",sha2::Sha256::digest(serde_json::to_vec(manifest).map_err(|_|"Invalid OBJ source manifest.")?)))
}

impl ObjSource {
    fn valid_for(&self,source:&Source)->bool {
        if !self.origin.valid() || self.origin.original!=source.name || self.origin.model_sha256!=source.sha256
            || self.origin.model_bytes!=source.bytes {return false;}
        let manifest:BTreeMap<_,_>=self.origin.originals.iter()
            .map(|a|(a.original.clone(),a.sha256.clone())).collect();
        let path=format!("production-model-inbox/{}",source.name);
        manifest.len()==self.origin.originals.len()
            && crate::production::inbox_model_path(&path,"obj").is_ok_and(|member|
                crate::production::ObjSourceSnapshot::check_inbox_manifest(member,&manifest).is_ok())
            && obj_manifest_hash(&manifest).is_ok_and(|sha|sha==self.manifest_sha256)
    }
}

impl Source {
    fn path(&self) -> PathBuf {
        storage_path(&self.job_id, self.item_id, self.id)
    }

    fn current<'a>(&'a self, draft: &'a Draft) -> impl Iterator<Item = &'a Record> {
        draft.module_returns.0.iter().filter(|r| {
            r.item_id == self.item_id
                && r.lineage_sha256 == self.lineage_sha256
                && (r.status == Status::Pending || r.active)
        })
    }

    fn original_fbx_path(&self)->PathBuf {
        self.path().with_extension("fbx")
    }

    fn original_obj_path(&self,a:&crate::production::Artifact)->PathBuf{
        self.path().with_extension("").join(format!("{}.{}",a.sha256,a.extension))
    }

    fn original_zip_path(&self) -> PathBuf {
        self.path().with_extension("zip")
    }

    fn verify_original(&self,root:&Path)->R<()> {
        if let Some(zip) = &self.zip {
            verify_file(root, &self.original_zip_path(), zip.archive_bytes, &zip.archive_sha256)
                .map_err(|_| "The retained exact module ZIP archive is missing or changed.")?;
            if crate::production::asset_zip_model_format(&zip.entry) == Some("FBX") {
                verify_file(root, &self.original_fbx_path(), zip.member_bytes, &zip.member_sha256)
                    .map_err(|_| "The retained exact module ZIP FBX member is missing or changed.")?;
            }
            for a in &zip.obj_originals {
                verify_file(root, &self.original_obj_path(a), a.bytes, &a.sha256)
                    .map_err(|_| "The retained exact module ZIP OBJ member or dependency is missing or changed.")?;
            }
        }
        if let Some(fbx)=&self.fbx {
            verify_file(root,&self.original_fbx_path(),fbx.source_bytes,&fbx.source_sha256)
                .map_err(|_|"The retained exact module FBX is missing or changed.")?;
        }
        if let Some(obj)=&self.obj {
            for a in &obj.origin.originals {
                verify_file(root,&self.original_obj_path(a),a.bytes,&a.sha256)
                    .map_err(|_|"The retained exact module OBJ or dependency is missing or changed.")?;
            }
        }
        Ok(())
    }

    fn identity(&self) -> (&str, Uuid, Uuid, &str, &str, &str) {
        (
            &self.job_id,
            self.item_id,
            self.operation_id,
            &self.lineage_sha256,
            if self.zip.is_some(){"zip"}else if self.obj.is_some(){"obj"}else if self.fbx.is_some(){"fbx"}else{"glb"},
            if let Some(zip)=&self.zip {&zip.archive_sha256}
            else if let Some(obj)=&self.obj {&obj.manifest_sha256}
            else if let Some(fbx)=&self.fbx {&fbx.source_sha256}else{&self.sha256},
        )
    }

    fn load(&self, root: &Path) -> R<crate::glb::Scene> {
        self.verify_original(root)?;
        let open = || projects::open_regular_member(root, &self.path());
        let file = open()?;
        let stamp = file
            .metadata()
            .map_err(|_| "Cannot inspect registered GLB.")?;
        let scene = crate::glb::load_sized_verified_stream(
            self.name.clone().into(),
            file,
            self.bytes,
            &self.sha256,
        )?;
        let after = open()?
            .metadata()
            .map_err(|_| "Cannot recheck registered GLB.")?;
        if scene.triangles == 0 || !crate::viewer_inspect::same_object(&stamp, &after) {
            return Err("Registered GLB changed or has no visible triangles.".into());
        }
        Ok(scene)
    }
}

impl Sources {
    pub(crate) fn ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.0.iter().map(|s| s.id)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self, drafts: &[&Draft]) -> bool {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        self.0.iter().all(|s| {
            !s.id.is_nil()
                && !s.item_id.is_nil()
                && !s.operation_id.is_nil()
                && ids.insert(s.id)
                && keys.insert(s.identity())
                && digest(&s.lineage_sha256)
                && digest(&s.sha256)
                && (1..=MAX_BYTES).contains(&s.bytes)
                && match (&s.fbx,&s.obj,&s.zip) {
                    (Some(f),None,None)=>f.valid() && f.original==s.name && f.model_sha256==s.sha256
                        && f.model_bytes==s.bytes && crate::production::inbox_model_path(
                            &format!("production-model-inbox/{}",s.name),"fbx").is_ok(),
                    (None,Some(obj),None)=>obj.valid_for(s),
                    (None,None,Some(zip))=>zip.valid() && zip.model_sha256==s.sha256
                        && zip.model_bytes==s.bytes && crate::production::inbox_model_path(
                            &format!("production-model-inbox/{}",s.name),"zip").is_ok(),
                    (None,None,None)=>crate::production::inbox_glb_path(&format!("production-model-inbox/{}",s.name)).is_ok(),
                    _=>false,
                }
                && drafts
                    .iter()
                    .any(|d| d.id == s.job_id && !d.module_returns.0.iter().any(|r| r.id == s.id))
        })
    }

    pub(crate) fn backup_files(&self, root: &Path) -> R<Vec<(PathBuf, String)>> {
        let mut files=Vec::new();
        for s in &self.0 {
            let path=s.path();
            verify_file(root,&path,s.bytes,&s.sha256)?;
            s.verify_original(root)?;
            files.push((path,s.sha256.clone()));
            if let Some(fbx)=&s.fbx {
                files.push((s.original_fbx_path(),fbx.source_sha256.clone()));
            }
            if let Some(zip)=&s.zip {
                files.push((s.original_zip_path(), zip.archive_sha256.clone()));
                if crate::production::asset_zip_model_format(&zip.entry) == Some("FBX") {
                    files.push((s.original_fbx_path(), zip.member_sha256.clone()));
                }
            }
            if let Some(originals) = s.obj.as_ref().map(|obj| &obj.origin.originals)
                .or_else(|| s.zip.as_ref().map(|zip| &zip.obj_originals)) {
                let mut seen=BTreeSet::new();
                for a in originals {
                    let p=s.original_obj_path(a);
                    if seen.insert(p.clone()){files.push((p,a.sha256.clone()));}
                }
            }
        }
        Ok(files)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    id: String,
    item_id: String,
    expected_revision: u64,
    operation_id: String,
    paths: [String; 1],
    expected_sha256: String,
    #[serde(default)]
    expected_sidecars:Option<Vec<ObjSidecar>>,
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct ObjSidecar {
    relative_path:String,
    expected_sha256:String,
}

fn lineage(root: &Path, project: &str, draft: &Draft, operation: Uuid, item: Uuid) -> R<String> {
    let (_, mut lineages) = guarded_inputs(root, project, draft, Some(operation))
        .map_err(|_| "Verify the current Geometry photo export and operationId.")?;
    lineages
        .remove(&item)
        .ok_or_else(|| "Choose an exact module with a current Front.".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MapRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: String,
    item_id: String,
    operation_id: String,
    artifact_ids: [String; 1],
}

fn registered<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    draft: &Draft,
    item: Uuid,
    operation: Uuid,
    artifact: Uuid,
) -> R<&'a Source> {
    let source = book
        .module_sources
        .0
        .iter()
        .find(|s| {
            s.id == artifact
                && s.job_id == draft.id
                && s.item_id == item
                && s.operation_id == operation
        })
        .ok_or("No registered source for this exact job, item and operationId.")?;
    if lineage(root, project, draft, operation, item)? != source.lineage_sha256 {
        return Err("The registered module inputs have changed. Check the photo export.".into());
    }
    Ok(source)
}

/// Only registered modules have an unambiguous owner in this native slice.
/// Never fall back to a similarly named row or the only other available slot.
pub(crate) fn map_return(root: &Path, project: &str, req: MapRequest) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.stage != "geometry" {
        return Err("Only the geometry stage supports module mapping.".into());
    }
    let item = exact_uuid(&req.item_id)?;
    let operation = exact_uuid(&req.operation_id)?;
    let artifact = exact_uuid(&req.artifact_ids[0])?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.id, req.expected_revision)?;
    let source = registered(root, project, &book, draft, item, operation, artifact)?;

    // No lease, not even an empty lock file. A fresh export or a registration
    // can change independently of the workflow while we check a large GLB.
    let occupied = |status| source.current(draft).any(|r| r.status == status);
    let blocker = if source.load(root).is_err() {
        Some("damaged")
    } else if occupied(Status::Pending) {
        Some("pending")
    } else if occupied(Status::Accepted) {
        Some("accepted")
    } else {
        None
    };
    check_project(root, project)?;
    if Book::load(root)? != book
        || photo_export::recorded_id(root, project, draft) != Some(operation)
    {
        return Err(
            "The Geometry job or photo operation changed. Read asset_job_get again.".into(),
        );
    }
    // requiresMapping means unresolved ownership, not permission to submit.
    let candidates = if blocker.is_some() {
        json!([])
    } else {
        json!([{"itemId":item}])
    };
    Ok(json!({
        "projectId":project, "jobId":draft.id, "workflowRevision":req.expected_revision,
        "stage":"geometry", "operationId":operation, "requiresMapping":false,
        "rows":[{"artifactId":artifact,"itemId":item,"candidates":candidates,
            "blocked":blocker.is_some(),"blocker":blocker}]
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Assignment {
    artifact_id: String,
    item_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SubmitRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    stage: String,
    operation_id: String,
    assignments: [Assignment; 1],
}

pub(crate) fn submit(root: &Path, project: &str, req: SubmitRequest) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.stage != "geometry" {
        return Err("Only the geometry stage supports module returns.".into());
    }
    let [assignment] = req.assignments;
    let artifact = exact_uuid(&assignment.artifact_id)?;
    let item = exact_uuid(&assignment.item_id)?;
    let operation = exact_uuid(&req.operation_id)?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, &req.id, req.expected_revision)?;
    let scope = request::lock_expected(root, project, draft)?;
    // Registrations are deliberately outside the draft's workflow revision.
    // Check the entire snapshot under the lease before using any source bytes.
    if Book::load(root)? != book {
        return Err("The registered sources changed. Refresh the mapping.".into());
    }
    let source = registered(root, project, &book, draft, item, operation, artifact)?;
    let scene = source
        .load(root)
        .map_err(|_| "The registered GLB failed verification.")?;
    let binding = Binding {
        item,
        export: operation,
        lineage: source.lineage_sha256.clone(),
    };
    let recheck = |disk: &Book| -> R<()> {
        source.verify_original(root)?;
        verify_file(root, &source.path(), source.bytes, &source.sha256)
            .map_err(|_| "The registered GLB failed verification.")?;
        check_project(root, project)?;
        if disk != &book || photo_export::recorded_id(root, project, draft) != Some(operation) {
            return Err("The Geometry mapping changed. Refresh it before submitting.".into());
        }
        Ok(())
    };
    let reply = |saved: &Draft, ids: Value, duplicates: Value| {
        json!({
            "projectId":project, "jobId":draft.id, "stage":"geometry", "operationId":operation,
            "workflowRevision":revision(saved,project,b"workflow"),
            "candidateIds":ids, "duplicates":duplicates,
        })
    };
    // Match the bound inputs and model, not the disposable photo operation or
    // source UUID. Rejected or displaced versions cannot suppress a new review.
    if let Some(old) = source.current(draft).find(|r| r.sha256 == source.sha256) {
        old.verify(root, &draft.id)
            .map_err(|_| "The current return failed verification.")?;
        binding
            .check(root, project, draft)
            .map_err(|_| "The Geometry inputs changed.")?;
        recheck(&Book::load(root)?)?;
        return Ok(reply(
            draft,
            json!([]),
            json!([{
                "artifactId":artifact, "itemId":item, "candidateId":old.id,
            }]),
        ));
    }
    if source.current(draft).next().is_some() {
        return Err("This module has a different current pending or accepted return.".into());
    }
    let (saved, id) = save_pending(
        root,
        project,
        scope,
        draft,
        PendingAdmission::Photo(&binding),
        (source.name.clone(), source.sha256.clone(), scene),
        recheck,
    )
    .map_err(
        |_| "Could not submit the registered GLB. Verify the source and refresh the mapping.",
    )?;
    Ok(reply(&saved, json!([id]), json!([])))
}

pub(crate) fn register(root: &Path, project: &str, req: Request) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let item = exact_uuid(&req.item_id)?;
    let operation = exact_uuid(&req.operation_id)?;
    if Path::new(&req.paths[0]).extension().is_some_and(|e|e.eq_ignore_ascii_case("obj")) {
        return register_obj(root,project,req,item,operation);
    }
    if req.expected_sidecars.is_some(){return Err("Expected sidecars are only valid for loose OBJ registration.".into());}
    if Path::new(&req.paths[0]).extension().is_some_and(|e|e.eq_ignore_ascii_case("zip")) {
        return register_zip(root,project,req,item,operation);
    }
    if Path::new(&req.paths[0]).extension().is_some_and(|e|e.eq_ignore_ascii_case("fbx")) {
        return register_fbx(root,project,req,item,operation);
    }
    let inbox = InboxGlb::new(&req.paths[0], &req.expected_sha256)?;
    let (_lease, mut book, draft) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    // The registered photo operation must still be the current verified package,
    // and the exact module must have a usable Front in that package.
    let binding = || lineage(root, project, &draft, operation, item);
    let lineage = binding()?;
    let (stamp, bytes) = inbox.read(root)?;
    let key = (
        req.id.as_str(),
        item,
        operation,
        lineage.as_str(),
        "glb",
        req.expected_sha256.as_str(),
    );
    let prior = book.module_sources.0.iter().find(|s| s.identity() == key);
    let created = prior.is_none();
    let source = prior.cloned().unwrap_or_else(|| Source {
        id: Uuid::new_v4(),
        job_id: req.id,
        item_id: item,
        operation_id: operation,
        lineage_sha256: lineage,
        sha256: req.expected_sha256.clone(),
        bytes: stamp.len(),
        name: inbox.name.into(),
        fbx:None,obj:None,zip:None,
    });
    let path = source.path();
    let mut commit = || {
        verify_file(root, &path, source.bytes, &source.sha256)
            .map_err(|_| "Registered model failed verification; no file was replaced.")?;
        if !inbox.unchanged(root, &stamp)?
            || binding()? != source.lineage_sha256
            || Book::load(root)? != book
        {
            return Err("The GLB or its Geometry inputs changed. Reopen the job.".into());
        }
        check_project(root, project)?;
        if created {
            book.module_sources.0.push(source.clone());
            book.save(root)?;
        }
        Ok(json!({
            "projectId":project, "jobId":source.job_id, "itemId":item,
            "workflowRevision":req.expected_revision, "operationId":operation,
            "source":{"id":source.id, "parentId":item, "sha256":source.sha256,
                "bytes":source.bytes, "lineageSha256":source.lineage_sha256},
            "created":created, "status":"registered", "pending":false,
            "reviewApproved":false, "stageAdvanced":false
        }))
    };
    if !created {
        return commit();
    }
    candidate::with_candidate_file(root, &path, &bytes, commit).map_err(|_| {
        "Could not register this module. Recheck the inbox file and Geometry export.".into()
    })
}

fn register_fbx(root:&Path,project:&str,req:Request,item:Uuid,operation:Uuid)->R<Value>{
    if !digest(&req.expected_sha256){return Err("Supply the exact original binary FBX SHA-256.".into());}
    let member=crate::production::inbox_model_path(&req.paths[0],"fbx")?;
    let (_lease,mut book,draft)=lock_geometry(root,project,&req.id,req.expected_revision)?;
    let binding=||lineage(root,project,&draft,operation,item);
    let lineage=binding()?;
    let capture=crate::production::FbxSourceSnapshot::from_inbox(root,member,
        crate::production::STATIC_FBX_BYTES,&req.expected_sha256)?;
    let name=&capture.original.original;
    let key=(req.id.as_str(),item,operation,lineage.as_str(),"fbx",req.expected_sha256.as_str());
    let prior=book.module_sources.0.iter().find(|s|s.identity()==key).cloned();
    let reply=|source:&Source,replayed:bool|{
        json!({"projectId":project,"jobId":source.job_id,"itemId":item,"workflowRevision":req.expected_revision,
            "operationId":operation,"source":{"id":source.id,"parentId":item,"sha256":source.sha256,"bytes":source.bytes,
                "sourceFormat":"fbx","originalSha256":req.expected_sha256,"originalBytes":capture.original.bytes,
                "lineageSha256":source.lineage_sha256},"created":!replayed,
            "status":"registered","pending":false,"reviewApproved":false,"stageAdvanced":false})
    };
    if let Some(saved)=prior {
        if &saved.name!=name || saved.fbx.as_ref().is_none_or(|f|f.source_bytes!=capture.original.bytes){
            return Err("These FBX bytes are already registered under a different exact source name.".into());
        }
        saved.load(root)?;
        capture.check_source()?;
        check_project(root,project)?;
        if binding()?!=saved.lineage_sha256||Book::load(root)?!=book {
            return Err("The job or its exact Geometry inputs changed.".into());
        }
        return Ok(reply(&saved,true));
    }
    let model=capture.scene()?;
    let bytes=model.bytes;
    if model.triangles==0 || bytes.is_empty() || bytes.len() as u64>MAX_BYTES {
        return Err("The derived module GLB is empty or exceeds its supported budget.".into());
    }
    use sha2::Digest;
    let sha256=format!("{:x}",sha2::Sha256::digest(bytes.as_slice()));
    let origin=crate::assets_catalog::FbxImport{original:name.clone(),source_sha256:capture.original.sha256.clone(),
        source_bytes:capture.original.bytes,model_sha256:sha256.clone(),model_bytes:bytes.len() as u64};
    if !origin.valid(){return Err("Invalid captured module FBX and derived GLB receipt.".into());}
    let source=Source{id:Uuid::new_v4(),job_id:req.id.clone(),item_id:item,operation_id:operation,
        lineage_sha256:lineage,sha256,bytes:bytes.len() as u64,name:name.clone(),fbx:Some(origin),obj:None,zip:None};
    let fbx_path=source.original_fbx_path();
    let glb_path=source.path();
    candidate::with_candidate_writer(root,&fbx_path,|f|capture.write_original(f),||
        candidate::with_candidate_file(root,&glb_path,&bytes,||{
            verify_file(root,&glb_path,source.bytes,&source.sha256)?;
            source.verify_original(root)?;
            capture.check_source()?;
            check_project(root,project)?;
            if binding()?!=source.lineage_sha256||Book::load(root)?!=book {
                return Err("The exact Geometry inputs changed; the import was not registered.".into());
            }
            book.module_sources.0.push(source.clone());
            book.save(root)?;
            Ok(reply(&source,false))
        }))
}

fn with_obj_members<T,F:FnOnce()->R<T>>(
    root:&Path,members:&[(PathBuf,&[u8])],commit:F,
)->R<T>{
    match members.split_first(){
        Some(((path,bytes),rest))=>candidate::with_candidate_file(root,path,bytes,||
            with_obj_members(root,rest,commit)),
        None=>commit(),
    }
}

fn register_obj(root:&Path,project:&str,req:Request,item:Uuid,operation:Uuid)->R<Value>{
    if !digest(&req.expected_sha256){return Err("Supply the exact original OBJ SHA-256.".into());}
    let member=crate::production::inbox_model_path(&req.paths[0],"obj")?;
    let name=member.file_name().and_then(|x|x.to_str()).ok_or("Missing safe OBJ source name.")?;
    let sidecars=req.expected_sidecars.as_ref().ok_or("OBJ needs exact expectedSidecars, including an empty list when none.")?;
    if sidecars.len()>31{return Err("Use at most 31 exact OBJ sidecar members.".into());}
    let mut manifest=BTreeMap::from([(name.to_owned(),req.expected_sha256.clone())]);
    for a in sidecars {
        if manifest.insert(a.relative_path.clone(),a.expected_sha256.clone()).is_some() {
            return Err("An OBJ source or sidecar was declared twice.".into());
        }
    }
    let manifest_sha=obj_manifest_hash(&manifest)?;
    let (_lease,mut book,draft)=lock_geometry(root,project,&req.id,req.expected_revision)?;
    let binding=||lineage(root,project,&draft,operation,item);
    let lineage=binding()?;
    let snapshot=crate::production::ObjSourceSnapshot::from_inbox(root,member,1024*1024*1024,manifest)?;
    let key=(req.id.as_str(),item,operation,lineage.as_str(),"obj",manifest_sha.as_str());
    let prior=book.module_sources.0.iter().find(|s|s.identity()==key).cloned();
    let reply=|source:&Source,replayed:bool|json!({
        "projectId":project,"jobId":source.job_id,"itemId":item,"workflowRevision":req.expected_revision,
        "operationId":operation,"source":{"id":source.id,"parentId":item,"sha256":source.sha256,"bytes":source.bytes,
            "sourceFormat":"obj","originalSha256":req.expected_sha256,
            "originalManifestSha256":manifest_sha,"originalFiles":snapshot.originals().count(),
            "lineageSha256":source.lineage_sha256},"created":!replayed,"status":"registered","pending":false,
        "reviewApproved":false,"stageAdvanced":false
    });
    if let Some(saved)=prior {
        if saved.name!=name {return Err("Registered OBJ manifest belongs to another exact model name.".into());}
        saved.load(root)?;
        snapshot.check_input_members()?;
        check_project(root,project)?;
        if binding()?!=saved.lineage_sha256||Book::load(root)?!=book {
            return Err("The job or its exact Geometry inputs changed.".into());
        }
        return Ok(reply(&saved,true));
    }
    let scene=snapshot.scene()?;
    if scene.triangles==0 || scene.bytes.is_empty() || scene.bytes.len() as u64>MAX_BYTES {
        return Err("The derived OBJ model has no geometry or exceeds its byte budget.".into());
    }
    use sha2::Digest;
    let sha256=format!("{:x}",sha2::Sha256::digest(scene.bytes.as_slice()));
    let origin=crate::assets_catalog::ObjImport{original:name.into(),originals:snapshot.originals().map(|(a,_)|a.clone()).collect(),
        model_sha256:sha256.clone(),model_bytes:scene.bytes.len() as u64};
    let source=Source{id:Uuid::new_v4(),job_id:req.id.clone(),item_id:item,operation_id:operation,
        lineage_sha256:lineage,sha256,bytes:scene.bytes.len() as u64,name:name.into(),fbx:None,
        obj:Some(ObjSource{manifest_sha256:manifest_sha.clone(),origin}),zip:None};
    if !source.obj.as_ref().is_some_and(|o|o.valid_for(&source)){
        return Err("Invalid original OBJ or complete retained member manifest.".into());
    }
    let mut seen=BTreeSet::new();
    let files:Vec<_>=snapshot.originals().map(|(a,bytes)|(source.original_obj_path(a),bytes))
        .filter(|(path,_)|seen.insert(path.clone())).collect();
    let model_path=source.path();
    candidate::with_candidate_file(root,&model_path,&scene.bytes,||
        with_obj_members(root,&files,||{
            verify_file(root,&model_path,source.bytes,&source.sha256)?;
            source.verify_original(root)?;
            snapshot.check_input_members()?;
            check_project(root,project)?;
            if binding()?!=source.lineage_sha256||Book::load(root)?!=book {
                return Err("The exact Geometry inputs changed; the OBJ was not registered.".into());
            }
            book.module_sources.0.push(source.clone());
            book.save(root)?;
            Ok(reply(&source,false))
        }))
}

fn register_zip(root: &Path, project: &str, req: Request, item: Uuid, operation: Uuid) -> R<Value> {
    use crate::production::{AssetZipSnapshot, asset_zip_model_format};
    use sha2::{Digest, Sha256};
    if !digest(&req.expected_sha256) {
        return Err("Supply the exact original module ZIP SHA-256.".into());
    }
    let member = crate::production::inbox_model_path(&req.paths[0], "zip")?;
    let name = member.file_name().and_then(|n| n.to_str()).ok_or("Missing safe module ZIP name.")?;
    let (_lease, mut book, draft) = lock_geometry(root, project, &req.id, req.expected_revision)?;
    let binding = || lineage(root, project, &draft, operation, item);
    let lineage = binding()?;
    let key = (req.id.as_str(), item, operation, lineage.as_str(), "zip", req.expected_sha256.as_str());
    let reply = |source: &Source, origin: &crate::assets_catalog::ZipImport, replayed: bool| json!({
        "projectId":project,"jobId":source.job_id,"itemId":item,"workflowRevision":req.expected_revision,
        "operationId":operation,"source":{"id":source.id,"parentId":item,"sha256":source.sha256,
            "bytes":source.bytes,"sourceFormat":"zip","originalSha256":origin.archive_sha256,
            "memberSha256":origin.member_sha256,"memberFormat":asset_zip_model_format(&origin.entry),
            "lineageSha256":source.lineage_sha256},"created":!replayed,"status":"registered","pending":false,
        "reviewApproved":false,"stageAdvanced":false
    });
    if let Some(saved) = book.module_sources.0.iter().find(|s| s.identity() == key) {
        if saved.name != name {
            return Err("Registered ZIP belongs to another exact archive name.".into());
        }
        let origin = saved.zip.as_ref().ok_or("Missing retained ZIP receipt.")?;
        saved.load(root)?;
        // Replay still requires the explicitly named managed input, never reruns a worker.
        verify_file(root, member, origin.archive_bytes, &origin.archive_sha256)?;
        check_project(root, project)?;
        if binding()? != saved.lineage_sha256 || Book::load(root)? != book {
            return Err("The job or its exact Geometry inputs changed.".into());
        }
        return Ok(reply(saved, origin, true));
    }
    let (snapshot, scene) = AssetZipSnapshot::from_inbox(root, member, 1024 * 1024 * 1024, &req.expected_sha256)?;
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > MAX_BYTES {
        return Err("The module ZIP model has no geometry or exceeds its byte budget.".into());
    }
    let sha256 = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    let origin = crate::assets_catalog::ZipImport {
        entry: snapshot.entry.clone(), archive_sha256: snapshot.archive_sha256.clone(),
        archive_bytes: snapshot.bytes().len() as u64, member_sha256: snapshot.member_sha256.clone(),
        member_bytes: snapshot.member_bytes, model_sha256: sha256.clone(), model_bytes: scene.bytes.len() as u64,
        obj_originals: snapshot.obj.as_ref().map_or_else(Vec::new, |obj| obj.originals().map(|(a, _)| a.clone()).collect()),
    };
    if !origin.valid() || origin.archive_sha256 != req.expected_sha256 {
        return Err("Invalid retained module ZIP archive, member, or GLB receipt.".into());
    }
    let source = Source {
        id: Uuid::new_v4(), job_id: req.id.clone(), item_id: item, operation_id: operation, lineage_sha256: lineage,
        sha256, bytes: scene.bytes.len() as u64, name: name.to_owned(), fbx: None, obj: None, zip: Some(origin.clone()),
    };
    let model_path = source.path();
    let mut files = vec![(source.original_zip_path(), snapshot.bytes())];
    if let Some(fbx) = &snapshot.fbx {
        files.push((source.original_fbx_path(), fbx.as_slice()));
    }
    if let Some(obj) = &snapshot.obj {
        let mut seen = BTreeSet::new();
        files.extend(obj.originals().map(|(a, bytes)| (source.original_obj_path(a), bytes))
            .filter(|(path, _)| seen.insert(path.clone())));
    }
    candidate::with_candidate_file(root, &model_path, &scene.bytes, || with_obj_members(root, &files, || {
        verify_file(root, &model_path, source.bytes, &source.sha256)?;
        source.verify_original(root)?;
        snapshot.check_inbox_source()?;
        check_project(root, project)?;
        if binding()? != source.lineage_sha256 || Book::load(root)? != book {
            return Err("The exact Geometry inputs changed; the ZIP was not registered.".into());
        }
        book.module_sources.0.push(source.clone());
        book.save(root)?;
        Ok(reply(&source, &origin, false))
    }))
}

pub(super) fn import_local_fbx(
    root: &Path, project: &str, expected: &Draft, shown: &Binding, path: &Path,
) -> R<(Draft, bool)> {
    use crate::production::FbxSourceSnapshot;
    use sha2::Digest;

    request::check_expected_read(root, project, expected)?;
    shown.check(root, project, expected)?;
    let capture = FbxSourceSnapshot::from_path(path, crate::production::STATIC_FBX_BYTES)
        .map_err(|_| "Cannot read the selected static binary FBX.")?;
    let original = &capture.original;
    if crate::production::inbox_model_path(&format!("production-model-inbox/{}", original.original), "fbx").is_err() {
        return Err("Choose a static FBX with a valid filename.".into());
    }
    let recheck = || capture.check_source()
        .map_err(|_| "The selected FBX changed during import.".to_owned());

    // Look up originals by their own digest, never by converted GLB bytes.
    let snapshot = Book::load(root)?;
    let key = (expected.id.as_str(), shown.item, shown.export, shown.lineage.as_str(),
        "fbx", original.sha256.as_str());
    let prior = snapshot.module_sources.0.iter().find(|s| s.identity() == key).cloned();
    let scene = if let Some(saved) = &prior {
        if saved.name != original.original || saved.fbx.as_ref().is_none_or(|f| f.source_bytes != original.bytes) {
            return Err("The same FBX bytes are retained under another exact filename.".into());
        }
        saved.load(root)?
    } else {
        capture.scene().map_err(|_| "Blender could not convert the selected static binary FBX.")?
    };
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > MAX_BYTES {
        return Err("The converted Module GLB is empty or exceeds its limit.".into());
    }
    recheck()?;
    let sha = format!("{:x}", sha2::Sha256::digest(scene.bytes.as_slice()));
    let mut scope = request::lock_expected(root, project, expected)?;
    scope.verify_unchanged_book(root, project)?;
    if Book::load(root)? != snapshot {
        return Err("Asset Studio changed while checking the FBX. Reopen Geometry.".into());
    }
    shown.check(root, project, scope.draft_mut())?;

    let origin = crate::assets_catalog::FbxImport {
        original: original.original.clone(), source_sha256: original.sha256.clone(),
        source_bytes: original.bytes, model_sha256: sha.clone(), model_bytes: scene.bytes.len() as u64,
    };
    if !origin.valid() { return Err("The selected FBX receipt is invalid.".into()); }
    let source = prior.clone().unwrap_or_else(|| Source {
        id: Uuid::new_v4(), job_id: expected.id.clone(), item_id: shown.item,
        operation_id: shown.export, lineage_sha256: shown.lineage.clone(),
        sha256: sha.clone(), bytes: scene.bytes.len() as u64, name: original.original.clone(),
        fbx: Some(origin), obj: None, zip: None,
    });
    if let Some(current) = source.current(expected).find(|r| r.sha256 == sha) {
        if prior.is_none() {
            return Err("An equivalent working model is already awaiting review or accepted from another source.".into());
        }
        current.verify(root, &expected.id)?;
        source.verify_original(root)?;
        recheck()?;
        return Ok((expected.clone(), false));
    }
    if source.current(expected).next().is_some() {
        return Err("This module has a different current pending or accepted return.".into());
    }
    let check = |disk: &Book| -> R<()> {
        if disk != &snapshot { return Err("Asset Studio changed during the FBX import.".into()); }
        source.verify_original(root)?;
        verify_file(root, &source.path(), source.bytes, &source.sha256)?;
        recheck()
    };
    let model = (source.name.clone(), sha, scene);
    let admit = |model, added| {
        save_pending_and_source(root, project, scope, expected, PendingAdmission::Photo(shown), model, check,
            |book| { if added { book.module_sources.0.push(source.clone()); } })
            .map(|(draft, _)| (draft, true))
    };
    if prior.is_some() {
        return admit(model, false);
    }
    // Save the original, canonical GLB and Pending review together. The outer
    // file guards unwind if the one Book commit does not succeed.
    candidate::with_candidate_writer(root, &source.original_fbx_path(), |f| capture.write_original(f), || {
        let glb = model.2.bytes.clone();
        candidate::with_candidate_file(root, &source.path(), &glb, || admit(model, true))
    })
}

pub(super) fn import_local_obj(
    root: &Path, project: &str, expected: &Draft, shown: &Binding, path: &Path,
) -> R<(Draft, bool)> {
    use crate::production::ObjSourceSnapshot;
    use sha2::Digest;

    request::check_expected_read(root, project, expected)?;
    shown.check(root, project, expected)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("Choose one local OBJ with a valid filename.")?;
    crate::production::inbox_model_path(&format!("production-model-inbox/{name}"), "obj")
        .map_err(|_| "Choose one local OBJ with a valid filename.")?;
    let capture = ObjSourceSnapshot::from_path(path, 192 * 1024 * 1024)
        .map_err(|_| "Cannot read the selected OBJ and all of its materials and textures.")?;
    let originals: Vec<_> = capture.originals().map(|(a,_)| a.clone()).collect();
    let manifest = originals.iter().map(|a| (a.original.clone(), a.sha256.clone())).collect();
    let manifest_sha = obj_manifest_hash(&manifest)?;
    let recheck = || capture.check_input_members()
        .map_err(|_| "The selected OBJ or one of its dependencies changed during import.".to_owned());
    let snapshot = Book::load(root)?;
    let key = (expected.id.as_str(), shown.item, shown.export, shown.lineage.as_str(),
        "obj", manifest_sha.as_str());
    let prior = snapshot.module_sources.0.iter().find(|s| s.identity() == key).cloned();
    let scene = if let Some(saved) = &prior {
        if saved.name != name {
            return Err("The same OBJ bundle is retained under another exact filename.".into());
        }
        saved.load(root)?
    } else {
        capture.scene().map_err(|_| "Blender could not convert the selected OBJ.")?
    };
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > MAX_BYTES {
        return Err("The Module GLB converted from the OBJ is empty or exceeds its limit.".into());
    }
    recheck()?;
    let sha = format!("{:x}", sha2::Sha256::digest(scene.bytes.as_slice()));
    let mut scope = request::lock_expected(root, project, expected)?;
    scope.verify_unchanged_book(root, project)?;
    if Book::load(root)? != snapshot {
        return Err("Asset Studio changed while checking the OBJ. Reopen Geometry.".into());
    }
    shown.check(root, project, scope.draft_mut())?;

    let origin = crate::assets_catalog::ObjImport {
        original: name.to_owned(), originals,
        model_sha256: sha.clone(), model_bytes: scene.bytes.len() as u64,
    };
    let source = prior.clone().unwrap_or_else(|| Source {
        id: Uuid::new_v4(), job_id: expected.id.clone(), item_id: shown.item,
        operation_id: shown.export, lineage_sha256: shown.lineage.clone(),
        sha256: sha.clone(), bytes: scene.bytes.len() as u64, name: name.to_owned(),
        fbx: None, obj: Some(ObjSource { manifest_sha256: manifest_sha.clone(), origin }), zip: None,
    });
    if !source.obj.as_ref().is_some_and(|obj| obj.valid_for(&source)) {
        return Err("Invalid original OBJ or complete retained member manifest.".into());
    }
    if let Some(current) = source.current(expected).find(|r| r.sha256 == sha) {
        if prior.is_none() {
            return Err("An equivalent working model is already awaiting review or accepted from another source.".into());
        }
        current.verify(root, &expected.id)?;
        source.verify_original(root)?;
        recheck()?;
        return Ok((expected.clone(), false));
    }
    if source.current(expected).next().is_some() {
        return Err("This module has a different current pending or accepted return.".into());
    }
    let check = |disk: &Book| -> R<()> {
        if disk != &snapshot { return Err("Asset Studio changed during the OBJ import.".into()); }
        source.verify_original(root)?;
        verify_file(root, &source.path(), source.bytes, &source.sha256)?;
        recheck()
    };
    let model = (source.name.clone(), sha, scene);
    let admit = |model, added| {
        save_pending_and_source(root, project, scope, expected, PendingAdmission::Photo(shown), model, check,
            |book| { if added { book.module_sources.0.push(source.clone()); } })
            .map(|(draft, _)| (draft, true))
    };
    if prior.is_some() {
        return admit(model, false);
    }
    let mut seen = BTreeSet::new();
    let files: Vec<_> = capture.originals().map(|(a,bytes)| (source.original_obj_path(a), bytes))
        .filter(|(path,_)| seen.insert(path.clone())).collect();
    let glb = model.2.bytes.clone();
    candidate::with_candidate_file(root, &source.path(), &glb, || {
        with_obj_members(root, &files, || admit(model, true))
    })
}

pub(super) fn import_local_zip(
    root: &Path, project: &str, expected: &Draft, shown: &Binding, path: &Path,
) -> R<(Draft, bool)> {
    use crate::production::AssetZipSnapshot;
    use sha2::Digest;

    request::check_expected_read(root, project, expected)?;
    shown.check(root, project, expected)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("Choose one local ZIP with a valid filename.")?;
    crate::production::inbox_model_path(&format!("production-model-inbox/{name}"), "zip")
        .map_err(|_| "Choose one local ZIP with a valid filename.")?;
    let (capture, scene) = AssetZipSnapshot::from_path(path, 192 * 1024 * 1024)
        .map_err(|_| "Cannot read the selected ZIP as a complete single-model archive.")?;
    let recheck = || capture.check_inbox_source()
        .map_err(|_| "The selected ZIP changed during import.".to_owned());
    let snapshot = Book::load(root)?;
    let key = (expected.id.as_str(), shown.item, shown.export, shown.lineage.as_str(),
        "zip", capture.archive_sha256.as_str());
    let prior = snapshot.module_sources.0.iter().find(|s| s.identity() == key).cloned();
    let scene = if let Some(saved) = &prior {
        if saved.name != name {
            return Err("The same ZIP is retained under another exact filename.".into());
        }
        saved.load(root)?
    } else { scene };
    if scene.triangles == 0 || scene.bytes.is_empty() || scene.bytes.len() as u64 > MAX_BYTES {
        return Err("The Module GLB converted from the ZIP is empty or exceeds its limit.".into());
    }
    recheck()?;
    let sha = format!("{:x}", sha2::Sha256::digest(scene.bytes.as_slice()));
    let mut scope = request::lock_expected(root, project, expected)?;
    scope.verify_unchanged_book(root, project)?;
    if Book::load(root)? != snapshot {
        return Err("Asset Studio changed while checking the ZIP. Reopen Geometry.".into());
    }
    shown.check(root, project, scope.draft_mut())?;

    let origin = crate::assets_catalog::ZipImport {
        entry: capture.entry.clone(), archive_sha256: capture.archive_sha256.clone(),
        archive_bytes: capture.bytes().len() as u64, member_sha256: capture.member_sha256.clone(),
        member_bytes: capture.member_bytes, model_sha256: sha.clone(), model_bytes: scene.bytes.len() as u64,
        obj_originals: capture.obj.as_ref().map_or_else(Vec::new, |obj| obj.originals().map(|(a,_)| a.clone()).collect()),
    };
    if !origin.valid() { return Err("Invalid retained Module ZIP archive, member or GLB receipt.".into()); }
    let source = prior.clone().unwrap_or_else(|| Source {
        id: Uuid::new_v4(), job_id: expected.id.clone(), item_id: shown.item,
        operation_id: shown.export, lineage_sha256: shown.lineage.clone(),
        sha256: sha.clone(), bytes: scene.bytes.len() as u64, name: name.to_owned(),
        fbx: None, obj: None, zip: Some(origin),
    });
    if let Some(current) = source.current(expected).find(|r| r.sha256 == sha) {
        if prior.is_none() {
            return Err("An equivalent working model is already awaiting review or accepted from another source.".into());
        }
        current.verify(root, &expected.id)?;
        source.verify_original(root)?;
        recheck()?;
        return Ok((expected.clone(), false));
    }
    if source.current(expected).next().is_some() {
        return Err("This module has a different current pending or accepted return.".into());
    }
    let check = |disk: &Book| -> R<()> {
        if disk != &snapshot { return Err("Asset Studio changed during the ZIP import.".into()); }
        source.verify_original(root)?;
        verify_file(root, &source.path(), source.bytes, &source.sha256)?;
        recheck()
    };
    let model = (source.name.clone(), sha, scene);
    let admit = |model, added| {
        save_pending_and_source(root, project, scope, expected, PendingAdmission::Photo(shown), model, check,
            |book| { if added { book.module_sources.0.push(source.clone()); } })
            .map(|(draft, _)| (draft, true))
    };
    if prior.is_some() {
        return admit(model, false);
    }
    let mut files = vec![(source.original_zip_path(), capture.bytes())];
    if let Some(fbx) = &capture.fbx {
        files.push((source.original_fbx_path(), fbx.as_slice()));
    }
    if let Some(obj) = &capture.obj {
        let mut seen = BTreeSet::new();
        files.extend(obj.originals().map(|(a, bytes)| (source.original_obj_path(a), bytes))
            .filter(|(path, _)| seen.insert(path.clone())));
    }
    let glb = model.2.bytes.clone();
    candidate::with_candidate_file(root, &source.path(), &glb, || {
        with_obj_members(root, &files, || admit(model, true))
    })
}
