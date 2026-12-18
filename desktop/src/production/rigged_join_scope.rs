use super::*;
// Keep the approved Character source current until the separately verified
// Blender result has been registered as a managed inspection candidate.
pub(super) struct ScopedRiggedJoin<'a> {
    scope: super::super::rig::RigMcpScope<'a>,
    project_root: &'a Path,
    character: String,
    references: Vec<String>,
    route: Route,
    grant_files: Vec<(Artifact,fs::Metadata)>,
    pub(super) result: RiggedJoin,
}

impl ScopedRiggedJoin<'_> {
    pub(super) fn recheck(&self)->R<()> {
        let stamps=self.grant_files.iter().map(|(a,m)|(a,m.clone())).collect::<Vec<_>>();
        self.scope.recheck(&self.references,&self.route,&stamps)?;
        let dir=self.project_root.join("characters").join(&self.character);
        self.route.verify_texture(&dir)?;
        self.scope.recheck(&self.references,&self.route,&stamps)
    }

    pub(super) fn when_current<T>(&self,publish:impl FnOnce(&Route,&RiggedJoin)->R<T>)->R<T>{
        let info=projects::inspect_project(self.project_root)?.1;
        let bind=super::super::staged_return::Scope::new(self.project_root,&info.id,&info.id,
            &self.character,self.route.revision,&self.references)?;
        let _guards=bind.lock_for_commit(&self.route)?;
        self.recheck()?;
        publish(&self.route,&self.result)
    }
}

pub(super) fn prepare_approved_character_join<'a>(root:&'a Path, project:&'a str,
    id:&'a str, expected_revision:u64, expected_source:&str, objects:&[String])
    ->R<ScopedRiggedJoin<'a>> {
    if !valid_digest(expected_source){return Err("Use the exact approved texture BLEND SHA-256.".into());}
    let scope=super::super::rig::RigMcpScope::new(root,project,id,expected_revision)?;
    let (sources,route)=scope.load()?;
    if route.completed!=14 || route.weight_candidate().is_some(){
        return Err("Open Weight cleanup with an approved texture master and no pending weight candidate.".into());
    }
    let master=route.texture_candidate().ok_or("Missing the approved texture BLEND.")?;
    if master.model.sha256!=expected_source || master.model.extension!="blend" || master.model.bytes>MAX_BYTES{
        return Err("The selected source is not the exact approved texture BLEND.".into());
    }
    let dir=root.join("characters").join(id);
    route.verify_texture(&dir)?;
    let mut input=Vec::with_capacity(master.model.bytes as usize);
    let master_stamp=scope.verify(&master.model,&mut input,"approved joined-rig source")?;
    let proof_stamp=scope.verify(&master.report,std::io::sink(),"approved source texture audit")?;
    let refs=[(&master.model,master_stamp.clone()),(&master.report,proof_stamp.clone())];
    scope.recheck(&sources,&route,&refs)?;
    let result=verified_rigged_join(&input,expected_source,objects)?;
    scope.recheck(&sources,&route,&refs)?;
    let grant_files=vec![(master.model.clone(),master_stamp),(master.report.clone(),proof_stamp)];
    let verified=ScopedRiggedJoin{scope,project_root:root,character:id.into(),references:sources,
        route,grant_files,result};
    verified.recheck()?;
    Ok(verified)
}

#[derive(Clone,Debug,Eq,PartialEq,Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct CharacterJoinPreview{
    source:Artifact,
    texture_audit:Artifact,
    blend:Artifact,
    preview:Artifact,
    report:Artifact,
    objects:Vec<String>,
    bones:usize,
}

impl CharacterJoinPreview{
    pub(in crate::production) fn valid(&self)->bool{
        let artifact=super::super::groups::artifact_shape;
        artifact(&self.source,"blend") && artifact(&self.texture_audit,"json")
            && artifact(&self.blend,"blend") && artifact(&self.report,"json")
            && self.preview.valid(Slot::Return(0)) && self.bones>0
            && self.source.sha256!=self.blend.sha256 && valid_names(&self.objects)
    }
    pub(in crate::production) fn artifacts(&self)->impl Iterator<Item=&Artifact>{
        [&self.source,&self.texture_audit,&self.blend,&self.preview,&self.report].into_iter()
    }
    fn output_artifacts(&self)->impl Iterator<Item=&Artifact>{
        [&self.blend,&self.preview,&self.report].into_iter()
    }
    fn same_source(&self,source:&super::super::polish::TextureCandidate)->bool{
        self.source==source.model && self.texture_audit==source.report
    }
    pub(crate) fn audit_id(&self)->&str { &self.report.sha256 }
    pub(in crate::production) fn editable(&self)->&Artifact { &self.blend }
    pub(in crate::production) fn verify_registered(&self,dir:&Path)->R<()> {
        for file in self.artifacts(){check_artifact(dir,file)?;}
        let facts=super::super::groups::json_read(&self.report.path(dir),2*1024*1024)?;
        if facts["blendSha256"]!=self.blend.sha256 || facts["glbSha256"]!=self.preview.sha256
            || facts["sourceHash"]!=self.source.sha256 || facts["boneCount"]!=self.bones
            || facts["triangles"].as_u64().map(|n|n as usize)!=self.preview.triangles
            || facts["objects"]!=json!(self.objects) || facts["blenderReopened"]!=true
            || facts["faceLineageVerified"]!=true || facts["allPositiveCornerWeightsVerified"]!=true {
            return Err("The rigged join audit no longer proves this exact candidate.".into());
        }
        Ok(())
    }
    pub(crate) fn preview_artifact(&self)->&Artifact { &self.preview }
    pub(crate) fn summary(&self)->(usize,usize,usize){
        (self.objects.len(),self.bones,self.preview.triangles.unwrap_or(0))
    }
    pub(in crate::production) fn applies_to(&self,t:&super::super::polish::TextureCandidate)->bool{
        self.same_source(t)
    }
    pub(crate) fn information(&self)->Value{
        json!({"sourceSha256":self.source.sha256,"textureAuditSha256":self.texture_audit.sha256,
            "candidatePreviewSha256":self.preview.sha256,"editableBlendSha256":self.blend.sha256,
            "joinAuditSha256":self.report.sha256,"objects":self.objects,"bones":self.bones,
            "triangles":self.preview.triangles,"status":"pending-inspection",
            "byteVerification":"notChecked","usedByWeightCleanup":false,"approved":false})
    }
}

