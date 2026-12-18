//! Private result custody. The only writer owns the completed, acknowledged
//! turn; opening a draft never launches a provider, saves a plan or advances.
use super::*;
use std::collections::BTreeMap;

const PREFIX:&str="source-draft-";
const KIND:&str="native-source-draft-v1";
const LIMIT:u64=512*1024;
const STALE:&str="This returned plan belongs to earlier Source artwork or stage.";
const BAD:&str="The exact returned plan or its saved request is missing or damaged.";

#[derive(Clone,Debug,Eq,PartialEq)]
pub(crate) struct DraftKey {
    pub(crate) attempt:uuid::Uuid,
    pub(crate) sha256:String,
}
impl DraftKey {
    fn filename(&self)->String {format!("{PREFIX}{}.json",self.attempt)}
}

#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
struct Row {
    kind:String,
    project_id:String,
    character_id:String,
    workflow_revision:u64,
    binding_sha256:String,
    concrete_thread:uuid::Uuid,
    turn_id:String,
    attempt:uuid::Uuid,
    request_sha256:String,
    skill_hashes:BTreeMap<String,String>,
    markdown_sha256:String,
    markdown:String,
}
fn sha(s:&str)->String {format!("{:x}",Sha256::digest(s.as_bytes()))}

pub(super) fn save(checked:&Checked,snapshot:&source_context::Snapshot,attempt:uuid::Uuid,
                   turn_id:&str,markdown:&str,cancel:&AtomicBool)->R<DraftKey>{
    let markdown=crate::production::character_reference_plan::validate_returned_plan(markdown)?;
    let key=DraftKey{attempt,sha256:sha(&markdown)};
    let owner=&checked.proof.owner;
    checked.recheck()?;
    snapshot.recheck()?;
    if cancel.load(Ordering::Acquire) {return Err("Source draft receipt was cancelled.".into());}
    let row=Row{
        kind:KIND.into(),project_id:owner.project.clone(),character_id:owner.card.clone(),
        workflow_revision:owner.revision,binding_sha256:source_context::binding_hash(&checked.exact)?,
        concrete_thread:checked.exact.thread.id,turn_id:turn_id.into(),attempt,
        request_sha256:snapshot.request_sha().into(),skill_hashes:snapshot.skill_hashes().clone(),
        markdown_sha256:key.sha256.clone(),markdown,
    };
    if serde_json::to_vec_pretty(&row).map_err(err)?.len() as u64>LIMIT {return Err(BAD.into());}
    // One exclusive record commits both the returned text and its provenance.
    projects::write_json(&checked.slot,&key.filename(),&row,true)?;
    Ok(key)
}

