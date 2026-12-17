//! Narrow, explicitly authorized presets for the exact presented Character viewport.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset { Front, Right, Left, Back, Top }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Slot { Current, Candidate, Previous }

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Witness {
    pub project_id:String,
    pub window_instance:Uuid,
    pub owner_id:String,
    pub slot:Slot,
    pub revision_sha256:String,
    pub presented_view_id:Uuid,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Command {
    pub id:Uuid,
    pub target:Witness,
    pub preset:Preset,
}

impl Command {
    pub(super) fn is_same_source(a:&Witness,b:&Witness)->bool {
        a.project_id==b.project_id && a.window_instance==b.window_instance &&
        a.owner_id==b.owner_id && a.slot==b.slot && a.revision_sha256==b.revision_sha256
    }

    pub fn authorize(&self, camera_enabled:bool, blocking_ui:bool, frame:Option<&Witness>)
    ->Result<(), &'static str> {
        if !camera_enabled { return Err("This temporary session permits live UI reads only."); }
        if blocking_ui { return Err("The viewport is busy or has a pending local edit."); }
        if self.id.is_nil() || frame!=Some(&self.target) {
            return Err("The exact rendered target changed. Refresh live UI context.");
        }
        Ok(())
    }

    pub fn verify_ack(&self, shown:&Witness, shown_preset:Option<Preset>, accepted_noop:bool)
    ->Result<(), &'static str> {
        if !Self::is_same_source(&self.target,shown) || shown_preset!=Some(self.preset)
            || (!accepted_noop && self.target.presented_view_id==shown.presented_view_id) {
            return Err("The exact requested viewport was not confirmed.");
        }
        Ok(())
    }
}

#[test]
fn separate_opt_in_and_presented_stamp_are_both_required() {
    let source=Witness {
        project_id:"project-exact".into(),window_instance:Uuid::new_v4(),
        owner_id:"character-exact".into(),slot:Slot::Candidate,
        revision_sha256:"d".repeat(64),presented_view_id:Uuid::new_v4()
    };
    let request=Command {id:Uuid::new_v4(),target:source.clone(),preset:Preset::Top};
    assert!(request.authorize(false,false,Some(&source)).is_err());
    assert!(request.authorize(true,true,Some(&source)).is_err());
    assert!(request.authorize(true,false,None).is_err());
    assert!(request.authorize(true,false,Some(&source)).is_ok());
    let mut draw=source.clone();
    assert!(request.verify_ack(&draw,Some(Preset::Top),false).is_err());
    assert!(request.verify_ack(&draw,Some(Preset::Top),true).is_ok());
    draw.presented_view_id=Uuid::new_v4();
    assert!(request.verify_ack(&draw,Some(Preset::Right),false).is_err());
    assert!(request.verify_ack(&draw,Some(Preset::Top),false).is_ok());
    draw.slot=Slot::Current;
    assert!(request.verify_ack(&draw,Some(Preset::Top),false).is_err());
}
