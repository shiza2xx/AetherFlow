//! Live Assembly inputs are a projection of the accepted catalog, never a
//! second placement list or a loose file picker.
use super::{
    super::assembly::{Inputs, Master, Source},
    image_roles::{self as roles, foliage, readiness, shared_sheet},
    *,
};
use crate::production::{
    AssemblyCounts, AssemblyPlacement, AssemblyTransform, assembly_placed_budget,
    assembly_source_profile,
};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::asset_studio_jobs) fn has_foliage(draft: &Draft) -> bool {
    retained_items(draft).iter().any(|item| item.route == Route::Foliage)
}

pub(in crate::asset_studio_jobs) fn resolve(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
) -> R<Inputs> {
    // This resolver is read-only. An Assembly correction is a separate
    // proposal: verify the accepted plan and its existing files without
    // applying proposed transforms or disturbing other stage gates.
    if placement::pending_id(draft).is_some() {
        let mut base = draft.clone();
        base.catalog = None;
        return resolve_accepted(root, project, book, &base);
    }
    resolve_accepted(root, project, book, draft)
}

fn resolve_accepted(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
) -> R<Inputs> {
    let mut result = Inputs::default();
    for entry in retained_items(draft) {
        let id = entry
            .id
            .ok_or("The accepted catalog master has no exact identity.")?;
        result.masters.push(Master {
            id,
            name: entry.name.clone(),
            route: serde_json::to_value(entry.route)
                .map_err(|_| "Cannot read the accepted master route.")?
                .as_str().unwrap_or_default().into(),
            issues: Vec::new(),
        });
    }
    result.masters.sort_by_key(|m| m.id);
    let ids: BTreeSet<_> = result.masters.iter().map(|m| m.id).collect();
    for entry in accepted(draft).into_iter().flat_map(|p| &p.instances) {
        let id = entry.id.ok_or("A saved placement has no exact identity.")?;
        let tr = &entry.transform;
        result.placements.push(AssemblyPlacement {
            id,
            master_item_id: entry.master_item_id,
            transform: AssemblyTransform::new(tr.position, tr.rotation, tr.scale),
        });
        if !ids.contains(&entry.master_item_id) {
            result.issues.push(format!(
                "Placement {id} no longer belongs to a retained master. Review Composition."
            ));
        }
    }
    result.placements.sort_by_key(|p| p.id);
    if draft.mode == Mode::Composite && result.placements.is_empty() {
        result.issues.push(
            "Accept a placement plan in Composition before building a Composite scene.".into(),
        );
    }
    if !draft.stage.shows_geometry_results() {
        result
            .issues
            .push("Finish Images and Geometry before opening Assembly.".into());
        return Ok(result);
    }
    if !accepted_current(draft) || draft.catalog.is_some() || result.masters.is_empty() {
        result
            .issues
            .push("Review and accept a nonempty current catalog in Composition.".into());
        return Ok(result);
    }
    if draft.mode == Mode::Composite && result.placements.is_empty() {
        // A normally saved Composite cannot enter Images without placements.
        // An older/incomplete draft must still show the actual catalog roster.
        return Ok(result);
    }
    if draft.mode == Mode::Composite && result.placements.iter().any(|p| !p.valid()) {
        result.issues.push("One or more saved placements cannot be represented by Blender. Check their transforms in Composition.".into());
    }
    let views = match readiness::read_required_views(root, project, draft) {
        Ok(v) => v
            .into_iter()
            .map(|m| (m.item_id, m.roles))
            .collect::<BTreeMap<_, _>>(),
        Err(_) => {
            result.issues.push("The current source image, accepted catalog or reference plan could not be verified. Check Source and Composition.".into());
            return Ok(result);
        }
    };
    let sheet = shared_sheet::require_assembly_sheet(root, project, draft).is_ok();
    let shared_ids: Vec<_> = retained_items(draft)
        .iter()
        .filter(|i| i.route == Route::SharedProp)
        .filter_map(|i| i.id)
        .collect();
    let mut shared = if sheet && !shared_ids.is_empty() {
        shared_sheet::assembly_materials(root, project, book, draft, &shared_ids)
            .unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let module_bindings =
        roles::photo_export::current_module_lineages(root, project, draft).unwrap_or_default();
    let mut counts = BTreeMap::<Uuid, AssemblyCounts>::new();
    for master in &mut result.masters {
        let Some(required) = views.get(&master.id) else {
            master
                .issues
                .push("The current image requirements could not be verified.".into());
            continue;
        };
        for role in required {
            let state = role.state;
            let reason = match state.pending {
                readiness::Pending::Review => Some("review the pending view"),
                readiness::Pending::Unverified => Some("the pending view is missing or damaged"),
                readiness::Pending::None if !state.ready() => Some(if state.waiting_for_color {
                    "first accept the matching color view"
                } else {
                    match state.accepted {
                        readiness::Accepted::Current => "resolve the incomplete view",
                        readiness::Accepted::Missing => "add and accept the required view",
                        readiness::Accepted::Earlier => "accept a view for the current inputs",
                        readiness::Accepted::Unverified => {
                            "the accepted view is missing or damaged"
                        }
                    }
                }),
                _ => None,
            };
            if let Some(reason) = reason {
                master
                    .issues
                    .push(format!("Images / {}: {reason}.", role.role));
            }
        }
        let item = retained_items(draft)
            .iter()
            .find(|i| i.id == Some(master.id))
            .ok_or("The checked master is not in the exact catalog.")?;
        let choice: R<Source> = match item.route {
            Route::Foliage => foliage::assembly_source(root, project, draft, master.id),
            Route::Module => module_bindings
                .get(&master.id)
                .ok_or_else(|| "Accept the current module references in Images.".to_owned())
                .and_then(|lineage| {
                    draft
                        .module_returns
                        .assembly_source(root, &draft.id, master.id, lineage)
                }),
            Route::SharedProp if !sheet => {
                Err("Review the exact current shared-prop sheet in Geometry.".into())
            }
            Route::SharedProp => shared.remove(&master.id).unwrap_or_else(|| {
                Err("Check the verified shared Geometry and original color inputs.".into())
            }),
        };
        match choice {
            Ok(source) if master.issues.is_empty() => {
                match assembly_source_profile(root, &source.relative, source.bytes) {
                    Ok(size) => {
                        counts.insert(master.id, size);
                    }
                    Err(why) => {
                        master.issues.push(why);
                        continue;
                    }
                }
                if item.route == Route::Module {
                    result.warnings.push(format!(
                        "{}: inspect the module's materials in the assembled scene.",
                        master.name
                    ));
                }
                result.sources.insert(master.id, source);
            }
            Ok(_) => (),
            Err(why) => master.issues.push(why),
        }
    }
    if draft.mode == Mode::Composite {
        let needed: BTreeSet<_> = result.placements.iter().map(|p| p.master_item_id).collect();
        let sizes = needed
            .iter()
            .filter_map(|id| result.sources.get(id))
            .map(|s| s.bytes);
        if !crate::production::assembly_input_budget(needed.len(), result.placements.len(), sizes) {
            result.issues.push("The placed scene exceeds the native Assembly limits. Use fewer or smaller placed masters.".into());
        }
        if !assembly_placed_budget(
            result
                .placements
                .iter()
                .filter_map(|p| counts.get(&p.master_item_id).copied()),
        ) {
            result.issues.push("The placed scene exceeds the native GLB mesh or triangle budget. Use fewer or smaller instances.".into());
        }
    }
    Ok(result)
}
