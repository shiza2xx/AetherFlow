use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct Target {
    pub project_id: String,
    pub window_instance: Uuid,
    pub owner_id: String,
    pub slot: String,
    pub revision_sha256: String,
    pub proof: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct SelectPart {
    pub command_id: Uuid,
    pub scene: Target,
    pub node_index: usize,
}

impl SelectPart {
    pub(super) fn exact(&self, offered:Option<&Target>) -> bool {
        !self.command_id.is_nil() && !self.scene.proof.is_nil() && offered==Some(&self.scene)
    }

    pub(super) fn receipt(&self, label:&str) -> Value {
        json!({"projectId":self.scene.project_id,"commandId":self.command_id,
            "ownerId":self.scene.owner_id,"slot":self.scene.slot,
            "revisionSha256":self.scene.revision_sha256,"nodeIndex":self.node_index,
            "selected":label,"status":"selection-presented","rendererChanged":false})
    }
}

#[test]
fn node_selector_receipt_is_exact_and_does_not_claim_model_render_changes() {
    let scene=Target {project_id:"project-sel".into(),window_instance:Uuid::new_v4(),
        owner_id:"character-Clause".into(),slot:"candidate".into(),
        revision_sha256:"a".repeat(64),proof:Uuid::new_v4()};
    let cmd=SelectPart{command_id:Uuid::new_v4(),scene:scene.clone(),node_index:7};
    assert!(cmd.exact(Some(&scene)));
    assert!(!cmd.exact(None));
    let changed=Target {revision_sha256:"b".repeat(64),..scene.clone()};
    assert!(!cmd.exact(Some(&changed)));
    assert_eq!(cmd.receipt("Same")["nodeIndex"],7);
    assert_eq!(cmd.receipt("Same")["rendererChanged"],false);
}

use super::transport::{self, Capability, NativeQuery};
use crate::model_parts::{Owner,PartRow};
use std::{cell::RefCell,path::Path,rc::Rc};

pub(super) struct Proof {
    pub target: Target,
    pub owner: Owner,
}

pub(super) struct Awaiting {
    pub query: NativeQuery,
    pub cmd: SelectPart,
    pub owner: Owner,
}

pub(super) fn paint_context(
    context:&mut Value, proof:&Rc<RefCell<Option<Proof>>>, scope:Option<(Owner,Vec<PartRow>)>,
    instance:Uuid,
) {
    let Some((owner,rows))=scope else {
        proof.borrow_mut().take();
        return;
    };
    if rows.is_empty() {
        proof.borrow_mut().take();
        return;
    }
    let target=Target {
        project_id:owner.project.clone(),window_instance:instance,owner_id:owner.card.clone(),
        slot:owner.slot.label().to_ascii_lowercase(),revision_sha256:owner.revision.clone(),
        proof:Uuid::new_v4(),
    };
    context["sceneParts"]=json!({"target":target,"rows":rows});
    *proof.borrow_mut()=Some(Proof {target,owner});
}

pub(crate) fn request(cap:Option<Capability>,root:&Path,project:&str,cmd:SelectPart) -> Result<Value,String> {
    if cmd.scene.project_id!=project || !cmd.exact(Some(&cmd.scene)) {
        return Err("Pass a fresh scene target for the exact live model and node index.".into());
    }
    let reply=cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.select_part(project,transport::scope_tag(root,project),cmd.clone()))
        .map_err(str::to_owned)?;
    if reply["projectId"]!=project || reply["commandId"]!=json!(cmd.command_id)
        || reply["ownerId"]!=cmd.scene.owner_id || reply["slot"]!=cmd.scene.slot
        || reply["revisionSha256"]!=cmd.scene.revision_sha256
        || reply["nodeIndex"]!=cmd.node_index || reply["status"]!="selection-presented"
        || reply["rendererChanged"]!=false || !reply["selected"].is_string()
    {
        return Err(transport::NOT_LIVE.into());
    }
    Ok(reply)
}
