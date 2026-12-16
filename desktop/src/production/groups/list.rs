//! Compact, read-only projection of saved native group evidence.
use super::*;
use crate::production::rig::RigMcpScope;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ComponentList {
    project_id: String,
    id: String,
    expected_revision: u64,
    source: Option<Part>,
    group: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

// Both native receipts preserve Blender's labeled sourceHashes object. The
// saved route's internal [head, body] array is a different representation.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SourceHashes {
    ByRole { head: String, body: String },
}

impl SourceHashes {
    fn get(&self, source: Part) -> &str {
        let Self::ByRole { head, body } = self;
        match source {
            Part::Head => head,
            Part::Body => body,
        }
    }

    fn matches(&self, saved: &[String; 2]) -> bool {
        self.get(Part::Head) == saved[0] && self.get(Part::Body) == saved[1]
    }
}

#[cfg(test)]
#[test]
fn matches_labeled_blender_sources_by_role_not_property_order() {
    let head = "a".repeat(64);
    let body = "b".repeat(64);
    let saved = [head.clone(), body.clone()];
    let parse = |raw: &str| serde_json::from_str::<SourceHashes>(raw);
    let named = format!(r#"{{"body":"{body}","head":"{head}"}}"#);
    assert!(parse(&named).unwrap().matches(&saved));
    let swapped = format!(r#"{{"head":"{body}","body":"{head}"}}"#);
    assert!(!parse(&swapped).unwrap().matches(&saved));
    for invalid in [
        format!(r#"{{"head":"{head}"}}"#),
        format!(r#"{{"head":"{head}","body":"{body}","extra":"{head}"}}"#),
        format!(r#"{{"head":"{head}","body":"{body}","head":"{head}"}}"#),
        format!(r#"["{head}","{body}"]"#),
    ] {
        assert!(parse(&invalid).is_err(), "{invalid}");
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InventoryReceipt {
    format: u8,
    source_hashes: SourceHashes,
    model_hash: String,
    autoexec: String,
    blender_version: String,
    inventory: Vec<Component>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Component {
    component_id: String,
    source: Part,
    source_hash: String,
    object: String,
    vertex_count: u64,
    face_count: u64,
    bounds: Bounds,
    materials: Vec<Option<String>>,
}

#[derive(Serialize, Deserialize)]
struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartitionReceipt {
    format: u8,
    source_hashes: SourceHashes,
    inventory_hash: String,
    baseline_hash: String,
    overview_hashes: [String; 4],
    autoexec: String,
    blender_version: String,
    groups: Vec<SavedGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedGroup {
    id: String,
    name: String,
    source: Part,
    component_ids: Vec<String>,
    model_hash: String,
    front_hash: String,
    back_hash: String,
    surface_signature: String,
    preservation: Preservation,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Preservation {
    world_surface_preserved: bool,
}

fn display_name(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 255 && !s.chars().any(char::is_control)
}

fn check_components<'a>(
    raw: &'a InventoryReceipt,
    inventory: &Inventory,
) -> R<BTreeMap<&'a str, Part>> {
    if raw.format != 1
        || raw.autoexec != "disabled"
        || !raw
            .blender_version
            .split_whitespace()
            .next()
            .is_some_and(ok_version)
        || raw.model_hash != inventory.model.sha256
        || !raw.source_hashes.matches(&inventory.sources)
        || raw.inventory.len() != inventory.count
    {
        return Err("Component receipt does not match the active inventory and sources.".into());
    }
    let mut ids = BTreeMap::new();
    for row in &raw.inventory {
        if row.component_id.len() != 24
            || !row
                .component_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || row.source_hash != raw.source_hashes.get(row.source)
            || row.vertex_count < 3
            || row.face_count == 0
            || !display_name(&row.object)
            || row
                .bounds
                .min
                .into_iter()
                .zip(row.bounds.max)
                .any(|(a, b)| !a.is_finite() || !b.is_finite() || a > b)
            || row.materials.iter().flatten().any(|s| !display_name(s))
            || ids.insert(row.component_id.as_str(), row.source).is_some()
        {
            return Err("Malformed or ambiguous saved component inventory.".into());
        }
    }
    Ok(ids)
}

fn check_membership<'a>(
    manifest: &'a PartitionReceipt,
    run: &'a GroupRun,
    inventory: &Inventory,
    ids: &BTreeMap<&str, Part>,
) -> R<BTreeMap<&'a str, &'a Group>> {
    if manifest.format != 1
        || manifest.autoexec != "disabled"
        || !manifest
            .blender_version
            .split_whitespace()
            .next()
            .is_some_and(ok_version)
        || !manifest.source_hashes.matches(&inventory.sources)
        || manifest.inventory_hash != inventory.report.sha256
        || manifest.baseline_hash != run.baseline.sha256
        || manifest
            .overview_hashes
            .iter()
            .ne(run.overview.iter().map(|a| &a.sha256))
        || manifest.groups.len() != run.groups.len()
    {
        return Err("Component partition does not match the active inventory.".into());
    }
    let group_map: BTreeMap<_, _> = run.groups.iter().map(|g| (g.id.as_str(), g)).collect();
    let mut membership = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for g in &manifest.groups {
        let entry = *group_map.get(g.id.as_str()).ok_or("Unknown saved group.")?;
        if !seen.insert(g.id.as_str())
            || g.name != entry.name
            || g.source != entry.source
            || g.component_ids.len() != entry.components
            || g.model_hash != entry.model.sha256
            || g.front_hash != entry.front.sha256
            || g.back_hash != entry.back.sha256
            || !valid_digest(&g.surface_signature)
            || !g.preservation.world_surface_preserved
        {
            return Err("Saved component group does not match its partition.".into());
        }
        for id in &g.component_ids {
            if ids.get(id.as_str()) != Some(&g.source)
                || membership.insert(id.as_str(), entry).is_some()
            {
                return Err(
                    "Saved group assignments are duplicated, unknown or from a different source."
                        .into(),
                );
            }
        }
    }
    if membership.len() != ids.len() {
        return Err("Saved groups do not cover the active component inventory.".into());
    }
    Ok(membership)
}

fn receipt<T: serde::de::DeserializeOwned>(
    scope: &RigMcpScope<'_>,
    artifact: &Artifact,
    maximum: u64,
    label: &str,
) -> R<(T, fs::Metadata)> {
    if artifact.bytes > maximum {
        return Err(format!("Saved {label} is oversized."));
    }
    let mut bytes = Vec::new();
    let stamp = scope.verify(artifact, &mut bytes, label)?;
    // Deserialize only the compact columns, skipping indices and matrices.
    let parsed = serde_json::from_slice(&bytes).map_err(|_| format!("Malformed saved {label}."))?;
    Ok((parsed, stamp))
}

/// Validate the same inventory and partition receipts for other scoped tools.
pub(super) fn verify_partition_receipts<'a>(
    scope: &RigMcpScope<'_>,
    route: &'a Route,
    run: &'a GroupRun,
) -> R<[(&'a Artifact, fs::Metadata); 2]> {
    let inventory = &route.groups.inventory[run.inventory];
    let (raw, inv_stamp) =
        receipt::<InventoryReceipt>(scope, &inventory.report, MAX_REPORT, "component inventory")?;
    let ids = check_components(&raw, inventory)?;
    let (manifest, manifest_stamp) =
        receipt::<PartitionReceipt>(scope, &run.manifest, MAX_REPORT, "component partition")?;
    check_membership(&manifest, run, inventory, &ids)?;
    Ok([
        (&inventory.report, inv_stamp),
        (&run.manifest, manifest_stamp),
    ])
}

pub(crate) fn list_components(root: &Path, project: &str, request: ComponentList) -> R<Value> {
    if request.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let query = request.query.as_deref().unwrap_or_default();
    if query.chars().count() > 160 || query.chars().any(char::is_control) {
        return Err("Use a component query of at most 160 characters.".into());
    }
    let query = query.to_lowercase();
    if request.group.as_deref().is_some_and(|key| !group_id(key)) {
        return Err("Use an exact group key.".into());
    }
    let offset = request.offset.unwrap_or(0);
    let limit = request.limit.unwrap_or(50);
    if offset > 10_000 || !(1..=100).contains(&limit) {
        return Err("Component offset must be 0–10000 and limit 1–100.".into());
    }
    let scope = RigMcpScope::new(root, project, &request.id, request.expected_revision)?;
    let (references, route) = scope.load()?;
    let mut stamps = Vec::new();
    let mut sources = Vec::new();
    for part in [Part::Head, Part::Body] {
        let slot = Slot::Mesh(part, true);
        let current = route.get(slot);
        if let Some(a) = current {
            stamps.push((a, scope.verify(a, io::sink(), "segmented source GLB")?));
        }
        sources.push(json!({"source":part,"slot":slot.key(),
            "sha256":current.map(|a| &a.sha256),"byteVerification":current.map(|_| "sha256Matched")}));
    }

    let mut components = Vec::new();
    let mut groups = Vec::new();
    let mut total = 0;
    let mut inventory_sha = None;
    let mut partition_sha = None;
    if let Some(index) = route.groups.inventory_current {
        let inventory = &route.groups.inventory[index];
        let (raw, stamp) = receipt::<InventoryReceipt>(
            &scope,
            &inventory.report,
            MAX_REPORT,
            "component inventory",
        )?;
        stamps.push((&inventory.report, stamp));
        inventory_sha = Some(&inventory.report.sha256);
        let ids = check_components(&raw, inventory)?;
        let run = route.group_run();
        let manifest = if let Some(run) = run {
            let (raw, stamp) = receipt::<PartitionReceipt>(
                &scope,
                &run.manifest,
                MAX_REPORT,
                "component partition",
            )?;
            stamps.push((&run.manifest, stamp));
            partition_sha = Some(&run.manifest.sha256);
            groups.extend(run.groups.iter().map(|g| {
                json!({
                    "key":g.id,"name":g.name,"source":g.source,"componentCount":g.components
                })
            }));
            Some(raw)
        } else {
            None
        };
        let membership = match (run, manifest.as_ref()) {
            (Some(run), Some(manifest)) => check_membership(manifest, run, inventory, &ids)?,
            _ => BTreeMap::new(),
        };
        for row in &raw.inventory {
            let group = membership.get(row.component_id.as_str()).copied();
            if request.source.is_some_and(|p| p != row.source)
                || request
                    .group
                    .as_ref()
                    .is_some_and(|key| group.is_none_or(|g| g.id != *key))
                || !query.is_empty()
                    && !row.component_id.contains(&query)
                    && !row.object.to_lowercase().contains(&query)
                    && group.is_none_or(|g| !g.name.to_lowercase().contains(&query))
            {
                continue;
            }
            if total >= offset && components.len() < limit {
                components.push(json!({"componentId":row.component_id,"source":row.source,
                    "object":row.object,"vertexCount":row.vertex_count,"faceCount":row.face_count,
                    "bounds":row.bounds,"materials":row.materials.iter().take(32).collect::<Vec<_>>(),
                    "materialCount":row.materials.len(),"group":group.map(|g| &g.id),
                    "groupName":group.map(|g| &g.name)}));
            }
            total += 1;
        }
    }
    scope.recheck(&references, &route, &stamps)?;
    let next = (offset + components.len() < total).then_some(offset + components.len());
    Ok(
        json!({"projectId":project,"characterId":request.id,"workflowRevision":route.revision,
        "currentStepKey":STEPS.get(route.completed).map(|s| s.0),
        "inventorySha256":inventory_sha,"partitionSha256":partition_sha,"total":total,"offset":offset,
        "limit":limit,"nextOffset":next,"components":components,"groups":groups,"sources":sources}),
    )
}
