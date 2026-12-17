use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::{cell::RefCell,path::Path,rc::Rc};
use uuid::Uuid;
use super::transport::{self,Capability,NativeQuery};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Target {
    pub project_id: String,
    pub window_instance: Uuid,
    pub character_id: String,
    pub card_generation: u64,
    pub proof: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Recover {
    pub command_id: Uuid,
    pub target: Target,
    pub delivery_id: String,
}

impl Recover {
    pub(super) fn valid(&self, shown:Option<&Target>) -> bool {
        !self.command_id.is_nil() && !self.target.proof.is_nil()
            && !self.target.window_instance.is_nil()
            && crate::characters::valid_digest(&self.delivery_id)
            && shown==Some(&self.target)
    }

    pub(super) fn shown(&self, issued_route_revision:u64) -> Value {
        json!({"projectId":self.target.project_id,"commandId":self.command_id,
            "characterId":self.target.character_id,"deliveryId":self.delivery_id,
            "issuedRouteRevision":issued_route_revision,
            "status":"awaiting-destination","copied":false,"startsBlender":false})
    }
}

pub(super) struct Awaiting {
    pub query: NativeQuery,
    pub cmd: Recover,
    pub revision: u64,
}

pub(super) fn paint_context(
    context:&mut Value, proof:&Rc<RefCell<Option<Target>>>,
    ready:Option<(String,String,u64)>, instance:Uuid,
) {
    let Some((project_id,character_id,card_generation))=ready else {
        proof.borrow_mut().take();
        return;
    };
    let target=Target {
        project_id,window_instance:instance,character_id,card_generation,proof:Uuid::new_v4(),
    };
    context["deliveryRecoveryTarget"]=json!(target);
    context["deliveryIssueTarget"]=json!(target);
    *proof.borrow_mut()=Some(target);
}

pub(crate) fn request(cap:Option<Capability>,root:&Path,project:&str,cmd:Recover)->Result<Value,String> {
    if cmd.target.project_id!=project || !cmd.valid(Some(&cmd.target)) {
        return Err("Pass the exact live character target and saved delivery receipt.".into());
    }
    let reply=cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap|cap.recover_delivery(project,transport::scope_tag(root,project),cmd.clone()))
        .map_err(str::to_owned)?;
    if reply["projectId"]!=project || reply["commandId"]!=json!(cmd.command_id)
        || reply["characterId"]!=cmd.target.character_id || reply["deliveryId"]!=cmd.delivery_id
        || reply["status"]!="awaiting-destination" || reply["copied"]!=false
        || reply["startsBlender"]!=false || reply["issuedRouteRevision"].as_u64().is_none_or(|r|r==0)
        || reply.get("path").is_some()
    {
        return Err(transport::NOT_LIVE.into());
    }
    Ok(reply)
}

#[test]
fn staged_recovery_never_claims_copy_or_accepts_a_path() {
    let target=Target {project_id:"project-recovery".into(),window_instance:Uuid::new_v4(),
        character_id:"character-SameXX".into(),card_generation:6,proof:Uuid::new_v4()};
    let cmd=Recover {command_id:Uuid::new_v4(),delivery_id:"b".repeat(64),target:target.clone()};
    assert!(cmd.valid(Some(&target)));
    assert!(!cmd.valid(None));
    let wrong=Target {card_generation:7,..target.clone()};
    assert!(!cmd.valid(Some(&wrong)));
    let wrong=Recover {delivery_id:"/path/to/unsafe.glb".into(),..cmd.clone()};
    assert!(!wrong.valid(Some(&target)));
    let shown=cmd.shown(3);
    assert_eq!(shown["status"],"awaiting-destination");
    assert_eq!(shown["issuedRouteRevision"],3);
    assert_eq!(shown["copied"],false);
    assert!(shown.get("path").is_none());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="lowercase")]
pub(crate) enum SeparateFormat { Fbx, Obj }