struct Local {
    proof:Proof,
    slot:PathBuf,
    work:PathBuf,
    profile:PathBuf,
    binding:Header,
    stamp:String,
}
impl Local {
    fn read(store:&Store,owner:&Owner)->R<Option<Self>>{
        let Some(slot)=store.slot(owner,false)? else{return Ok(None);};
        let stamp=seal_path(&slot,true)?;
        let Some(binding)=Header::read(&slot)? else{return Ok(None);};
        let work=private_dir(&slot,"work",false)?.ok_or(UNSAFE)?;
        let profile=private_dir(&slot,"profile",false)?.ok_or(UNSAFE)?;
        let proof=owner.live()?;
        let this=Self{proof,slot,work,profile,binding,stamp};
        this.recheck()?;
        Ok(Some(this))
    }
    fn recheck(&self)->R<()>{
        self.proof.recheck()?;
        if self.binding.owner!=self.proof.key
            || seal_path(&self.slot,true)?!=self.stamp
            || seal_path(&self.work,true)?!=self.binding.work
            || seal_path(&self.profile,true)?!=self.binding.profile
            || Header::read(&self.slot)?.as_ref()!=Some(&self.binding)
        {return Err(UNSAFE.into());}
        Ok(())
    }
    fn row(&self,attempt:uuid::Uuid)->R<(Row,projects::DeliveryReads)>{
        let name=format!("{PREFIX}{attempt}.json");
        let (row,read)=projects::capture_delivery_reads(&self.slot,||{
            let file=projects::open_regular_member(&self.slot,Path::new(&name)).map_err(|_|BAD)?;
            let n=file.metadata().map_err(|_|BAD)?.len();
            if n==0 || n>LIMIT {return Err(BAD.into());}
            let mut raw=Vec::new();
            file.take(LIMIT+1).read_to_end(&mut raw).map_err(|_|BAD)?;
            if raw.len() as u64!=n {return Err(BAD.into());}
            serde_json::from_slice::<Row>(&raw).map_err(|_|BAD.into())
        })?;
        let owner=&self.proof.owner;
        if row.kind!=KIND || row.attempt!=attempt || attempt.get_version_num()!=4
            || row.character_id!=owner.card || row.project_id!=owner.project
            || row.binding_sha256!=source_context::binding_hash(&self.binding)?
            || row.concrete_thread!=self.binding.thread.id
            || row.turn_id.is_empty() || row.turn_id.len()>160
            || !row.turn_id.bytes().all(|c|c.is_ascii_alphanumeric()||b"-_:.".contains(&c))
            || !valid_digest(&row.request_sha256) || row.markdown_sha256!=sha(&row.markdown)
            || crate::production::character_reference_plan::validate_returned_plan(&row.markdown)?!=row.markdown
        {return Err(BAD.into());}
        Ok((row,read))
    }
}

impl Store {
    pub(crate) fn list_source_drafts(&self,owner:&Owner)->R<Vec<DraftKey>>{
        let Some(local)=Local::read(self,owner)? else{return Ok(Vec::new());};
        let mut keys=Vec::new();
        let mut snapshot=None;
        for (i,entry) in fs::read_dir(&local.slot).map_err(err)?.enumerate() {
            if i>=4096 {return Err("Too many private session entries to list drafts safely.".into());}
            let entry=entry.map_err(err)?;
            let name=entry.file_name();
            let Some(name)=name.to_str() else{continue;};
            let Some(id)=name.strip_prefix(PREFIX) else{continue;};
            let id=id.strip_suffix(".json").ok_or(BAD)?;
            let attempt=uuid::Uuid::parse_str(id).map_err(|_|BAD)?;
            if attempt.to_string()!=id {return Err(BAD.into());}
            let (row,read)=local.row(attempt)?;
            if row.workflow_revision!=owner.revision {continue;}
            if snapshot.is_none() {
                let current=source_context::expected_draft_request(&local.proof,&local.binding)?;
                snapshot=Some((current,None));
            }
            let (current,pack)=snapshot.as_mut().unwrap();
            if &row.request_sha256!=current {continue;}
            if pack.is_none() {
                *pack=Some(source_context::restore_draft_snapshot(&local.proof,&local.binding,&local.work,current)?);
            }
            if &row.skill_hashes!=pack.as_ref().unwrap().skill_hashes(){return Err(BAD.into());}
            read.recheck(&local.slot)?;
            keys.push(DraftKey{attempt,sha256:row.markdown_sha256});
        }
        local.recheck()?;
        if let Some((_,Some(pack)))=snapshot {pack.recheck()?;}
        keys.sort_by_key(|key|key.attempt);
        Ok(keys)
    }

    pub(crate) fn open_source_draft(&self,owner:&Owner,key:&DraftKey)->R<String>{
        let local=Local::read(self,owner)?.ok_or(BAD)?;
        let (row,read)=local.row(key.attempt)?;
        if row.workflow_revision!=owner.revision {return Err(STALE.into());}
        if row.markdown_sha256!=key.sha256 {return Err(BAD.into());}
        let snapshot=source_context::restore_draft_snapshot(&local.proof,&local.binding,&local.work,&row.request_sha256)?;
        if &row.skill_hashes!=snapshot.skill_hashes(){return Err(BAD.into());}
        local.recheck()?;
        snapshot.recheck()?;
        read.recheck(&local.slot)?;
        Ok(row.markdown)
    }
}