fn valid_names(names:&[String])->bool{
    (2..=16).contains(&names.len())
        && names.iter().collect::<std::collections::BTreeSet<_>>().len()==names.len()
        && names.iter().all(|n|!n.is_empty()&&n.len()<=60&&!n.chars().any(char::is_control))
}

fn candidate_meta(bytes:&[u8],name:&str,ext:&str,triangles:Option<usize>)->Artifact{
    Artifact{sha256:digest(bytes),original:name.into(),extension:ext.into(),
        bytes:bytes.len() as u64,triangles}
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct PrepareCharacterJoin{
    project_id:String,
    id:String,
    expected_revision:u64,
    expected_texture_sha256:String,
    objects:Vec<String>,
}

pub(crate) fn prepare_character(root:&Path,project:&str,req:PrepareCharacterJoin)->R<Value>{
    if req.project_id!=project{return Err("The requested project does not match this session.".into());}
    if !valid_digest(&req.expected_texture_sha256)||!valid_names(&req.objects){
        return Err("Use the exact texture master SHA-256 and distinct full mesh list.".into());
    }
    let scope=super::super::rig::RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (refs,route)=scope.load()?;
    if route.completed!=14||route.weight_candidate().is_some(){
        return Err("Open Weight cleanup before preparing a rigged join candidate.".into());
    }
    let t=route.texture_candidate().ok_or("Missing the approved texture BLEND.")?;
    if t.model.sha256!=req.expected_texture_sha256{
        return Err("The selected texture master changed. Read the current saved SHA-256.".into());
    }
    let relative=Path::new("characters").join(&req.id);
    let dir=root.join(&relative);
    fn response(project:&str,id:&str,revision:u64,relative:&Path,record:&CharacterJoinPreview,
        replayed:bool)->R<Value>{
        let file=|a:&Artifact|a.path(relative).to_str()
            .map(|s|s.replace(std::path::MAIN_SEPARATOR,"/")).ok_or("Invalid managed relative candidate path.");
        Ok(json!({"projectId":project,"characterId":id,"workflowRevision":revision,
            "sourceSha256":record.source.sha256,"candidatePreviewSha256":record.preview.sha256,
            "editableBlendSha256":record.blend.sha256,"joinAuditSha256":record.report.sha256,
            "glb":file(&record.preview)?,"blend":file(&record.blend)?,"audit":file(&record.report)?,
            "triangles":record.preview.triangles,"bones":record.bones,
            "objects":record.objects,"status":"pending-inspection","replayed":replayed,
            "approved":false,"stageAdvanced":false,"weightMasterChanged":false,
            "byteVerification":"sha256Matched"}))
    }
    if let Some(record)=route.rigged_join_previews.iter().find(|r|r.same_source(t)&&r.objects==req.objects){
        route.verify_texture(&dir)?;
        let mut stamps=Vec::new();
        for file in record.artifacts(){stamps.push((file,scope.verify(file,std::io::sink(),"saved join member")?));}
        scope.recheck(&refs,&route,&stamps)?;
        return response(project,&req.id,route.revision,&relative,record,true);
    }
    if route.rigged_join_previews.len()>=8{return Err("This Character has reached its saved rigged join preview limit.".into());}
    let prepared=prepare_approved_character_join(root,project,&req.id,req.expected_revision,
        &req.expected_texture_sha256,&req.objects)?;
    prepared.when_current(|before,result|{
        let pinned=before.texture_candidate().ok_or("The accepted texture source changed.")?;
        let encoded=serde_json::to_vec_pretty(&result.proof).map_err(err)?;
        let preview=CharacterJoinPreview{
            source:pinned.model.clone(),texture_audit:pinned.report.clone(),
            blend:candidate_meta(&result.blend,"rigged-join.blend","blend",None),
            preview:candidate_meta(&result.glb,"rigged-join.glb","glb",result.proof["triangles"].as_u64().map(|n|n as usize)),
            report:candidate_meta(&encoded,"rigged-join-audit.json","json",None),
            bones:result.proof["boneCount"].as_u64().unwrap_or(0) as usize,
            objects:req.objects.clone(),
        };
        if !preview.valid(){return Err("The rigged join preview evidence is invalid.".into());}
        let mut next=before.clone();
        next.rigged_join_previews.push(preview.clone());
        next.validate()?;
        if serde_json::to_vec_pretty(&next).map_err(err)?.len() as u64>MAX_INDEX{
            return Err("The Character history has no room for a join preview.".into());
        }
        for (file,bytes) in preview.output_artifacts().zip([
            result.blend.as_slice(),result.glb.as_slice(),encoded.as_slice(),
        ]){
            store_bytes(&dir,file,bytes)?;
        }
        next.save(&dir)?;
        response(project,&req.id,next.revision,&relative,&preview,false)
    })
}
