//! Read-only inspection of current handoff inputs and managed texture packages.
use super::*;
use crate::production::{manual_view_prompts::ViewPromptScope, rig::RigMcpScope};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HandoffInspection {
    project_id: String,
    id: String,
    expected_revision: u64,
    group: Option<String>,
    expected_partition_sha256: Option<String>,
}

pub(crate) fn inspect_handoff(root: &Path, project: &str, req: HandoffInspection) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let scope = RigMcpScope::new(root, project, &req.id, req.expected_revision)?;
    let (references, route) = scope.load()?;
    if let Some(inputs) = early_handoff_slots(route.completed) {
        if req.group.is_some() || req.expected_partition_sha256.is_some() {
            return Err("Do not supply a texture group or partition for an early handoff.".into());
        }
        let relative = Path::new("characters").join(&req.id);
        let mut blockers = Vec::new();
        let mut files = Vec::new();
        let mut stamps = Vec::new();
        for slot in inputs {
            let key = slot.key();
            let (verification, artifact) = match route.get(slot) {
                Some(a) => match scope.verify(a, io::sink(), &key) {
                    Ok(stamp) => {
                        stamps.push((a, stamp));
                        (
                            "sha256Matched",
                            json!({"sha256":a.sha256,"bytes":a.bytes,"format":a.extension}),
                        )
                    }
                    Err(_) => {
                        let missing =
                            matches!(crate::projects::checked(root, &a.path(&relative)), Ok(None));
                        let (code, message) = if missing {
                            ("missing", "The registered input file is missing.")
                        } else {
                            (
                                "unverified",
                                "The registered input is unsafe or does not match its saved bytes.",
                            )
                        };
                        blockers.push(json!({"slot":key,"code":code,"message":message}));
                        (
                            if missing {
                                "notAvailable"
                            } else {
                                "unverified"
                            },
                            Value::Null,
                        )
                    }
                },
                None => {
                    blockers.push(json!({"slot":key,"code":"missing","message":"No current input is registered in this slot."}));
                    ("notAvailable", Value::Null)
                }
            };
            files.push(
                json!({"role":key,"slot":key,"byteVerification":verification,"artifact":artifact}),
            );
        }
        scope.recheck(&references, &route, &stamps)?;
        return Ok(json!({
            "projectId":project,"characterId":req.id,"workflowRevision":route.revision,
            "currentStepKey":STEPS[route.completed].0,"inputsReady":blockers.is_empty(),
            "localPackage":{"status":"notChecked"},"deliveryVerification":"notChecked",
            "files":files,"blockers":blockers,
        }));
    }
    if route.completed != 8 {
        return Err(
            "This handoff inspection requires the active Prepare texture references stage or an early mesh handoff.".into(),
        );
    }
    let (Some(group_key), Some(partition_sha)) = (
        req.group.as_deref(),
        req.expected_partition_sha256.as_deref(),
    ) else {
        return Err(
            "Use an exact group key and partition SHA-256 from guided_workflow_get.".into(),
        );
    };
    if !group_id(group_key) || !valid_digest(partition_sha) {
        return Err(
            "Use an exact group key and partition SHA-256 from guided_workflow_get.".into(),
        );
    }
    let run = route
        .group_run()
        .filter(|run| run.manifest.sha256 == partition_sha)
        .ok_or("The active texture partition changed. Read guided_workflow_get again.")?;
    let (i, group) = run
        .groups
        .iter()
        .enumerate()
        .find(|(_, g)| g.id == group_key)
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
