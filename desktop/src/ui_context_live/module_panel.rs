//! A navigable, already-open Geometry view. This is not a cutting, editing or
//! rendering capability; it can mount only the approved Module's native panel.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct GeometryTarget {
    pub(super) project_id: String,
    pub(super) window_instance: Uuid,
    pub(super) proof: Uuid,
    pub(super) job_id: String,
    pub(super) revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct OpenModule {
    pub(super) command_id: Uuid,
    pub(super) geometry: GeometryTarget,
    pub(super) item_id: Uuid,
    pub(super) artifact_id: String,
}

impl OpenModule {
    pub(super) fn allowed(&self, witness: Option<&GeometryTarget>) -> bool {
        !self.command_id.is_nil()
            && !self.item_id.is_nil()
            && !self.geometry.proof.is_nil()
            && self.artifact_id.len() == 64
            && self.artifact_id.bytes().all(|b| b.is_ascii_digit() || matches!(b,b'a'..=b'f'))
            && witness == Some(&self.geometry)
    }

    pub(super) fn receipt(&self) -> serde_json::Value {
        serde_json::json!({
            "projectId":self.geometry.project_id,"commandId":self.command_id,
            "assetJobId":self.geometry.job_id,"assetItemId":self.item_id,
            "workflowRevision":self.geometry.revision,"artifactId":self.artifact_id,
            "panel":"module-workbench","panelStatus":"presented","rendererConfirmed":false
        })
    }
}

#[test]
fn module_panel_permission_is_exact_and_does_not_report_rendering() {
    let source = GeometryTarget {
        project_id:"project-own".into(), window_instance:Uuid::new_v4(),
        proof:Uuid::new_v4(),job_id:"job-a".into(),revision:44,
    };
    let command = OpenModule {
        command_id:Uuid::new_v4(),geometry:source.clone(),item_id:Uuid::new_v4(),
        artifact_id:"a".repeat(64),
    };
    assert!(command.allowed(Some(&source)));
    assert!(!command.allowed(None));
    let stale = GeometryTarget { revision:45, ..source.clone() };
    assert!(!command.allowed(Some(&stale)));
    let replaced = GeometryTarget { proof:Uuid::new_v4(), ..source.clone() };
    assert!(!command.allowed(Some(&replaced)));
    let damage = OpenModule { artifact_id:"../asset.glb".into(), ..command.clone() };
    assert!(!damage.allowed(Some(&source)));
    assert_eq!(command.receipt()["rendererConfirmed"],false);
}
