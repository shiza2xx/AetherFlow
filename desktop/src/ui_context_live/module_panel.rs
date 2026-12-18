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
pub(crate) struct ManagedSelection {
    pub operation_id: Uuid,
    pub expected_candidate_id: Uuid,
    pub manifest_sha256: String,
    pub working_sha256: String,
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct OpenModule {
    pub(super) command_id: Uuid,
    pub(super) geometry: GeometryTarget,
    pub(super) item_id: Uuid,
    pub(super) artifact_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) managed: Option<ManagedSelection>,
}

impl OpenModule {
    pub(super) fn allowed(&self, witness: Option<&GeometryTarget>) -> bool {
        !self.command_id.is_nil()
            && !self.item_id.is_nil()
            && !self.geometry.proof.is_nil()
            && digest(&self.artifact_id)
            && self.managed.as_ref().is_none_or(|m| !m.operation_id.is_nil() && !m.expected_candidate_id.is_nil()
                && digest(&m.manifest_sha256) && digest(&m.working_sha256))
            && witness == Some(&self.geometry)
    }

    pub(super) fn receipt(&self) -> serde_json::Value {
        let mut out=serde_json::json!({
            "projectId":self.geometry.project_id,"commandId":self.command_id,
            "assetJobId":self.geometry.job_id,"assetItemId":self.item_id,
            "workflowRevision":self.geometry.revision,"artifactId":self.artifact_id,
            "panel":"module-workbench","panelStatus":"presented","rendererConfirmed":false
        });
        if let Some(op) = &self.managed {
            out["operationId"]=serde_json::json!(op.operation_id);
            out["workingSha256"]=serde_json::json!(op.working_sha256);
            out["confirmationRequired"]=serde_json::json!(true);
            out["editorStarted"]=serde_json::json!(false);
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct OpenMaterialEditor {
    pub(super) command_id: Uuid,
    pub(super) geometry: GeometryTarget,
    pub(super) material: crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MaterialEditorRequest,
}

impl OpenMaterialEditor {
    pub(super) fn allowed(&self, witness: Option<&GeometryTarget>) -> bool {
        witness == Some(&self.geometry) && !self.command_id.is_nil() && !self.geometry.proof.is_nil()
            && self.material.well_formed()
            && self.material.source.project_id == self.geometry.project_id
            && self.material.source.asset_job_id == self.geometry.job_id
            && self.material.source.expected_revision == self.geometry.revision
    }

    pub(super) fn receipt(&self) -> serde_json::Value {
        serde_json::json!({"projectId":self.geometry.project_id,"commandId":self.command_id,
            "assetJobId":self.geometry.job_id,"assetItemId":self.material.source.asset_item_id,
            "workflowRevision":self.geometry.revision,"operationId":self.material.operation_id,
            "workingSha256":self.material.working_sha256,"panel":"material-workbench",
            "panelStatus":"presented","confirmationRequired":true,"editorStarted":false})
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
        artifact_id:"a".repeat(64),managed:None,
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
    assert!(command.receipt().get("editorStarted").is_none());
    let managed = OpenModule { managed: Some(ManagedSelection {
        operation_id: Uuid::new_v4(),expected_candidate_id:Uuid::new_v4(),
        manifest_sha256:"b".repeat(64),working_sha256:"c".repeat(64),
    }), ..command };
    assert!(managed.allowed(Some(&source)));
    assert!(!managed.allowed(Some(&stale)));
    assert_eq!(managed.receipt()["confirmationRequired"],true);
    assert_eq!(managed.receipt()["editorStarted"],false);
    let mut damaged=managed.clone();
    damaged.managed.as_mut().unwrap().working_sha256="../working.blend".into();
    assert!(!damaged.allowed(Some(&source)));
}
