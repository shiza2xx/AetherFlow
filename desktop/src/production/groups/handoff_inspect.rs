//! Read-only inspection of one exact group's current handoff inputs.
use super::*;
use crate::production::{manual_view_prompts::ViewPromptScope, rig::RigMcpScope};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HandoffInspection {
    project_id: String,
    id: String,
    expected_revision: u64,
    group: String,
    expected_partition_sha256: String,
}

pub(crate) fn inspect_handoff(root: &Path, project: &str, req: HandoffInspection) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !group_id(&req.group) || !valid_digest(&req.expected_partition_sha256) {
        return Err(
            "Use an exact group key and partition SHA-256 from guided_workflow_get.".into(),
        );
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if route.completed != 8 {
        return Err(
            "This handoff inspection requires the active Prepare texture references stage.".into(),
        );
    }
    let run = route
        .group_run()
        .filter(|run| run.manifest.sha256 == req.expected_partition_sha256)
        .ok_or("The active texture partition changed. Read guided_workflow_get again.")?;
    let (i, group) = run
        .groups
        .iter()
        .enumerate()
        .find(|(_, g)| g.id == req.group)
        .ok_or("Choose an exact group in the active texture partition.")?;
    let mut stamps = list::verify_partition_receipts(&scope, &route, run)?.to_vec();
    for a in route.group_sources()? {
        stamps.push((a, scope.verify(a, io::sink(), "segmented source GLB")?));
    }
    let mut blockers = Vec::new();
    let mut files = Vec::new();
    let paint = |role, face| {
        let slot = Slot::Texture(i as u8, face);
        let candidate = route.get(slot);
        let (state, why) = if route.texture_accepted(slot) {
            ("accepted", "")
        } else if candidate.is_some() {
            (
                "pending",
                "Accept the current paint reference before packaging.",
            )
        } else if route.rejected_texture(slot).is_some() {
            ("rejected", "This paint reference was returned for changes.")
        } else {
            ("missing", "Import a paint reference for this face.")
        };
        (role, Some(slot), candidate, state, why)
    };
    for (role, slot, a, state, why) in [
        ("group-model", None, Some(&group.model), "registered", ""),
        paint("front-paint", Face::Front),
        paint("back-paint", Face::Back),
    ] {
        let (integrity, artifact) = match a {
            Some(a) => match scope.verify(a, io::sink(), role) {
                Ok(stamp) => {
                    stamps.push((a, stamp));
                    (
                        "sha256Matched",
                        json!({"sha256":a.sha256,"bytes":a.bytes,"format":a.extension}),
                    )
                }
                Err(_) => {
                    blockers.push(json!({"role":role,"code":"unverified","message":"The registered file is missing, unsafe or does not match its saved bytes."}));
                    ("unverified", Value::Null)
                }
            },
            None => ("notAvailable", Value::Null),
        };
        if !why.is_empty() {
            blockers.push(json!({"role":role,"code":state,"message":why}));
        }
        files.push(
            json!({"role":role,"slot":slot.map(Slot::key),"reviewStatus":state,
            "byteVerification":integrity,"artifact":artifact}),
        );
    }
    let mut local_package = json!({"status":"notChecked"});
    if blockers.is_empty() {
        let prompts = ViewPromptScope {
            root: root.to_owned(),
            project: project.to_owned(),
            card: req.id.clone(),
            revision: route.revision,
            source: references.clone(),
            texture_group: Some(group.id.clone()),
        };
        match prompts.inspect_texture_package(&route, i as u8, &group.id, &run.manifest.sha256) {
            Ok(package) => local_package = serde_json::to_value(package).map_err(err)?,
            Err(_) => blockers.push(json!({"role":"context","code":"unverified",
                "message":"The source artwork, accepted same-part views or group projection guides could not be verified."})),
        }
    }
    scope.recheck(&references, &route, &stamps)?;
    Ok(
        json!({"projectId":project,"characterId":req.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS[8].0,"group":group.id,"groupName":group.name,
        "source":group.source,"partitionSha256":run.manifest.sha256,
        "inputsReady":blockers.is_empty(),"localPackage":local_package,"deliveryVerification":"notChecked",
        "files":files,"blockers":blockers}),
    )
}
