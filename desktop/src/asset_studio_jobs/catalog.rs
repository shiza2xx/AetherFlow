//! The Electron catalog submission boundary: save a proposal, never accept.
pub(super) mod assembly;
pub(crate) mod image_roles;
pub(crate) mod module_unique;
pub(crate) mod placement;
use super::*;
use uuid::Uuid;

const MAX_ITEMS: usize = 1000;
const MAX_INSTANCES: usize = 10000;
const MAX_SAFE_INT: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Route {
    Module,
    SharedProp,
    Foliage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ViewType {
    Wall,
    Window,
    Roof,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum View {
    Front,
    Back,
    Side,
    Top,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Confidence {
    SourceSupported,
    Inferred,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Item {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Uuid>,
    name: String,
    route: Route,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dimensions: Option<[f64; 3]>,
    #[serde(default)]
    views: Vec<View>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_view"
    )]
    view_type: Option<Option<ViewType>>,
    #[serde(default)]
    depth_enabled: bool,
}

fn present_view<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<ViewType>>, D::Error> {
    Option::<ViewType>::deserialize(d).map(Some)
}

impl Item {
    fn resolved_views(&self) -> R<Vec<View>> {
        use View::*;
        let foliage = [Front, Back, Side, Top];
        let standard = [Front, Side];
        let allowed: &[View] = if self.route == Route::Foliage {
            &foliage
        } else {
            &standard
        };
        let unique: HashSet<_> = self.views.iter().copied().collect();
        if self.views.len() > allowed.len()
            || unique.len() != self.views.len()
            || self.views.iter().any(|v| !allowed.contains(v))
            || (self.route == Route::Foliage && !self.views.is_empty() && self.views.len() != 4)
        {
            return Err("Invalid or duplicate catalog view roles.".into());
        }
        Ok(match self.route {
            Route::Foliage => foliage.to_vec(),
            Route::Module
                if matches!(
                    self.view_type.flatten(),
                    Some(ViewType::Wall | ViewType::Window)
                ) =>
            {
                standard.to_vec()
            }
            _ if self.views.is_empty() => vec![Front],
            _ => self.views.clone(),
        })
    }

    fn validate_fields(&self) -> R<()> {
        if !valid_text(&self.name, 240, false)
            || self.dimensions.is_some_and(|s| !positive(&s))
            || (self.view_type.flatten().is_some() && self.route != Route::Module)
            || (self.depth_enabled && self.route == Route::Foliage)
        {
            return Err(
                "Invalid catalog item name, dimensions, view type or depth setting.".into(),
            );
        }
        Ok(())
    }
}

fn positive(v: &[f64; 3]) -> bool {
    v.iter().all(|n| n.is_finite() && *n > 0.0)
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Transform {
    position: [f64; 3],
    rotation: [f64; 3],
    scale: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Instance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Uuid>,
    master_item_id: Uuid,
    transform: Transform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placement_confidence: Option<Confidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placement_evidence: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    items: Vec<Item>,
    instances: Vec<Instance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assumptions: Option<Vec<String>>,
}

impl Proposal {
    fn ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.items
            .iter()
            .filter_map(|row| row.id)
            .chain(self.instances.iter().filter_map(|row| row.id))
    }

    fn validate(&self, retained: &[Item]) -> R<()> {
        if self.items.len() > MAX_ITEMS || self.instances.len() > MAX_INSTANCES {
            return Err("The catalog proposal exceeds its item or instance limit.".into());
        }
        let mut ids = HashSet::new();
        for row in &self.items {
            row.validate_fields()?;
            if row.views != row.resolved_views()? {
                return Err("Unnormalized catalog views.".into());
            }
            if !row.id.is_some_and(|id| ids.insert(id)) {
                return Err("Missing or duplicate catalog item ID.".into());
            }
        }
        let mut masters = ids.clone();
        masters.extend(retained.iter().filter_map(|row| row.id));
        for row in &self.instances {
            if !row
                .id
                .is_some_and(|id| !masters.contains(&id) && ids.insert(id))
            {
                return Err("Missing or duplicate catalog instance ID.".into());
            }
            if !masters.contains(&row.master_item_id) {
                return Err("A placement must reference an item in this proposal.".into());
            }
            if !row
                .transform
                .position
                .iter()
                .chain(&row.transform.rotation)
                .all(|n| n.is_finite())
                || !positive(&row.transform.scale)
                || (row.placement_confidence.is_some() && row.placement_evidence.is_none())
                || row
                    .placement_evidence
                    .as_ref()
                    .is_some_and(|s| !valid_text(s, 1000, true))
            {
                return Err("Invalid placement transform or missing placement evidence.".into());
            }
        }
        if self
            .assumptions
            .as_ref()
            .is_some_and(|rows| rows.iter().any(|s| !valid_text(s, 1000, true)))
        {
            return Err("Invalid catalog assumption.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending {
    pub(super) proposal: Proposal,
    basis: String,
    sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placement: Option<placement::Scope>,
}

impl Pending {
    fn valid(&self, retained: &[Item]) -> bool {
        self.sequence > 0
            && crate::characters::valid_digest(&self.basis)
            && self.proposal.validate(retained).is_ok()
    }
    pub(super) fn current(&self, draft: &Draft) -> bool {
        self.basis == basis(draft)
            && match &self.placement {
                Some(scope) => placement::base_matches(draft, scope),
                None => draft.stage == Stage::Composition,
            }
    }
}

fn basis(draft: &Draft) -> String {
    let mut basis = draft.clone();
    // Pre-Images catalogs were bound to Stage::Composition. Keep the same
    // canonical basis when navigating between the two read/production stages.
    basis.stage = Stage::Composition;
    basis.lifecycle_generation = 0;
    basis.catalog = None;
    basis.accepted_catalog = None;
    basis.catalog_review_sequence = None;
    basis.depth_enabled = None;
    basis.manual_color_prompts = Default::default();
    basis.manual_depth_prompts = Default::default();
    basis.color_candidates = Default::default();
    basis.depth_candidates = Default::default();
    basis.shared_sheets = Default::default();
    // A whole-sheet return is an output, not input to the accepted catalog.
    // Keep concurrency revisioning on the full draft, including this history.
    basis.shared_sources = Default::default();
    basis.shared_geometry_returns = Default::default();
    basis.shared_material_returns = Default::default();
    basis.module_returns = Default::default();
    basis.unique_module_copies = Default::default();
    basis.foliage_cards = Default::default();
    basis.scenes = Default::default();
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&basis).expect("serializable draft basis"))
    )
}

fn accepted(draft: &Draft) -> Option<&Proposal> {
    draft.accepted_catalog.as_ref().map(|p| &p.proposal)
}
fn retained_items(draft: &Draft) -> &[Item] {
    accepted(draft)
        .map(|p| p.items.as_slice())
        .unwrap_or_default()
}

pub(super) fn archive_master_count(draft: &Draft) -> usize {
    retained_items(draft).len()
}

fn item_depth(draft: &Draft, item: &Item) -> bool {
    item.route != Route::Foliage && draft.depth_enabled.unwrap_or(item.depth_enabled)
}

pub(super) fn accepted_items(draft: &Draft) -> Value {
    let rows = retained_items(draft)
        .iter()
        .cloned()
        .map(|mut row| {
            row.depth_enabled = item_depth(draft, &row);
            row
        })
        .collect::<Vec<_>>();
    json!(rows)
}
pub(super) fn accepted_instances(draft: &Draft) -> Value {
    json!(
        accepted(draft)
            .map(|p| p.instances.as_slice())
            .unwrap_or_default()
    )
}
pub(super) fn accepted_assumptions(draft: &Draft) -> Value {
    json!(
        accepted(draft)
            .and_then(|p| p.assumptions.as_deref())
            .unwrap_or_default()
    )
}
pub(super) fn accepted_current(draft: &Draft) -> bool {
    draft.stage != Stage::Source
        && draft
            .accepted_catalog
            .as_ref()
            .is_some_and(|p| p.basis == basis(draft))
}

pub(crate) fn require_images_catalog(draft: &Draft) -> R<()> {
    if draft.catalog.is_some() {
        return Err("Review the pending proposal before continuing to Images.".into());
    }
    let proposal = accepted(draft).ok_or("Accept the catalog before continuing to Images.")?;
    if !accepted_current(draft) {
        return Err(
            "The accepted catalog is out of date. Review a proposal for the current inputs.".into(),
        );
    }
    if proposal.items.is_empty() {
        return Err("The accepted catalog has no masters.".into());
    }
    if draft.mode == Mode::Composite && proposal.instances.is_empty() {
        return Err("Accept a non-empty placement plan before continuing to Images.".into());
    }
    Ok(())
}

pub(super) fn valid(draft: &Draft) -> bool {
    draft
        .accepted_catalog
        .as_ref()
        .is_none_or(|p| p.placement.is_none() && p.valid(&[]))
        && draft
            .catalog
            .as_ref()
            .is_none_or(|p| p.valid(retained_items(draft)) && placement::valid(draft, p))
        && draft.catalog_review_sequence.is_none_or(|s| s > 0)
        && draft.unique_module_copies.valid(draft)
}

pub(crate) struct ReviewText {
    pub pending: bool,
    pub current: bool,
    pub unplaced_composite: bool,
    pub details: String,
}

pub(crate) fn review_text(draft: &Draft) -> Option<ReviewText> {
    use std::{collections::HashMap, fmt::Write as _};
    let (state, pending) = draft
        .catalog
        .as_ref()
        .map(|p| (p, true))
        .or_else(|| draft.accepted_catalog.as_ref().map(|p| (p, false)))?;
    let proposal = &state.proposal;
    let mut details = String::new();
    let mut names: HashMap<_, _> = retained_items(draft)
        .iter()
        .filter_map(|row| row.id.map(|id| (id, row.name.as_str())))
        .collect();
    names.extend(
        proposal
            .items
            .iter()
            .filter_map(|row| row.id.map(|id| (id, row.name.as_str()))),
    );
    let _ = writeln!(details, "Masters ({})", proposal.items.len());
    for row in &proposal.items {
        let class = match row.route {
            Route::Module => "module",
            Route::SharedProp => "shared prop",
            Route::Foliage => "foliage",
        };
        let class = match row.view_type.flatten() {
            Some(ViewType::Wall) => "wall",
            Some(ViewType::Window) => "window",
            Some(ViewType::Roof) => "roof",
            _ => class,
        };
        let views = row
            .views
            .iter()
            .map(|v| match v {
                View::Front => "front",
                View::Back => "back",
                View::Side => "side",
                View::Top => "top",
            })
            .collect::<Vec<_>>()
            .join(", ");
        let dims = row
            .dimensions
            .map(|[w, h, d]| format!("{w} × {h} × {d}"))
            .unwrap_or_else(|| "not specified".into());
        let depth = if item_depth(draft, row) {
            " · depth enabled"
        } else {
            ""
        };
        let _ = writeln!(
            details,
            "{} · {class} · {views} · W × H × D: {dims}{depth}",
            row.name
        );
    }
    if pending {
        let touched: HashSet<_> = proposal.items.iter().filter_map(|row| row.id).collect();
        let retained: Vec<_> = retained_items(draft)
            .iter()
            .filter(|row| row.id.is_some_and(|id| !touched.contains(&id)))
            .map(|row| row.name.as_str())
            .collect();
        if !retained.is_empty() {
            let _ = writeln!(
                details,
                "Accepted masters kept unchanged: {}",
                retained.join(", ")
            );
        }
    }
    let _ = writeln!(details, "\nPlacements ({})", proposal.instances.len());
    for (n, row) in proposal.instances.iter().enumerate() {
        let label = names
            .get(&row.master_item_id)
            .copied()
            .unwrap_or("Unknown master");
        let Transform {
            position,
            rotation,
            scale,
        } = row.transform;
        let confidence = match row.placement_confidence {
            Some(Confidence::SourceSupported) => "source-supported",
            Some(Confidence::Inferred) => "inferred",
            Some(Confidence::Uncertain) => "uncertain",
            None => "not specified",
        };
        let _ = writeln!(
            details,
            "{}. {label} · {confidence} · XYZ {position:?} · rotation {rotation:?} rad · scale {scale:?}",
            n + 1
        );
        if let Some(evidence) = &row.placement_evidence {
            let _ = writeln!(details, "   {evidence}");
        }
    }
    if let Some(assumptions) = &proposal.assumptions {
        if !assumptions.is_empty() {
            let _ = writeln!(details, "\nAssumptions");
            for assumption in assumptions {
                let _ = writeln!(details, "• {assumption}");
            }
        }
    }
    Some(ReviewText {
        pending,
        current: if pending {
            state.current(draft)
        } else {
            accepted_current(draft)
        },
        unplaced_composite: draft.mode == Mode::Composite && proposal.instances.is_empty(),
        details,
    })
}

/// Human review is deliberately not exposed by the MCP registry.
#[derive(Clone, Copy)]
pub(crate) enum Decision {
    Accept,
    Reject,
}

pub(crate) fn review(root: &Path, project: &str, expected: &Draft, decision: Decision) -> R<Draft> {
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let foreign = foreign_ids(&book, &expected.id);
    let draft = book
        .drafts
        .iter_mut()
        .find(|row| *row == expected)
        .ok_or("The catalog changed after it was shown. Reopen this job before reviewing.")?;
    if draft.stage != Stage::Composition {
        return Err("Open the Composition stage.".into());
    }
    let pending = draft
        .catalog
        .as_ref()
        .ok_or("There is no pending catalog proposal.")?;
    if matches!(decision, Decision::Accept) {
        if !pending.current(draft) {
            return Err(
                "The proposal no longer matches the saved inputs. Request changes first.".into(),
            );
        }
        draft.verify_composition_inputs(root)?;
        let mut proposal = pending.proposal.clone();
        let touched: HashSet<_> = proposal.items.iter().filter_map(|i| i.id).collect();
        // Electron updates proposed masters in order and keeps untouched masters afterwards.
        proposal.items.extend(
            retained_items(draft)
                .iter()
                .filter(|item| item.id.is_some_and(|id| !touched.contains(&id)))
                .cloned(),
        );
        if proposal.assumptions.is_none() {
            proposal.assumptions = accepted(draft).and_then(|p| p.assumptions.clone());
        }
        proposal.validate(&[])?;
        if proposal.ids().any(|id| foreign.contains(&id)) {
            return Err("A catalog ID belongs to another job in this project.".into());
        }
        draft.accepted_catalog = Some(Pending {
            proposal,
            basis: pending.basis.clone(),
            sequence: pending.sequence,
            placement: None,
        });
    }
    draft.catalog_review_sequence = Some(pending.sequence);
    draft.catalog = None;
    let saved = draft.clone();
    check_project(root, project)?;
    book.save(root)?;
    Ok(saved)
}

fn foreign_ids(book: &Book, id: &str) -> HashSet<Uuid> {
    book.owned_drafts()
        .filter(|row| row.id != id)
        .flat_map(retained_ids)
        .collect()
}

fn retained_ids(draft: &Draft) -> impl Iterator<Item = Uuid> + '_ {
    draft
        .catalog
        .iter()
        .chain(draft.accepted_catalog.iter())
        .flat_map(|p| p.proposal.ids())
        .chain(draft.unique_module_copies.reserved_ids())
}

pub(super) fn disjoint_owned_ids(owned: &[&Draft]) -> bool {
    let mut ids = std::collections::HashMap::new();
    owned.iter().all(|draft| {
        retained_ids(draft).all(|id| {
            ids.insert(id, draft.id.as_str())
                .is_none_or(|first| first == draft.id)
        })
    })
}

/// JSON-safe compare tokens of the exact draft, scoped by project and entity.
pub(super) fn revision(draft: &Draft, project: &str, domain: &[u8]) -> u64 {
    let mut sha = Sha256::new();
    sha.update(project.as_bytes());
    sha.update(b"\0");
    sha.update(domain);
    sha.update(b"\0");
    sha.update(serde_json::to_vec(draft).expect("serializable validated draft"));
    u64::from_be_bytes(sha.finalize()[..8].try_into().unwrap()) & MAX_SAFE_INT
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Submit {
    project_id: String,
    id: String,
    expected_revision: u64,
    #[serde(default)]
    expected_job_revision: Option<u64>,
    items: Vec<Item>,
    #[serde(default)]
    instances: Option<Vec<Instance>>,
    #[serde(default, deserialize_with = "present_assumptions")]
    assumptions: Option<Option<Vec<String>>>,
}

fn present_assumptions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<Vec<String>>>, D::Error> {
    // Composition historically treats omitted and null alike. The closed
    // Assembly request must not include this member at all.
    Option::<Vec<String>>::deserialize(d).map(Some)
}

pub(crate) fn submit(root: &Path, project: &str, input: Submit) -> R<Value> {
    if input.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_id(&input.id) {
        return Err("Invalid Asset Studio job ID.".into());
    }
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let other_ids = foreign_ids(&book, &input.id);
    let index = book
        .drafts
        .iter()
        .position(|row| row.id == input.id)
        .ok_or("Asset Studio draft not found.")?;
    if book.drafts[index].stage == Stage::Assembly {
        return placement::submit_locked(root, project, &book, index, input, &other_ids);
    }
    let draft = &mut book.drafts[index];
    if draft.stage != Stage::Composition {
        return Err("Continue to Composition before submitting a catalog proposal.".into());
    }
    if input.expected_revision != revision(draft, project, b"workflow")
        || input
            .expected_job_revision
            .is_some_and(|rev| rev != revision(draft, project, b"job"))
    {
        return Err("The catalog revision is stale. Read asset_job_get and retry.".into());
    }
    draft.verify_composition_inputs(root)?;
    let mut items = input.items;
    for row in &mut items {
        // Check the supplied roles before resolving inherited/default views.
        row.resolved_views()?;
        if let Some(previous) = retained_items(draft)
            .iter()
            .find(|other| row.id.is_some() && other.id == row.id && other.route == row.route)
        {
            if row.view_type.is_none() {
                row.view_type = previous.view_type;
            }
            if row.views.is_empty() {
                row.views = previous.views.clone();
            }
        }
        if row.view_type == Some(None) {
            row.view_type = None;
        }
        row.name = row.name.trim().to_owned();
        row.views = row.resolved_views()?;
        row.id.get_or_insert_with(Uuid::new_v4);
    }
    let mut instances = input.instances.unwrap_or_else(|| {
        accepted(draft)
            .map(|p| p.instances.clone())
            .unwrap_or_default()
    });
    for row in &mut instances {
        row.id.get_or_insert_with(Uuid::new_v4);
        row.placement_evidence = row.placement_evidence.take().map(|s| s.trim().to_owned());
    }
    let assumptions = input
        .assumptions
        .flatten()
        .map(|rows| rows.into_iter().map(|s| s.trim().to_owned()).collect())
        .or_else(|| {
            draft
                .catalog
                .as_ref()
                .filter(|p| p.current(draft))
                .and_then(|p| p.proposal.assumptions.clone())
                .or_else(|| accepted(draft).and_then(|p| p.assumptions.clone()))
        });
    let proposal = Proposal {
        items,
        instances,
        assumptions,
    };
    proposal.validate(retained_items(draft))?;
    if proposal.ids().any(|id| other_ids.contains(&id)) {
        return Err("A catalog ID belongs to another job in this project.".into());
    }
    let sequence = draft
        .catalog
        .as_ref()
        .map_or(draft.catalog_review_sequence.unwrap_or_default(), |p| {
            p.sequence
        })
        .checked_add(1)
        .ok_or("The catalog proposal sequence is exhausted.")?;
    draft.catalog = Some(Pending {
        proposal,
        basis: basis(draft),
        sequence,
        placement: None,
    });
    let result = draft.detail(project);
    check_project(root, project)?;
    book.save(root)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_preserves_pending_data_but_not_project_scoped_revision_tokens() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Source Catalog").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let path = temp.path().join("source.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([6, 8, 25, 255]))
            .save(&path)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Gate".into(),
            "One wall".into(),
            Mode::Composite,
            ImageMode::Manual,
            &path,
        )
        .unwrap();
        let draft = set_stage(root, pid, &draft, Stage::Composition).unwrap();
        let command = |project: &str, state: &Value| {
            serde_json::from_value(json!({
                "projectId":project,"id":draft.id,
                "expectedRevision":state["workflow"]["revision"],
                "expectedJobRevision":state["job"]["revision"],
                "items":[{"name":"Wall","route":"module","viewType":"wall"}]
            }))
            .unwrap()
        };
        let saved = submit(root, pid, command(pid, &draft.detail(pid))).unwrap();
        let backup = library.backup(&project, None).unwrap();
        let restored = library.restore(&backup).unwrap();
        let view = get(&restored.root, &restored.info.id, &draft.id).unwrap();
        assert_eq!(
            view["workflow"]["catalogProposal"],
            saved["workflow"]["catalogProposal"]
        );
        assert_eq!(view["workflow"]["catalogProposalCurrent"], true);
        assert!(
            submit(
                &restored.root,
                &restored.info.id,
                command(&restored.info.id, &saved)
            )
            .unwrap_err()
            .contains("stale")
        );
        assert_eq!(get(root, pid, &draft.id).unwrap(), saved);
        assert!(
            composition::prepare(root, pid, &open_drafts(root, pid).unwrap()[0])
                .unwrap_err()
                .contains("pending review")
        );
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn exact_human_review_keeps_retained_masters_and_never_uses_stale_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Catalog Review").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let source = temp.path().join("source.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([6, 8, 25, 255]))
            .save(&source)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Gate".into(),
            "Wall and window".into(),
            Mode::Composite,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let mut current = set_stage(root, pid, &draft, Stage::Composition).unwrap();
        let read = || open_drafts(root, pid).unwrap().remove(0);
        let put = |draft: &Draft, fields: Value| {
            let mut fields = fields.as_object().unwrap().clone();
            fields.insert("projectId".into(), json!(pid));
            fields.insert("id".into(), json!(draft.id));
            fields.insert(
                "expectedRevision".into(),
                json!(revision(draft, pid, b"workflow")),
            );
            submit(
                root,
                pid,
                serde_json::from_value(Value::Object(fields)).unwrap(),
            )
            .unwrap();
            read()
        };
        let wall = Uuid::new_v4();
        let window = Uuid::new_v4();
        let wall_row = json!({"id":wall,"name":"Wall","route":"module","viewType":"wall"});
        let window_row = json!({"id":window,"name":"Window","route":"module","viewType":"window"});
        current = put(
            &current,
            json!({"items":[wall_row,window_row],"instances":[
            {"masterItemId":wall,"transform":{"position":[1,2,3],"rotation":[0,0,0],"scale":[1,1,1]}}
        ],"assumptions":["Original assumption"]}),
        );
        let stale_display = current.clone();
        current = put(
            &current,
            json!({"items":[wall_row,window_row],"instances":[
                {"masterItemId":wall,"transform":{"position":[4,5,6],"rotation":[0,0,0],"scale":[1,1,1]}}
            ]}),
        );
        assert!(
            review(root, pid, &stale_display, Decision::Accept)
                .unwrap_err()
                .contains("changed")
        );
        assert!(
            review(root, pid, &stale_display, Decision::Reject)
                .unwrap_err()
                .contains("changed")
        );
        let original = root.join(&current.source.as_ref().unwrap().members(&current.id)[0].0);
        let original_bytes = fs::read(&original).unwrap();
        fs::write(&original, b"tampered").unwrap();
        assert!(review(root, pid, &current, Decision::Accept).is_err());
        assert_eq!(read(), current);
        fs::write(&original, original_bytes).unwrap();
        current = review(root, pid, &current, Decision::Accept).unwrap();
        assert_eq!(current.stage, Stage::Composition);
        let accepted = current.detail(pid);
        assert!(accepted["workflow"]["catalogProposal"].is_null());
        assert_eq!(
            accepted["workflow"]["instances"][0]["transform"]["position"],
            json!([4.0, 5.0, 6.0])
        );
        assert_eq!(accepted["job"]["catalogStatus"], "accepted");
        assert!(!accepted["startsGeneration"].as_bool().unwrap());
        assert_eq!(
            accepted["workflow"]["catalogAssumptions"],
            json!(["Original assumption"])
        );
        let next = put(
            &current,
            json!({"items":[{"id":window,"name":"Revised window","route":"module"}]}),
        );
        assert_eq!(
            next.detail(pid)["workflow"]["items"],
            accepted["workflow"]["items"]
        );
        assert_eq!(
            next.detail(pid)["workflow"]["catalogProposal"]["items"][0]["viewType"],
            "window"
        );
        assert_eq!(
            next.detail(pid)["workflow"]["catalogProposal"]["instances"],
            accepted["workflow"]["instances"]
        );
        assert!(
            review_text(&next)
                .unwrap()
                .details
                .contains("Accepted masters kept unchanged: Wall")
        );
        current = review(root, pid, &next, Decision::Reject).unwrap();
        assert_eq!(
            current.detail(pid)["workflow"]["items"],
            accepted["workflow"]["items"]
        );
        assert_eq!(
            current.detail(pid)["workflow"]["instances"],
            accepted["workflow"]["instances"]
        );
        assert_ne!(
            current.detail(pid)["workflow"]["revision"],
            accepted["workflow"]["revision"]
        );
        let next = put(
            &current,
            json!({"items":[{"id":window,"name":"Revised window","route":"module","viewType":null}],"instances":[]}),
        );
        assert!(
            next.detail(pid)["workflow"]["catalogProposal"]["items"][0]
                .get("viewType")
                .is_none()
        );
        assert!(review_text(&next).unwrap().unplaced_composite);
        current = review(root, pid, &next, Decision::Accept).unwrap();
        let data = current.detail(pid);
        assert_eq!(data["workflow"]["items"][0]["id"], json!(window));
        assert_eq!(data["workflow"]["items"][1]["id"], json!(wall));
        assert_eq!(data["workflow"]["instances"], json!([]));
        assert!(review_text(&current).unwrap().unplaced_composite);
        assert!(
            composition::prepare(root, pid, &current)
                .unwrap()
                .contains("Revised window")
        );
        let pending = put(&current, json!({"items":[wall_row]}));
        let source_stage = set_stage(root, pid, &pending, Stage::Source).unwrap();
        let edited = save_brief(
            root,
            pid,
            &source_stage,
            BriefEdit {
                target: "Changed brief".into(),
                include: String::new(),
                exclude: String::new(),
                dimensions: String::new(),
            },
        )
        .unwrap();
        let reopened = set_stage(root, pid, &edited, Stage::Composition).unwrap();
        assert!(!review_text(&reopened).unwrap().current);
        assert!(
            review(root, pid, &reopened, Decision::Accept)
                .unwrap_err()
                .contains("no longer matches")
        );
        let rejected = review(root, pid, &reopened, Decision::Reject).unwrap();
        assert_eq!(
            rejected.detail(pid)["workflow"]["items"],
            data["workflow"]["items"]
        );
        assert!(!accepted_current(&rejected));
    }
}

