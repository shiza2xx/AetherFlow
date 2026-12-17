//! Exact retained Review objects, not whole-project or in-place rollback.
use super::{Review,Revision,Slot};
use crate::{characters,glb,projects,viewer_inspect};
use serde::{Deserialize,Serialize};
use sha2::{Digest,Sha256};
use std::{fs::File,io,path::{Path,PathBuf}};

pub(super) const MAX_CHECKPOINTS:usize=12;

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Checkpoint {
    pub id:String,
    pub owner_id:String,
    pub owner_epoch:u64,
    pub source_sha256:String,
    pub source_slot:StableSlot,
    pub name:String,
    pub bytes:u64,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="kebab-case")]
pub(crate) enum StableSlot { Current,Previous }

impl StableSlot {
    fn native(self)->Slot {
        match self {Self::Current=>Slot::Current,Self::Previous=>Slot::Previous}
    }
}

impl Checkpoint {
    fn derive_id(&self)->String {
        let mut sha=Sha256::new();
        sha.update(b"AetherFlow owned Review checkpoint v1\0");
        let role=[match self.source_slot {StableSlot::Current=>1,StableSlot::Previous=>2}];
        for bytes in [self.owner_id.as_bytes(),self.source_sha256.as_bytes(),&self.owner_epoch.to_le_bytes(),
                      &role,self.name.as_bytes(),&self.bytes.to_le_bytes()] {
            sha.update((bytes.len() as u64).to_le_bytes());
            sha.update(bytes);
        }
        format!("{:x}",sha.finalize())
    }

    pub(super) fn valid(&self,epoch:u64)->bool {
        (characters::valid_id(&self.owner_id)||crate::assets_catalog::valid_id(&self.owner_id))
            && characters::valid_digest(&self.source_sha256)
            && epoch>=self.owner_epoch
            && !self.name.trim().is_empty() && self.name.len()<=160 && !self.name.chars().any(char::is_control)
            && (1..=glb::MAX_FILE).contains(&self.bytes)
            && self.id==self.derive_id()
    }

    pub(crate) fn path(&self,card:&Path)->PathBuf {
        card.join("objects").join(format!("{}.glb",self.source_sha256))
    }

    fn read_file(&self,root:&Path,relative:&Path)->Result<File,String> {
        let file=projects::open_regular_member(root,&self.path(relative))?;
        if file.metadata().map_err(|e|e.to_string())?.len()!=self.bytes {
            return Err("The saved checkpoint GLB no longer has its recorded size.".into());
        }
        Ok(file)
    }
}

pub(crate) fn create(root:&Path,project:&str,card:&str,folder:&Path,slot:StableSlot,sha:&str,
    expected_current:&str,
)->Result<(Checkpoint,bool),String> {
    let safe=||viewer_inspect::check_card_path(root,project,card,folder);
    safe()?;
    let review=viewer_inspect::review(root,folder)?;
    if review.checkpoints.iter().any(|entry|entry.owner_id!=card) {
        return Err("A checkpoint is owned by another model card.".into());
    }
    if !review.current.as_ref().is_some_and(|r|r.id()==expected_current) {
        return Err("The saved Current changed before checkpointing.".into());
    }
    let source=review.get(slot.native()).filter(|rev|rev.id()==sha)
        .ok_or("The exact saved checkpoint slot changed.")?;
    let relative=folder.strip_prefix(root).map_err(|_|"Review card is outside the project.")?;
    let read=||projects::open_regular_member(root,&source.path(relative));
    let file=read()?;
    let metadata=file.metadata().map_err(|e|e.to_string())?;
    let size=metadata.len();
    if !(1..=glb::MAX_FILE).contains(&size)
        || projects::stream(file,io::sink(),size)?.1!=sha {
        return Err("The exact checkpoint GLB bytes could not be verified.".into());
    }
    let name=source.display_name().char_indices().take_while(|(i,ch)|*i+ch.len_utf8()<=160)
        .map(|(_,ch)|ch).collect();
    let mut row=Checkpoint {
        id:String::new(), owner_id:card.into(), owner_epoch:review.card_epoch(),
        source_sha256:sha.into(),source_slot:slot,name,bytes:size,
    };
    row.id=row.derive_id();
    if !row.valid(review.card_epoch()) {return Err("Invalid checkpoint record.".into());}
    let _lease=review.lock(folder)?;
    safe()?;
    if viewer_inspect::review(root,folder)?!=review
        || !viewer_inspect::same_object(&metadata,&read()?.metadata().map_err(|e|e.to_string())?) {
        return Err("The reviewed GLB changed during checkpoint verification.".into());
    }
    if review.checkpoints.iter().any(|old|old==&row) {return Ok((row,false));}
    if review.checkpoints.len()>=MAX_CHECKPOINTS {return Err("This card's model checkpoint list is full.".into());}
    let mut next=review.clone();
    next.checkpoints.insert(0,row.clone());
    next.write(folder)?;
    Ok((row,true))
}

pub(crate) fn restore(root:&Path,project:&str,card:&str,folder:&Path,id:&str,baseline:&str)
    ->Result<bool,String>
{
    let safe=||viewer_inspect::check_card_path(root,project,card,folder);
    safe()?;
    let review=viewer_inspect::review(root,folder)?;
    if review.checkpoints.iter().any(|entry|entry.owner_id!=card) {
        return Err("A checkpoint is owned by another model card.".into());
    }
    let current=review.current.as_ref().filter(|r|r.id()==baseline)
        .ok_or("The saved Current changed before checkpoint restore.")?;
    let row=review.checkpoints.iter().find(|r|r.id==id && r.owner_id==card)
        .ok_or("The exact checkpoint is not owned by this active card.")?;
    if !row.valid(review.card_epoch()) {return Err("Invalid checkpoint record.".into());}
    let relative=folder.strip_prefix(root).map_err(|_|"Review card is outside the project.")?;
    let file=row.read_file(root,relative)?;
    let stamp=file.metadata().map_err(|e|e.to_string())?;
    let verified=glb::load_verified_stream("Checkpoint.glb".into(),file,&row.source_sha256)?;
    let _lease=review.lock(folder)?;
    safe()?;
    if viewer_inspect::review(root,folder)?!=review
        || !viewer_inspect::same_object(&stamp,&row.read_file(root,relative)?.metadata().map_err(|e|e.to_string())?) {
        return Err("The checkpoint changed during verification.".into());
    }
    if current.id()==row.source_sha256
        || review.candidate.as_ref().is_some_and(|pending|pending.id()==row.source_sha256)
    {return Ok(false);}
    if review.candidate.is_some() {return Err("Resolve the pending candidate before restoring a checkpoint.".into());}
    // Restore the object exactly, never attach a stale audit or auto-approve.
    let mut next=review.clone();
    next.candidate=Some(Revision {
        name:row.name.clone(),id:row.source_sha256.clone(),prop_return:None,texture_edit:None,geometry_edit:None,manual_version:None,
    });
    debug_assert_eq!(verified.bytes.len() as u64,row.bytes);
    next.write(folder)?;
    Ok(true)
}

