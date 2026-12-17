//! Exact live offer to show a cancellation confirmation, not process control.
use super::transport::{self,Capability,NativeQuery};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::{cell::RefCell,path::Path,rc::Rc};
use uuid::Uuid;

#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct Owner {
    pub project_id:String,
    pub character_id:String,
    pub card_generation:u64,
    pub revision:u64,
    pub job_id:Uuid,
}

#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Target {
    pub project_id:String,
    pub window_instance:Uuid,
    pub character_id:String,
    pub card_generation:u64,
    pub revision:u64,
    pub job_id:Uuid,
    pub proof:Uuid,
}

impl Target {
    pub(super) fn matches_owner(&self,owner:&Owner)->bool{
        self.project_id==owner.project_id && self.character_id==owner.character_id
            && self.card_generation==owner.card_generation && self.revision==owner.revision
            && self.job_id==owner.job_id
    }
}

#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Command {
    pub command_id:Uuid,
    pub export_cancel_target:Target,
}

impl Command {
    pub(super) fn allowed(&self,target:Option<&Target>)->bool{
        let own=&self.export_cancel_target;
        !self.command_id.is_nil() && !own.proof.is_nil() && !own.window_instance.is_nil()
            && !own.job_id.is_nil() && own.revision>0 && target==Some(own)
    }

    pub(super) fn displayed(&self)->Value{
        let t=&self.export_cancel_target;
        json!({"projectId":t.project_id,"characterId":t.character_id,"commandId":self.command_id,
            "jobId":t.job_id,"revision":t.revision,"status":"awaiting-user-confirmation",
            "cancelRequested":false,"cancelled":false})
    }
}

pub(super) struct Awaiting {
    pub query:NativeQuery,
    pub command:Command,
}

pub(super) fn paint_context(context:&mut Value, state:&Rc<RefCell<Option<Target>>>,
    owner:Option<Owner>, window_instance:Uuid){
    let fresh=owner.map(|owner|Target{project_id:owner.project_id,character_id:owner.character_id,
        card_generation:owner.card_generation,revision:owner.revision,job_id:owner.job_id,window_instance,proof:Uuid::new_v4()});
    if let Some(value)=fresh.as_ref(){context["exportCancelTarget"]=json!(value);}
    *state.borrow_mut()=fresh;
}

pub(crate) fn request(cap:Option<Capability>,root:&Path,project:&str,cmd:Command)->Result<Value,String>{
    let t=&cmd.export_cancel_target;
    if t.project_id!=project || !cmd.allowed(Some(t)){
        return Err("Pass the exact live Blender export cancellation offer.".into());
    }
    let result=cap.ok_or(transport::NOT_LIVE)
        .and_then(|c|c.offer_export_cancel(project,transport::scope_tag(root,project),cmd.clone()))
        .map_err(str::to_owned)?;
    if result!=cmd.displayed(){return Err(transport::NOT_LIVE.into());}
    Ok(result)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn cancel_confirmation_does_not_acknowledge_a_stop_or_match_foreign_jobs(){
        let t=Target{project_id:"project-current".into(),character_id:"character-AbC123".into(),
            card_generation:2,revision:31,job_id:Uuid::new_v4(),window_instance:Uuid::new_v4(),proof:Uuid::new_v4()};
        let cmd=Command{command_id:Uuid::new_v4(),export_cancel_target:t.clone()};
        assert!(cmd.allowed(Some(&t)));
        assert!(!cmd.allowed(None));
        assert!(!cmd.allowed(Some(&Target{job_id:Uuid::new_v4(),..t.clone()})));
        assert!(!cmd.allowed(Some(&Target{window_instance:Uuid::new_v4(),..t})));
        let response=cmd.displayed();
        assert_eq!(response["status"],"awaiting-user-confirmation");
        assert_eq!(response["cancelRequested"],false);
        assert_eq!(response["cancelled"],false);
        assert!(response.get("path").is_none());
    }
}
