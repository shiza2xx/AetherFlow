//! Local, one-instance ownership fork of an exact approved Module. Copy
//! confirmation is not a human media review. The existing Assembly resolver
//! reads the new independent inputs after their own custody is checked.
use super::*;
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

mod storage;

const CHANGED: &str = "The exact instance or its approved inputs changed. Refresh Assembly.";
const ORIGINAL: &str = "Choose a repeated original Module with Depth off.";
const REVIEW_FIRST: &str =
    "Review the pending catalog or placement proposal before making an instance unique.";
const LIMIT: &str = "This job has reached the supported catalog or copy-history limit.";
const COPY_SUFFIX: &str = " · copy";

/// A separately owned copy is not an additional review by the original human.
/// The original, independently reviewed candidate remains in immutable history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Inheritance {
    pub operation_id: Uuid,
    pub source_candidate_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Evidence {
    pub candidate_id: Uuid,
    pub lineage_sha256: String,
    pub sha256: String,
    pub bytes: u64,
}

impl Evidence {
    fn valid(&self, limit: u64) -> bool {
        !self.candidate_id.is_nil()
            && (1..=limit).contains(&self.bytes)
            && crate::characters::valid_digest(&self.sha256)
            && crate::characters::valid_digest(&self.lineage_sha256)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pair {
    pub original: Evidence,
    pub copy: Evidence,
}

impl Pair {
    fn valid(&self, limit: u64) -> bool {
        self.original.valid(limit)
            && self.copy.valid(limit)
            && self.original.candidate_id != self.copy.candidate_id
            && self.original.sha256 == self.copy.sha256
            && self.original.bytes == self.copy.bytes
            && self.original.lineage_sha256 != self.copy.lineage_sha256
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImagePair {
    pub role: String,
    pub media: Pair,
}

/// Only canonical relative paths derived from the existing record stores.
#[derive(Clone)]
pub(super) struct CopyFile {
    pub from: PathBuf,
    pub to: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    operation_id: Uuid,
    original_master: Item,
    original_instance: Instance,
    remaining_original_placements: usize,
    created_item_id: Uuid,
    created_name: String,
    origin_depth_override: Option<bool>,
    origin_generation: u64,
    source_catalog_sha256: String,
    source_authority_sha256: String,
    catalog_sequence: u64,
    confirmed_copy_at_unix_ms: u64,
    colors: Vec<ImagePair>,
    model: Pair,
    seal_sha256: String,
}

impl Receipt {
    fn seal(&self, draft: &Draft) -> Option<String> {
        let wire = serde_json::to_vec(&(
            "asset-studio/make-module-instance-unique/v1",
            &draft.id,
            &draft.workflow_id,
            (
                self.operation_id,
                &self.original_master,
                &self.original_instance,
                self.remaining_original_placements,
                self.created_item_id,
                &self.created_name,
                self.origin_depth_override,
                self.origin_generation,
                &self.source_catalog_sha256,
                &self.source_authority_sha256,
                self.catalog_sequence,
                self.confirmed_copy_at_unix_ms,
                &self.colors,
                &self.model,
            ),
        ))
        .ok()?;
        Some(format!("{:x}", Sha256::digest(wire)))
    }

    fn original_id(&self) -> Option<Uuid> {
        self.original_master.id.filter(|id| !id.is_nil())
    }

    fn valid(&self, draft: &Draft, previous_sequence: u64) -> bool {
        let Some(original) = self.original_id() else {
            return false;
        };
        let Some(instance) = self.original_instance.id.filter(|id| !id.is_nil()) else {
            return false;
        };
        let roles = self.original_master.views.iter().map(|v| match v {
            View::Front => "image:front",
            View::Side => "image:side",
            _ => "",
        });
        draft.mode == Mode::Composite
            && !self.operation_id.is_nil()
            && !self.created_item_id.is_nil()
            && self.created_item_id != original
            && self.created_item_id != instance
            && original != instance
            && self.original_master.route == Route::Module
            && self.original_master.validate_fields().is_ok()
            && self.original_master.resolved_views().as_ref() == Ok(&self.original_master.views)
            && !self
                .origin_depth_override
                .unwrap_or(self.original_master.depth_enabled)
            && self.original_instance.master_item_id == original
            && as_placement(&self.original_instance).is_some_and(|p| p.valid())
            && self
                .original_instance
                .placement_evidence
                .as_deref()
                .is_none_or(|v| valid_text(v, 1000, true))
            && (self.original_instance.placement_confidence.is_none()
                || self.original_instance.placement_evidence.is_some())
            && (1..MAX_INSTANCES).contains(&self.remaining_original_placements)
            && self.created_name == copy_name(&self.original_master.name)
            && self.origin_generation.is_multiple_of(2)
            && self.origin_generation <= draft.lifecycle_generation
            && self.catalog_sequence > previous_sequence
            && self.catalog_sequence <= draft.catalog_review_sequence.unwrap_or_default()
            && self.confirmed_copy_at_unix_ms > 0
            && crate::characters::valid_digest(&self.source_catalog_sha256)
            && crate::characters::valid_digest(&self.source_authority_sha256)
            && (1..=2).contains(&self.colors.len())
            && self.colors.iter().map(|p| p.role.as_str()).eq(roles)
            && self.colors.iter().any(|p| p.role == "image:front")
            && self.colors.iter().all(|p| p.media.valid(128 * 1024 * 1024))
            && self.model.valid(crate::glb::MAX_FILE)
            && self.seal(draft).as_ref() == Some(&self.seal_sha256)
    }
}

/// Adapter-only view into the exact expected copy/source relation. No raw
/// pathname or caller-supplied provenance enters either media store.
pub(super) struct Edge<'a> {
    pub operation: Uuid,
    pub source_item: Uuid,
    pub copy_item: Uuid,
    pub pair: &'a Pair,
}

impl Edge<'_> {
    pub(super) fn link(&self) -> Inheritance {
        Inheritance {
            operation_id: self.operation,
            source_candidate_id: self.pair.original.candidate_id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(Vec<Receipt>);

impl Records {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn reserved_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.0.iter().flat_map(|r| {
            [
                Some(r.created_item_id),
                r.original_master.id,
                r.original_instance.id,
            ]
            .into_iter()
            .flatten()
        })
    }

    fn is_copy(&self, item: Uuid) -> bool {
        self.0.iter().any(|r| r.created_item_id == item)
    }

    pub(super) fn valid(&self, draft: &Draft) -> bool {
        let mut operations = HashSet::new();
        let mut new_items = HashSet::new();
        let mut colors = BTreeMap::new();
        let mut models = BTreeMap::new();
        let mut sequence = 0;
        for receipt in &self.0 {
            if !receipt.valid(draft, sequence)
                || !operations.insert(receipt.operation_id)
                || !new_items.insert(receipt.created_item_id)
            {
                return false;
            }
            let Some(source_item) = receipt.original_id() else {
                return false;
            };
            let edge = |pair| Edge {
                operation: receipt.operation_id,
                source_item,
                copy_item: receipt.created_item_id,
                pair,
            };
            for color in &receipt.colors {
                if colors
                    .insert(
                        color.media.copy.candidate_id,
                        (color.role.as_str(), edge(&color.media)),
                    )
                    .is_some()
                {
                    return false;
                }
            }
            if models
                .insert(receipt.model.copy.candidate_id, edge(&receipt.model))
                .is_some()
            {
                return false;
            }
            sequence = receipt.catalog_sequence;
        }
        self.0.len() <= MAX_ITEMS
            && self
                .0
                .iter()
                .all(|r| !r.original_id().is_some_and(|id| new_items.contains(&id)))
            && draft.color_candidates.valid_inherited(colors)
            && draft.module_returns.valid_inherited(models)
    }
}

fn copy_name(master: &str) -> String {
    let name: String = master
        .chars()
        .take(240 - COPY_SUFFIX.chars().count())
        .collect();
    format!("{}{COPY_SUFFIX}", name.trim_end())
}

fn as_placement(row: &Instance) -> Option<crate::production::AssemblyPlacement> {
    Some(crate::production::AssemblyPlacement {
        id: row.id?,
        master_item_id: row.master_item_id,
        transform: crate::production::AssemblyTransform::new(
            row.transform.position,
            row.transform.rotation,
            row.transform.scale,
        ),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Choice {
    pub instance_id: Uuid,
    pub source_item_id: Uuid,
    pub source_name: String,
    pub copied_name: String,
    pub other_placements: usize,
    pub position: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
    pub confidence: &'static str,
    pub evidence: Option<String>,
}

fn choice(draft: &Draft, row: &Instance, master: &Item, other_placements: usize) -> Option<Choice> {
    let instance_id = row.id.filter(|id| !id.is_nil())?;
    let source_item_id = master.id.filter(|id| !id.is_nil())?;
    if row.master_item_id != source_item_id
        || !as_placement(row).is_some_and(|p| p.valid())
        || master.route != Route::Module
        || item_depth(draft, master)
        || draft.unique_module_copies.is_copy(source_item_id)
        || other_placements < 1
    {
        return None;
    }
    Some(Choice {
        instance_id,
        source_item_id,
        source_name: master.name.clone(),
        copied_name: copy_name(&master.name),
        other_placements,
        position: row.transform.position,
        rotation: row.transform.rotation,
        scale: row.transform.scale,
        confidence: match row.placement_confidence {
            Some(Confidence::SourceSupported) => "Source-supported",
            Some(Confidence::Inferred) => "Inferred",
            Some(Confidence::Uncertain) => "Uncertain",
            None => "Not specified",
        },
        evidence: row.placement_evidence.clone(),
    })
}

fn eligible_catalog(draft: &Draft) -> R<&Pending> {
    if draft.stage != Stage::Assembly || draft.mode != Mode::Composite {
        return Err("Making an instance unique is available in Composite Assembly only.".into());
    }
    if draft.catalog.is_some() {
        return Err(REVIEW_FIRST.into());
    }
    let accepted = draft
        .accepted_catalog
        .as_ref()
        .filter(|_| accepted_current(draft))
        .ok_or("Accept the current catalog before making an instance unique.")?;
    if accepted.proposal.items.len() >= MAX_ITEMS || draft.unique_module_copies.0.len() >= MAX_ITEMS
    {
        return Err(LIMIT.into());
    }
    Ok(accepted)
}

pub(crate) fn choices(draft: &Draft) -> Vec<Choice> {
    let Ok(catalog) = eligible_catalog(draft) else {
        return Vec::new();
    };
    let items: BTreeMap<_, _> = catalog
        .proposal
        .items
        .iter()
        .filter_map(|row| row.id.map(|id| (id, row)))
        .collect();
    let mut counts = BTreeMap::<Uuid, usize>::new();
    for row in &catalog.proposal.instances {
        *counts.entry(row.master_item_id).or_default() += 1;
    }
    catalog
        .proposal
        .instances
        .iter()
        .filter_map(|row| {
            choice(
                draft,
                row,
                items.get(&row.master_item_id)?,
                counts[&row.master_item_id] - 1,
            )
        })
        .collect()
}

fn chosen(draft: &Draft, shown: &Choice) -> R<(Item, Instance)> {
    let catalog = eligible_catalog(draft)?;
    let row = catalog
        .proposal
        .instances
        .iter()
        .find(|row| row.id == Some(shown.instance_id))
        .ok_or(CHANGED)?;
    let master = catalog
        .proposal
        .items
        .iter()
        .find(|master| master.id == Some(row.master_item_id))
        .ok_or(CHANGED)?;
    let other = catalog
        .proposal
        .instances
        .iter()
        .filter(|p| p.id != row.id && p.master_item_id == row.master_item_id)
        .count();
    if choice(draft, row, master, other).as_ref() != Some(shown) {
        return Err(ORIGINAL.into());
    }
    Ok((master.clone(), row.clone()))
}

fn catalog_pin(draft: &Draft) -> R<String> {
    let catalog = eligible_catalog(draft)?;
    let mut sha = Sha256::new();
    sha.update(b"asset-studio/module-unique-catalog/v1\0");
    sha.update(serde_json::to_vec(catalog).map_err(|_| CHANGED)?);
    Ok(format!("{sha:x}", sha = sha.finalize()))
}

fn exact_draft<'a>(book: &'a Book, shown: &Draft) -> R<(usize, &'a Draft)> {
    book.drafts
        .iter()
        .enumerate()
        .find(|(_, d)| *d == shown)
        .ok_or_else(|| CHANGED.into())
}

fn read_inputs(
    root: &Path,
    project: &str,
    shown: &Draft,
    selection: &Choice,
) -> R<(
    Book,
    crate::asset_studio_jobs::assembly::Inputs,
    String,
    Item,
    Instance,
)> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let (_, draft) = exact_draft(&book, shown)?;
    let (master, instance) = chosen(draft, selection)?;
    let inputs = super::assembly::resolve(root, project, &book, draft)?;
    let authority = crate::asset_studio_jobs::assembly::placement_authority(&inputs, draft)?;
    Ok((book, inputs, authority, master, instance))
}

/// This preview is local and read-only. It can never target a different
/// item, project, or newer value at the same ID after being displayed.
pub(crate) struct Preview {
    root: PathBuf,
    project: String,
    expected: Draft,
    pub choice: Choice,
    authority_sha256: String,
    catalog_sha256: String,
}

impl Preview {
    pub(crate) fn shows(&self, root: &Path, project: &str, expected: &Draft) -> bool {
        self.root == root && self.project == project && self.expected == *expected
    }
}

pub(crate) fn prepare(root: &Path, project: &str, shown: &Draft, selection: &Choice) -> R<Preview> {
    let ((_, _, authority_sha256, _, _), _) =
        projects::capture_project_reads(root, || read_inputs(root, project, shown, selection))?;
    Ok(Preview {
        root: root.into(),
        project: project.into(),
        expected: shown.clone(),
        choice: selection.clone(),
        authority_sha256,
        catalog_sha256: catalog_pin(shown)?,
    })
}

fn new_catalog(draft: &Draft, master: &Item, choice: &Choice, new_id: Uuid) -> R<(Draft, u64)> {
    let prior = eligible_catalog(draft)?;
    let sequence = draft
        .catalog_review_sequence
        .unwrap_or_default()
        .max(prior.sequence)
        .checked_add(1)
        .ok_or("The catalog sequence is exhausted.")?;
    let mut copied_master = master.clone();
    copied_master.id = Some(new_id);
    copied_master.name = choice.copied_name.clone();
    let mut next = draft.clone();
    let catalog = next.accepted_catalog.as_mut().ok_or(CHANGED)?;
    catalog.proposal.items.push(copied_master);
    catalog
        .proposal
        .instances
        .iter_mut()
        .find(|r| r.id == Some(choice.instance_id) && r.master_item_id == choice.source_item_id)
        .ok_or(CHANGED)?
        .master_item_id = new_id;
    catalog.proposal.validate(&[])?;
    catalog.sequence = sequence;
    next.catalog_review_sequence = Some(sequence);
    if !accepted_current(&next) {
        return Err("The accepted catalog basis changed while preparing the Module copy.".into());
    }
    Ok((next, sequence))
}

fn verify_projection(
    before: &crate::asset_studio_jobs::assembly::Inputs,
    after: &crate::asset_studio_jobs::assembly::Inputs,
    projected: &Draft,
    choice: &Choice,
    new_item: Uuid,
    old_authority: &str,
) -> R<()> {
    let changed = crate::asset_studio_jobs::assembly::placement_authority(after, projected)?;
    let mut placements = before.placements.clone();
    let selected = placements
        .iter_mut()
        .find(|placement| {
            placement.id == choice.instance_id && placement.master_item_id == choice.source_item_id
        })
        .ok_or(CHANGED)?;
    selected.master_item_id = new_item;
    let source = before.sources.get(&choice.source_item_id).ok_or(CHANGED)?;
    let duplicate = after.sources.get(&new_item).ok_or(CHANGED)?;
    if changed == old_authority
        || after.placements != placements
        || before.sources.len().checked_add(1) != Some(after.sources.len())
        || !before
            .sources
            .iter()
            .all(|(id, old)| after.sources.get(id) == Some(old))
        || duplicate.candidate == source.candidate
        || duplicate.artifact == source.artifact
        || duplicate.lineage == source.lineage
        || duplicate.relative == source.relative
        || duplicate.bytes != source.bytes
        || duplicate.sha256 != source.sha256
        || duplicate.foliage.is_some()
    {
        return Err("The Module copy would not preserve the other exact Assembly inputs.".into());
    }
    Ok(())
}

pub(crate) struct Created {
    pub draft: Draft,
    pub item_id: Uuid,
}

/// Only the explicit native confirmation calls this. The staged copy is not
/// a scene build, does not revise the original approvals, and does not change
/// any existing scene or delivery record.
pub(crate) fn confirm(shown: &Preview, admit: impl FnOnce() -> R<()>) -> R<Created> {
    confirm_with_hook(shown, || Ok(()), admit)
}

fn confirm_with_hook(
    shown: &Preview,
    after_stage: impl FnOnce() -> R<()>,
    admit: impl FnOnce() -> R<()>,
) -> R<Created> {
    let (root, project, expected) = (&shown.root, shown.project.as_str(), &shown.expected);
    let ((before_book, before, authority, master, instance), reads) =
        projects::capture_project_reads(root, || {
            read_inputs(root, project, expected, &shown.choice)
        })?;
    if authority != shown.authority_sha256 || catalog_pin(expected)? != shown.catalog_sha256 {
        return Err(CHANGED.into());
    }
    let new_id = Uuid::new_v4();
    if before_book
        .owned_drafts()
        .flat_map(retained_ids)
        .any(|id| id == new_id)
    {
        return Err("Cannot reserve an independent Module master ID.".into());
    }
    let operation = Uuid::new_v4();
    let (mut next, sequence) = new_catalog(expected, &master, &shown.choice, new_id)?;
    let (colors, color_files) = image_roles::prepare_unique_module_colors(
        root,
        project,
        expected,
        &mut next,
        shown.choice.source_item_id,
        new_id,
        operation,
    )?;
    let original = before
        .sources
        .get(&shown.choice.source_item_id)
        .ok_or(CHANGED)?;
    let (model, model_file) = next.module_returns.stage_inherited(
        &expected.id,
        shown.choice.source_item_id,
        new_id,
        original,
        operation,
    )?;
    let mut staged =
        storage::Package::stage(root, &expected.id, new_id, &color_files, &model_file)?;
    after_stage()?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Asset Studio is busy. Try again for the same instance.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let (index, _) = exact_draft(&book, expected)?;
    if book != before_book {
        return Err(CHANGED.into());
    }
    reads.recheck(root).map_err(|_| CHANGED)?;
    staged.publish()?;
    // The new owner must resolve through the ordinary physical media readers;
    // no guessed lineage, artificial photo export, or shared-sheet fallback.
    let (saved, final_reads) = projects::capture_project_reads(root, || {
        let new_lineage = image_roles::photo_export::current_module_lineages(root, project, &next)?
            .remove(&new_id)
            .ok_or("The copied Module views did not produce a verified model lineage.")?;
        let model = model.install(&mut next.module_returns, new_lineage)?;
        let confirmed_copy_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|t| u64::try_from(t.as_millis()).ok())
            .filter(|n| *n > 0)
            .ok_or("Cannot record the time of this copy confirmation.")?;
        let mut receipt = Receipt {
            operation_id: operation,
            original_master: master,
            original_instance: instance,
            remaining_original_placements: shown.choice.other_placements,
            created_item_id: new_id,
            created_name: shown.choice.copied_name.clone(),
            origin_depth_override: expected.depth_enabled,
            origin_generation: expected.lifecycle_generation,
            source_catalog_sha256: shown.catalog_sha256.clone(),
            source_authority_sha256: authority.clone(),
            catalog_sequence: sequence,
            confirmed_copy_at_unix_ms,
            colors,
            model,
            seal_sha256: String::new(),
        };
        receipt.seal_sha256 = receipt
            .seal(&next)
            .ok_or("Cannot seal the exact Module copy receipt.")?;
        next.unique_module_copies.0.push(receipt);
        if !next.valid() {
            return Err("The copied Module does not match its original accepted evidence.".into());
        }
        let after = super::assembly::resolve(root, project, &book, &next)?;
        verify_projection(&before, &after, &next, &shown.choice, new_id, &authority)?;
        if Book::load(root)? != book {
            return Err(CHANGED.into());
        }
        Ok(next)
    })?;
    book.drafts[index] = saved.clone();
    book.validate()?;
    book.check_size()?;
    staged.recheck()?;
    // Admission and the atomic Book save are the only visible mutation. A
    // cancelled or stale request never registers either staged folder.
    admit()?;
    reads.recheck(root).map_err(|_| CHANGED)?;
    final_reads.recheck(root).map_err(|_| CHANGED)?;
    staged.recheck()?;
    book.save(root)?;
    staged.keep();
    Ok(Created {
        draft: saved,
        item_id: new_id,
    })
}

#[cfg(test)]
#[path = "module_unique_tests.rs"]
mod tests;