impl SeparateFormat {
    pub(crate) fn label(self)->&'static str {
        match self {Self::Fbx=>"FBX",Self::Obj=>"OBJ"}
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Issue {
    pub command_id: Uuid,
    pub target: Target,
    pub expected_revision: u64,
    pub final_glb_sha256: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub separate_format: Option<SeparateFormat>,
}

impl Issue {
    pub(super) fn valid(&self,shown:Option<&Target>) -> bool {
        !self.command_id.is_nil() && !self.target.proof.is_nil()
            && !self.target.window_instance.is_nil() && self.expected_revision>0
            && crate::characters::valid_digest(&self.final_glb_sha256)
            && shown==Some(&self.target)
    }

    pub(super) fn shown(&self) -> Value {
        let mut response=json!({"projectId":self.target.project_id,"commandId":self.command_id,
            "characterId":self.target.character_id,"routeRevision":self.expected_revision,
            "finalGlbSha256":self.final_glb_sha256,"status":"awaiting-destination",
            "copied":false,"registered":false,"startsBlender":false});
        if let Some(format)=self.separate_format {response["format"]=json!(format);}
        response
    }
}

pub(super) struct AwaitingIssue {
    pub query: NativeQuery,
    pub cmd: Issue,
}

pub(crate) fn request_issue(cap:Option<Capability>,root:&Path,project:&str,cmd:Issue)->Result<Value,String> {
    if cmd.target.project_id!=project || !cmd.valid(Some(&cmd.target)) {
        return Err("Pass the exact live character target and approved final revision and GLB SHA-256.".into());
    }
    let reply=cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap|cap.issue_delivery(project,transport::scope_tag(root,project),cmd.clone()))
        .map_err(str::to_owned)?;
    if reply==cmd.shown() {Ok(reply)} else {Err(transport::NOT_LIVE.into())}
}

#[test]
fn approved_export_request_does_not_register_or_copy() {
    let target=Target {project_id:"project-issue".into(),window_instance:Uuid::new_v4(),
        character_id:"character-SameXX".into(),card_generation:6,proof:Uuid::new_v4()};
    let cmd=Issue {command_id:Uuid::new_v4(),expected_revision:89,
        final_glb_sha256:"a".repeat(64),target:target.clone(),separate_format:None};
    assert!(cmd.valid(Some(&target)));
    assert!(!cmd.valid(None));
    let unknown=Issue {expected_revision:0,..cmd.clone()};
    assert!(!unknown.valid(Some(&target)));
    let result=cmd.shown();
    assert_eq!(result["registered"],false);
    assert_eq!(result["copied"],false);
    assert!(result.get("path").is_none());
}

#[test]
fn separate_format_requests_wait_for_user_native_picker_and_report_no_export() {
    let target=Target {project_id:"project-issue".into(),window_instance:Uuid::new_v4(),
        character_id:"character-SameXX".into(),card_generation:6,proof:Uuid::new_v4()};
    let cmd=Issue {command_id:Uuid::new_v4(),expected_revision:89,final_glb_sha256:"a".repeat(64),
        target:target.clone(),separate_format:Some(SeparateFormat::Fbx)};
    for format in [SeparateFormat::Fbx,SeparateFormat::Obj] {
        let exact=Issue {separate_format:Some(format),..cmd.clone()};
        assert!(exact.valid(Some(&target)));
        assert!(!exact.valid(None));
        let result=exact.shown();
        assert_eq!(result["format"],json!(format));
        assert_eq!(result["status"],"awaiting-destination");
        assert_eq!(result["copied"],false);
        assert_eq!(result["registered"],false);
        assert_eq!(result["startsBlender"],false);
        assert!(result.get("path").is_none());
    }
    let mut wire=json!(cmd);
    wire["path"]=json!("arbitrary");
    assert!(serde_json::from_value::<Issue>(wire).is_err());
}
