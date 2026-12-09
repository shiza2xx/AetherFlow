//! The Electron catalog submission boundary: save a proposal, never accept.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view_type: Option<ViewType>,
    #[serde(default)]
    depth_enabled: bool,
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
            Route::Module if matches!(self.view_type, Some(ViewType::Wall | ViewType::Window)) => {
                standard.to_vec()
            }
            _ if self.views.is_empty() => vec![Front],
            _ => self.views.clone(),
        })
    }

    fn validate_fields(&self) -> R<()> {
        if !valid_text(&self.name, 240, false)
            || self.dimensions.is_some_and(|s| !positive(&s))
            || (self.view_type.is_some() && self.route != Route::Module)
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

    fn validate(&self) -> R<()> {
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
        let masters = ids.clone();
        for row in &self.instances {
            if !row.id.is_some_and(|id| ids.insert(id)) {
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
}

impl Pending {
    pub(super) fn valid(&self) -> bool {
        self.sequence > 0
            && crate::characters::valid_digest(&self.basis)
            && self.proposal.validate().is_ok()
    }
    pub(super) fn current(&self, draft: &Draft) -> bool {
        draft.stage == Stage::Composition && self.basis == basis(draft)
    }
}

fn basis(draft: &Draft) -> String {
    let mut basis = draft.clone();
    basis.catalog = None;
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&basis).expect("serializable draft basis"))
    )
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
    #[serde(default)]
    assumptions: Option<Vec<String>>,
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
    let mut other_ids = HashSet::new();
    for row in &book.drafts {
        if row.id != input.id
            && let Some(p) = &row.catalog
        {
            other_ids.extend(p.proposal.ids());
        }
    }
    let draft = book
        .drafts
        .iter_mut()
        .find(|row| row.id == input.id)
        .ok_or("Asset Studio draft not found.")?;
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
        row.name = row.name.trim().to_owned();
        row.views = row.resolved_views()?;
        row.id.get_or_insert_with(Uuid::new_v4);
    }
    // No accepted instances exist in this slice. Omitting placements must not
    // borrow a pending proposal's placements or synthesize origin transforms.
    let mut instances = input.instances.unwrap_or_default();
    for row in &mut instances {
        row.id.get_or_insert_with(Uuid::new_v4);
        row.placement_evidence = row.placement_evidence.take().map(|s| s.trim().to_owned());
    }
    let assumptions = input
        .assumptions
        .map(|rows| rows.into_iter().map(|s| s.trim().to_owned()).collect())
        .or_else(|| {
            draft
                .catalog
                .as_ref()
                .filter(|p| p.current(draft))
                .and_then(|p| p.proposal.assumptions.clone())
        });
    let proposal = Proposal {
        items,
        instances,
        assumptions,
    };
    proposal.validate()?;
    if proposal.ids().any(|id| other_ids.contains(&id)) {
        return Err("A catalog ID belongs to another job in this project.".into());
    }
    let sequence = draft
        .catalog
        .as_ref()
        .map_or(0, |p| p.sequence)
        .checked_add(1)
        .ok_or("The catalog proposal sequence is exhausted.")?;
    draft.catalog = Some(Pending {
        proposal,
        basis: basis(draft),
        sequence,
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