#[cfg(test)]
mod images_tests {
    use super::*;

    #[test]
    fn images_requires_exact_current_approval_and_remains_read_only() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Images Gate").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let source = temp.path().join("source.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([6, 8, 25, 255]))
            .save(&source)
            .unwrap();
        let create = |mode| {
            create_with_local_source(
                root,
                pid,
                "Gate".into(),
                "Wall and window".into(),
                mode,
                ImageMode::Manual,
                &source,
            )
            .unwrap()
        };
        let read = |id: &str| {
            open_drafts(root, pid)
                .unwrap()
                .into_iter()
                .find(|r| r.id == id)
                .unwrap()
        };
        let wall = Uuid::new_v4();
        let wall_row = json!({"id":wall,"name":"Wall","route":"module","viewType":"wall"});
        let placement = json!({"masterItemId":wall,"transform":{"position":[1,2,3],"rotation":[0,0,0],"scale":[1,1,1]}});
        let put = |draft: &Draft, items: Value, instances: Value| {
            let args = json!({"projectId":pid,"id":draft.id,"expectedRevision":revision(draft, pid, b"workflow"),
                            "items":items, "instances":instances});
            submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
            read(&draft.id)
        };
        let open_images = |draft: &Draft| set_stage(root, pid, draft, Stage::Images);
        let source_draft = create(Mode::Composite);
        assert!(open_images(&source_draft).is_err());
        let draft = set_stage(root, pid, &source_draft, Stage::Composition).unwrap();
        assert!(
            open_images(&draft)
                .unwrap_err()
                .contains("Accept the catalog")
        );
        let empty_pending = put(&draft, json!([wall_row]), json!([]));
        let empty = review(root, pid, &empty_pending, Decision::Accept).unwrap();
        let index = || fs::read(root.join(INDEX)).unwrap();
        let before = index();
        assert!(open_images(&empty).unwrap_err().contains("placement"));
        assert_eq!(index(), before);
        let proposed = put(&empty, json!([wall_row]), json!([placement]));
        let approved = review(root, pid, &proposed, Decision::Accept).unwrap();
        let next = put(&approved, json!([wall_row]), json!([placement]));
        let before = index();
        assert!(open_images(&approved).unwrap_err().contains("changed"));
        assert!(open_images(&next).unwrap_err().contains("pending"));
        assert_eq!(index(), before);
        let approved = review(root, pid, &next, Decision::Reject).unwrap();
        let member = root.join(&approved.source.as_ref().unwrap().members(&approved.id)[0].0);
        let bytes = fs::read(&member).unwrap();
        let before = index();
        fs::write(&member, b"tampered").unwrap();
        assert!(open_images(&approved).unwrap_err().contains("SHA-256"));
        assert_eq!(index(), before);
        fs::write(&member, &bytes).unwrap();
        let images = open_images(&approved).unwrap();
        let mut expected = approved.clone();
        expected.stage = Stage::Images;
        assert_eq!(images, expected);
        let restored = library
            .restore(&library.backup(&project, None).unwrap())
            .unwrap();
        let backed = get(&restored.root, &restored.info.id, &images.id).unwrap();
        assert_eq!(backed["job"]["stage"], "images");
        assert_eq!(backed["workflow"]["items"], accepted_items(&approved));
        assert_eq!(
            backed["workflow"]["instances"],
            accepted_instances(&approved)
        );
        assert_eq!(backed["workflow"]["acceptedCatalogCurrent"], true);
        assert_eq!(backed["startsGeneration"], false);
        assert!(set_stage(root, pid, &images, Stage::Source).is_err());
        fs::write(&member, b"tampered").unwrap();
        assert!(get(root, pid, &images.id).is_err());
        assert_eq!(
            set_stage(root, pid, &images, Stage::Composition).unwrap(),
            approved
        );
        fs::write(member, bytes).unwrap();
        let source_stage = set_stage(root, pid, &approved, Stage::Source).unwrap();
        let edited = save_brief(
            root,
            pid,
            &source_stage,
            BriefEdit {
                target: "Changed brief".into(),
                include: String::new(),
                exclude: String::new(),
                dimensions: String::new(),
            },
        )
        .unwrap();
        let stale = set_stage(root, pid, &edited, Stage::Composition).unwrap();
        assert!(open_images(&stale).unwrap_err().contains("out of date"));
        let prop = set_stage(root, pid, &create(Mode::PropSet), Stage::Composition).unwrap();
        let none = put(&prop, json!([]), json!([]));
        let prop = review(root, pid, &none, Decision::Accept).unwrap();
        assert!(open_images(&prop).unwrap_err().contains("no masters"));
        let valid = put(
            &prop,
            json!([{"name":"Barrel","route":"shared-prop"}]),
            json!([]),
        );
        let prop = review(root, pid, &valid, Decision::Accept).unwrap();
        assert_eq!(open_images(&prop).unwrap().stage, Stage::Images);
    }
}
