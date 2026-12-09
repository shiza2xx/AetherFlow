//! Read an existing native character preview binding; never start a preview job.
use super::*;
use crate::production::rig::RigMcpScope;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PreviewStatusRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    artifact_id: String,
}

struct PreviewBinding<'a> {
    model: &'a Artifact,
    preview: &'a Artifact,
    proof: &'a Artifact,
    kind: PreviewKind,
}

#[derive(Clone, Copy)]
enum PreviewKind {
    ReturnedRig,
    Workbench,
    Texture,
}

impl PreviewKind {
    fn label(self) -> &'static str {
        match self {
            Self::ReturnedRig => "returned-rig",
            Self::Workbench => "accepted-workbench-correction",
            Self::Texture => "texture-repair",
        }
    }
}

impl Route {
    fn saved_preview_binding(&self) -> Option<PreviewBinding<'_>> {
        match self.completed {
            13 => {
                if let Some(c) = self.texture_candidate() {
                    return Some(PreviewBinding {
                        model: &c.model,
                        preview: &c.preview,
                        proof: &c.report,
                        kind: PreviewKind::Texture,
                    });
                }
                if let Some(c) = self.accepted_character_correction() {
                    return Some(PreviewBinding {
                        model: &c.model,
                        preview: &c.preview,
                        proof: &c.proof,
                        kind: PreviewKind::Workbench,
                    });
                }
            }
            12 => {}
            _ => return None,
        }
        let r = self.returned_rig()?;
        Some(PreviewBinding {
            model: &r.model,
            preview: &r.preview,
            proof: &r.proof,
            kind: PreviewKind::ReturnedRig,
        })
    }

    pub(crate) fn saved_preview_source(&self) -> Option<&Artifact> {
        self.saved_preview_binding().map(|b| b.model)
    }
}

pub(crate) fn read_preview_status(
    root: &Path,
    project: &str,
    req: PreviewStatusRequest,
) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_digest(&req.artifact_id) {
        return Err("Use the exact active BLEND artifact SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    let b = route
        .saved_preview_binding()
        .filter(|b| b.model.sha256 == req.artifact_id)
        .ok_or("No saved preview binding for that active BLEND; refresh guided_workflow_get.")?;
    if b.model.extension != "blend" || b.preview.extension != "glb" || b.proof.extension != "json" {
        return Err("Unexpected saved preview file types.".into());
    }
    let stamps = [
        (
            b.model,
            scope.verify(b.model, io::sink(), "active preview source BLEND")?,
        ),
        (
            b.preview,
            scope.verify(b.preview, io::sink(), "active saved preview GLB")?,
        ),
        (
            b.proof,
            scope.verify(b.proof, io::sink(), "active saved preview proof")?,
        ),
    ];
    match b.kind {
        PreviewKind::Texture => {
            let evidence = read_material_evidence(
                root,
                project,
                MaterialEvidenceRequest {
                    project_id: project.to_owned(),
                    id: req.id.clone(),
                    expected_revision: route.revision,
                    artifact_id: b.model.sha256.clone(),
                },
            )?;
            if evidence["audit"]["auditSha256"] != b.proof.sha256
                || evidence["audit"]["previewSha256"] != b.preview.sha256
            {
                return Err("The texture audit does not bind this saved preview.".into());
            }
        }
        PreviewKind::Workbench => {
            let context = workbench::verified_character_workbench_context(
                root,
                project,
                &req.id,
                route.revision,
                &b.model.sha256,
                false,
            )?;
            if context["source"]["previewSha256"] != b.preview.sha256 {
                return Err("The Workbench audit does not bind this saved preview.".into());
            }
        }
        PreviewKind::ReturnedRig => {
            let evidence = crate::production::rig::verify_saved_return(
                root,
                project,
                &req.id,
                route.revision,
                &b.proof.sha256,
            )?;
            if evidence["preview"]["sha256"] != b.preview.sha256 {
                return Err("The returned-rig audit does not bind this saved preview.".into());
            }
        }
    }
    scope.recheck(&references, &route, &stamps)?;
    Ok(json!({
        "scope":"savedNativeCharacterPreview","status":"verifiedSavedPreview",
        "projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[route.completed].0,"artifactId":b.model.sha256,
        "sourceHash":b.model.sha256,"sourceKind":b.kind.label(),
        "previewHash":b.preview.sha256,"previewBytes":b.preview.bytes,
        "proofSha256":b.proof.sha256,"byteVerification":"sha256Matched",
        "rigReviewApproved":route.completed > 12,"livePreviewChecked":false,
        "legacyProcessingIdentityChecked":false,"deformationQualityVerified":false
    }))
}
