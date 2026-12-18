//! Recheck the local Character texture repair packet before exposing its
//! prompt to the explicitly requested native clipboard action.
use super::{character_brush_book::CharacterBrushBook, *};
use crate::{characters,projects,workbench::MapRole};
use serde_json::Value;

#[derive(Clone)]
struct Attachment {
    name: String,
    sha256: String,
    bytes: u64,
}

pub(crate) struct CheckedCharacterPrompt {
    root:PathBuf,
    folder:PathBuf,
    folder_stamp:fs::Metadata,
    project:projects::DeliveryReads,
    package:projects::DeliveryReads,
    text:String,
}
impl CheckedCharacterPrompt {
    pub(crate) fn at_clipboard(self)->R<String> {
        self.project.recheck(&self.root)?;
        if projects::directory(&self.folder)?!=self.folder
            || !crate::viewer_inspect::same_object(&self.folder_stamp,&fs::symlink_metadata(&self.folder).map_err(err)?) {
            return Err("The exported texture request changed before copying.".into());
        }
        self.package.recheck(&self.folder)?;
        Ok(self.text)
    }
}

pub(crate) struct PreparedCharacterRequest {
    root:PathBuf,
    project:String,
    character:String,
    revision:u64,
    artifact:String,
    note:String,
    folder:PathBuf,
    folder_stamp:fs::Metadata,
    attachments:Vec<Attachment>,
    draft:CharacterBrushBook,
}

impl PreparedCharacterRequest {
    pub(crate) fn register(
        root:&Path,project:&str,character:&str,revision:u64,artifact:&str,
        note:&str,folder:&Path,packet:&Value,draft:&CharacterBrushBook,
    ) -> R<Self> {
        let custody=&packet["source"];
        if packet["projectId"]!=project || packet["characterId"]!=character
            || packet["workflowRevision"]!=revision || custody["artifactId"]!=artifact
            || !valid_digest(artifact) || !characters::valid_id(character)
        {
            return Err("The saved packet does not belong to this Character source.".into());
        }
        let material=packet["material"].as_str().ok_or("Missing saved material binding.")?;
        let map=packet["mapSha256"].as_str().ok_or("Missing saved packed map digest.")?;
        let role=serde_json::from_value::<MapRole>(packet["role"].clone()).map_err(err)?;
        if !draft.matches(root,project,character,revision,artifact,material,role,map) {
            return Err("The saved packet belongs to a different map or draft.".into());
        }
        let folder=projects::directory(folder)?;
        if folder.starts_with(root) || projects::reserved_storage(&folder) {
            return Err("Only an explicitly exported request folder can supply the prompt.".into());
        }
        let folder_stamp=fs::symlink_metadata(&folder).map_err(err)?;
        let mut attachments=vec![];
        for (key,alternatives) in [
            ("original",&["map-01-original.png","map-01-original.jpg"][..]),
            ("marked",&["map-01-marked.png"][..]),
            ("mask",&["map-01-mask.png"][..]),
            ("repairRequest",&["request.md"][..]),
        ] {
            let row=&packet[key];
            let name=row["path"].as_str().filter(|v|alternatives.contains(v))
                .ok_or("A verified request attachment is missing.")?;
            let sha=row["sha256"].as_str().filter(|v|valid_digest(v))
                .ok_or("A verified request attachment lacks its checksum.")?;
            let cap=if name=="request.md"{48*1024}else{100*1024*1024};
            let bytes=row["bytes"].as_u64().filter(|v|(1..=cap).contains(v))
                .ok_or("A verified request attachment exceeds its byte limit.")?;
            attachments.push(Attachment{name:name.into(),sha256:sha.into(),bytes});
        }
        let manifest=serde_json::to_vec_pretty(packet).map_err(err)?;
        attachments.push(Attachment{name:"texture-repair-manifest.json".into(),
            sha256:digest(&manifest),bytes:manifest.len() as u64});
        let bytes:u64=attachments.iter().map(|part|part.bytes).sum();
        if bytes>100*1024*1024+256*1024 {
            return Err("The verified request exceeds the texture package size budget.".into());
        }
        Ok(Self{root:root.into(),project:project.into(),character:character.into(),
            revision,artifact:artifact.into(),note:note.into(),folder,folder_stamp,attachments,draft:draft.clone()})
    }

    #[cfg(test)]
    pub(crate) fn verified_text(&self,draft:&CharacterBrushBook)->R<String> {
        self.verify_for_copy(draft)?.at_clipboard()
    }

    pub(crate) fn verify_for_copy(&self, draft:&CharacterBrushBook)->R<CheckedCharacterPrompt> {
        if !self.draft.same_snapshot(draft) {
            return Err("The selected brush draft changed. Prepare its request again.".into());
        }
        let (context,refs)=super::character_workbench_brief::masked_texture_context(
            &self.root,&self.project,&self.character,self.revision,&self.artifact,&self.note
        )?;
        if projects::directory(&self.folder)?!=self.folder ||
            !crate::viewer_inspect::same_object(&self.folder_stamp,&fs::symlink_metadata(&self.folder).map_err(err)?) {
            return Err("The saved texture request folder changed. Prepare it again.".into());
        }
        let (prompt,files)=projects::capture_delivery_reads(&self.folder, ||{
            let mut prompt=Vec::new();
            for row in &self.attachments {
                let fd=projects::open_regular_member(&self.folder,Path::new(&row.name))?;
                let len=fd.metadata().map_err(err)?.len();
                if len!=row.bytes {return Err("A local request attachment changed size.".into());}
                let actual=if row.name=="request.md" {
                    projects::stream(fd,&mut prompt,row.bytes)?
                } else {
                    projects::stream(fd,io::sink(),row.bytes)?
                };
                if actual.1!=row.sha256 {return Err("A local request attachment changed bytes.".into());}
            }
            String::from_utf8(prompt).map_err(err)
        })?;
        let payload=prompt.split_once("```json\n").and_then(|(_,tail)|tail.split_once("\n```")).map(|(head,_)|head)
            .ok_or("The saved texture prompt has no verified reference context.")?;
        let recorded:Value=serde_json::from_str(payload).map_err(err)?;
        if recorded["referenceContext"]!=context {
            return Err("The saved texture prompt refers to an outdated Color reference set.".into());
        }
        let (_,project)=projects::capture_project_reads(&self.root,||{
            draft.with_exact_book(||refs.recheck(&self.root))
        })?;
        Ok(CheckedCharacterPrompt {
            root:self.root.clone(),folder:self.folder.clone(),folder_stamp:self.folder_stamp.clone(),
            project,package:files,text:prompt,
        })
    }
}
