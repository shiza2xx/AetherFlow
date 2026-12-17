//! Saved Texture repair evidence, not the legacy derived-preview material audit.
use super::*;
use crate::production::rig::RigMcpScope;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaterialEvidenceRequest {
    pub(super) project_id: String,
    pub(super) id: String,
    pub(super) expected_revision: u64,
    pub(super) artifact_id: String,
}

impl Route {
    pub(crate) fn material_evidence_source(&self) -> Option<&Artifact> {
        (self.completed == 13)
            .then(|| self.texture_model())
            .flatten()
    }
}

fn verify_report(report: &Value, c: &TextureCandidate, route: &Route) -> R<()> {
    let rig = route.returned_rig().ok_or("Missing approved rig.")?;
    let choice = if c.target.is_some() {
        "replaced"
    } else {
        "keep"
    };
    let accepted = route
        .accepted_character_correction()
        .map(|x| &x.model.sha256);
    if report["format"] != 1
        || report["mode"] != "audit"
        || report["autoexec"] != "disabled"
        || !report["blenderVersion"]
            .as_str()
            .and_then(|v| v.split_whitespace().next())
            .is_some_and(ok_version)
        || report["sourceHash"] != c.parent
        || report["outputHash"] != c.model.sha256
        || report["previewHash"] != c.preview.sha256
        || report["beforePreviewSha256"] != c.before_preview.sha256
        || report["inputRigSha256"] != rig.model.sha256
        || report["inputRigAuditSha256"] != rig.proof.sha256
        || report["acceptedWorkbenchSha256"] != json!(accepted)
        || report["choice"] != choice
        || report["selected"] != json!(c.target)
        || report["mapSha256"] != json!(c.png.as_ref().map(|p| &p.sha256))
        || !texture_audit_ok(report, rig.triangles, rig.bones)
    {
        return Err(
            "Saved texture audit does not match the current model, preview and repair lineage."
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn read_material_evidence(
    root: &Path,
    project: &str,
    req: MaterialEvidenceRequest,
) -> R<Value> {
    read_material_evidence_inner(root, project, req, None)
}

pub(super) fn read_texture_preview_repair_evidence(
    root:&Path, project:&str, req:MaterialEvidenceRequest, missing:&Artifact,
)->R<Value>{
    read_material_evidence_inner(root,project,req,Some(missing))
}

fn read_material_evidence_inner(
    root:&Path, project:&str, req:MaterialEvidenceRequest, missing:Option<&Artifact>,
)->R<Value>{
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_digest(&req.artifact_id) {
        return Err("Use the exact Texture repair BLEND artifact SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if let Some(missing)=missing {
        let relative = Path::new("characters").join(&req.id);
        if route.completed!=13
            || route.texture_candidate().is_none_or(|c| c.preview!=*missing || c.model.sha256!=req.artifact_id)
            || crate::projects::checked(root,&missing.path(&relative))?.is_some() {
            return Err("Only the exact absent active Texture repair preview may be excluded from preview verification.".into());
        }
    }
    let model = route
        .material_evidence_source()
        .filter(|a| a.sha256 == req.artifact_id)
        .ok_or("Choose the active Texture repair BLEND; read guided_workflow_get again.")?;
    let (base, base_preview) = route
        .texture_base()
        .ok_or("Missing texture repair source.")?;
    // Check the independently recorded returned rig and accepted Workbench
    // ancestry before presenting any native texture evidence.
    character_workbench_context(root, project, &req.id, route.revision, &base.sha256)?;
    let mut stamps = vec![
        (
            model,
            scope.verify(model, io::sink(), "active Texture repair BLEND")?,
        ),
        (
            base_preview,
            scope.verify(base_preview, io::sink(), "texture baseline preview")?,
        ),
    ];
    let mut evidence = Value::Null;
    let mut cursor = route.polish.current;
    while let Some(index) = cursor {
        let c = &route.polish.versions[index];
        if c.report.bytes > 2 * 1024 * 1024 {
            return Err("Saved texture audit is too large.".into());
        }
        let mut bytes = Vec::new();
        stamps.push((
            &c.report,
            scope.verify(&c.report, &mut bytes, "texture audit")?,
        ));
        let report: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Malformed saved texture audit.")?;
        verify_report(&report, c, &route)?;
        for (a, label) in [
            (&c.model, "audited texture BLEND"),
            (&c.preview, "audited texture preview"),
            (&c.before_preview, "before-repair preview"),
        ]
        .into_iter()
        .chain(c.png.as_ref().map(|a| (a, "audited replacement PNG")))
        {
            if label=="audited texture preview" && Some(index)==route.polish.current && missing==Some(a) {
                continue;
            }
            stamps.push((a, scope.verify(a, io::sink(), label)?));
        }
        if evidence.is_null() {
            evidence = json!({
                "auditSha256":c.report.sha256, "inputSha256":c.parent,
                "outputSha256":c.model.sha256, "previewSha256":c.preview.sha256,
                "status":"verifiedSavedReport","decision":report["choice"],
                "replacement":c.target.as_ref().zip(c.png.as_ref()).map(|(target,png)|
                    json!({"material":target.material,"channel":target.channel,"pngSha256":png.sha256})),
                "checks":{"packedPbrVerified":true,"geometryUvAndRigPreserved":true,
                    "otherMaterialGraphsPreserved":true,"previewIsRestPose":true,
                    "deformationQualityVerified":false}
            });
        }
        cursor = if c.parent == base.sha256 && c.before_preview.sha256 == base_preview.sha256 {
            None
        } else {
            Some(
                route.polish.versions[..index]
                    .iter()
                    .rposition(|prior| {
                        prior.origin == base.sha256
                            && prior.model.sha256 == c.parent
                            && prior.preview.sha256 == c.before_preview.sha256
                    })
                    .ok_or("The saved texture audit has no matching parent model and preview.")?,
            )
        };
    }
    scope.recheck(&references, &route, &stamps)?;
    let scan = route.polish.scan.as_ref().map(|s| {
        json!({
            "status":"recordedSlots","sourceSha256":s.source,"targets":s.targets
        })
    });
    Ok(json!({
        "projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[13].0,"artifactId":model.sha256,
        "sourceByteVerification":"sha256Matched",
        "scope":"savedNativeTextureRepairEvidence","liveAuditPerformed":false,
        "legacyPreviewAuditCovered":false,"scannedChannels":["base-color","normal"],
        "scan":scan,"audit":evidence
    }))
}
