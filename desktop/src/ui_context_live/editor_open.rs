//! An exact request to paint a native Blender confirmation. Never launches.
use super::transport::{self,Capability,NativeQuery};
use crate::production::{ManagedEditorKey,managed_working_sha};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::{cell::RefCell,path::Path,rc::Rc};
use uuid::Uuid;

#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct Owner{
    pub project_id:String,
    pub character_id:String,
    pub card_generation:u64,
    pub revision:u64,
    pub source_sha256:String,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Target {
    pub project_id:String,
    pub window_instance:Uuid,
    pub character_id:String,
    pub card_generation:u64,
    pub revision:u64,
    pub source_sha256:String,
    pub proof:Uuid,
}
impl Target{
    pub(crate) fn matches_owner(&self,o:&Owner)->bool{
        self.project_id==o.project_id && self.character_id==o.character_id && self.card_generation==o.card_generation
            && self.revision==o.revision && self.source_sha256==o.source_sha256
    }
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Command{
    pub command_id:Uuid,
    pub editor_open_target:Target,
    pub operation_id:String,
    pub working_sha256:String,
}
impl Command{
    pub(super) fn allowed(&self,t:Option<&Target>)->bool{
        let own=&self.editor_open_target;
        let valid=|s:&str|s.len()==64 && s.bytes().all(|c|c.is_ascii_digit()||matches!(c,b'a'..=b'f'));
        !self.command_id.is_nil() && !own.window_instance.is_nil() && !own.proof.is_nil()
            && t==Some(own) && valid(&own.source_sha256) && valid(&self.operation_id) && valid(&self.working_sha256)
    }
    pub(crate) fn key(&self)->ManagedEditorKey{
        let t=&self.editor_open_target;
        ManagedEditorKey{project_id:t.project_id.clone(),character_id:t.character_id.clone(),
            revision:t.revision,source:t.source_sha256.clone(),operation:self.operation_id.clone()}
    }
    pub(super) fn displayed(&self)->Value{
        json!({"projectId":self.editor_open_target.project_id,"characterId":self.editor_open_target.character_id,
            "commandId":self.command_id,"operationId":self.operation_id,"workingSha256":self.working_sha256,
            "status":"awaiting-user-confirmation","blenderStarted":false,"sourceChanged":false})
    }
}
pub(super) struct Awaiting {
    pub query:NativeQuery,
    pub command:Command,
}
pub(super) fn paint_context(context:&mut Value,state:&Rc<RefCell<Option<Target>>>,owner:Option<Owner>,instance:Uuid){
    let fresh=owner.map(|o|Target{project_id:o.project_id,character_id:o.character_id,card_generation:o.card_generation,
        revision:o.revision,source_sha256:o.source_sha256,window_instance:instance,proof:Uuid::new_v4()});
    if let Some(t)=&fresh {context["editorOpenTarget"]=json!(t);}
    *state.borrow_mut()=fresh;
}
pub(crate) fn request(cap:Option<Capability>,root:&Path,project:&str,cmd:Command)->Result<Value,String>{
    let cap=cap.ok_or(transport::NOT_LIVE)?;
    let t=&cmd.editor_open_target;
    if t.project_id!=project||!cmd.allowed(Some(t)){return Err("Pass an exact live Character Workbench editor target.".into());}
    if managed_working_sha(root,&cmd.key())?!=cmd.working_sha256{
        return Err("The exact managed Workbench copy changed before asking the window.".into());
    }
    let out=cap.offer_editor_open(project,transport::scope_tag(root,project),cmd.clone()).map_err(str::to_owned)?;
    if out!=cmd.displayed(){return Err(transport::NOT_LIVE.into());}
    Ok(out)
}

#[test]
fn editor_offer_is_not_a_process_and_refuses_wrong_or_stale_copy_tokens(){
    let target=Target{project_id:"project-a".into(),window_instance:Uuid::new_v4(),character_id:"character-AbC12".into(),
        card_generation:12,revision:21,source_sha256:"a".repeat(64),proof:Uuid::new_v4()};
    let call=Command{command_id:Uuid::new_v4(),editor_open_target:target.clone(),operation_id:"b".repeat(64),working_sha256:"c".repeat(64)};
    assert!(call.allowed(Some(&target)));
    assert!(!call.allowed(None));
    assert!(!call.allowed(Some(&Target{card_generation:13,..target.clone()})));
    assert!(!call.allowed(Some(&Target{proof:Uuid::new_v4(),..target.clone()})));
    assert!(!Command{operation_id:"../elsewhere".into(),..call.clone()}.allowed(Some(&target)));
    assert_eq!(call.displayed()["blenderStarted"],false);
    assert_eq!(call.displayed()["status"],"awaiting-user-confirmation");
    assert!(call.displayed().get("path").is_none());
}
