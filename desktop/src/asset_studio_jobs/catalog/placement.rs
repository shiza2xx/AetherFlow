//! An Assembly placement proposal updates neither the accepted catalog nor a
//! saved scene until a local human explicitly decides on that exact proposal.
use super::*;
use crate::production::{AssemblyPlacement, AssemblyTransform};
use std::collections::BTreeMap;

pub(crate) const REVIEW_FIRST: &str =
    "Review the proposed placements before building or exporting.";
const CHANGED: &str = "The selected placement proposal changed. Refresh Assembly before reviewing.";
const UNVERIFIED: &str =
    "The proposal no longer matches the verified Assembly inputs. Refresh Assembly or reject it.";
const EXACT: &str = "Supply each existing placement exactly once, bound to its existing master ID.";

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Scope {
    id: Uuid,
    accepted_catalog_sha256: String,
    authority_sha256: String,
}

fn accepted_pin(draft: &Draft) -> Option<String> {
    let catalog = draft.accepted_catalog.as_ref()?;
    let mut sha = Sha256::new();
    sha.update(b"asset-studio/assembly-placement-base/v1\0");
    sha.update(serde_json::to_vec(catalog).ok()?);
    Some(format!("{:x}", sha.finalize()))
}

pub(super) fn base_matches(draft: &Draft, scope: &Scope) -> bool {
    draft.stage == Stage::Assembly
        && draft.mode == Mode::Composite
        && accepted_current(draft)
        && accepted_pin(draft).as_ref() == Some(&scope.accepted_catalog_sha256)
}

pub(crate) fn pending_id(draft: &Draft) -> Option<Uuid> {
    Some(draft.catalog.as_ref()?.placement.as_ref()?.id)
}

impl Instance {
    fn as_placement(&self) -> Option<AssemblyPlacement> {
        Some(AssemblyPlacement {
            id: self.id?,
            master_item_id: self.master_item_id,
            transform: AssemblyTransform::new(
                self.transform.position,
                self.transform.rotation,
                self.transform.scale,
            ),
        })
    }
}

fn same_owner(before: &Instance, after: &Instance) -> bool {
    before.id == after.id && before.master_item_id == after.master_item_id
}

fn same_plan_owners(before: &[Instance], after: &[Instance]) -> bool {
    !before.is_empty()
        && before.len() == after.len()
        && before.iter().zip(after).all(|(a, b)| same_owner(a, b))
}

pub(super) fn valid(draft: &Draft, row: &Pending) -> bool {
    let Some(scope) = &row.placement else {
        return true;
    };
    let before = accepted(draft).map_or(&[][..], |p| &p.instances);
    let after = &row.proposal.instances;
    draft.stage == Stage::Assembly
        && draft.mode == Mode::Composite
        && !scope.id.is_nil()
        && crate::characters::valid_digest(&scope.accepted_catalog_sha256)
        && crate::characters::valid_digest(&scope.authority_sha256)
        && row.sequence > draft.catalog_review_sequence.unwrap_or_default()
        && row.proposal.items.is_empty()
        && row.proposal.assumptions.is_none()
        && same_plan_owners(before, after)
        && after
            .iter()
            .all(|r| r.as_placement().is_some_and(|p| p.valid()))
        && before
            .iter()
            .zip(after)
            .any(|(a, b)| a.transform != b.transform)
        && before
            .iter()
            .zip(after)
            .all(|(a, b)| a.transform != b.transform || a == b)
}

fn correction(draft: &Draft, rows: Vec<Instance>, foreign: &HashSet<Uuid>) -> R<Proposal> {
    let old = accepted(draft)
        .filter(|p| !p.instances.is_empty() && !p.items.is_empty())
        .ok_or("Accept a nonempty Composite placement plan first.")?;
    if rows.len() != old.instances.len() || rows.len() > MAX_INSTANCES {
        return Err(EXACT.into());
    }
    let mut proposed = BTreeMap::new();
    for mut row in rows {
        let id = row.id.filter(|id| !id.is_nil()).ok_or(EXACT)?;
        row.placement_evidence = row.placement_evidence.take().map(|s| s.trim().to_owned());
        if foreign.contains(&id) || proposed.insert(id, row).is_some() {
            return Err(EXACT.into());
        }
    }
    let mut instances = Vec::with_capacity(proposed.len());
    for existing in &old.instances {
        let id = existing.id.ok_or(EXACT)?;
        let next = proposed.remove(&id).ok_or(EXACT)?;
        if !same_owner(existing, &next) {
            return Err(EXACT.into());
        }
        if !next.as_placement().is_some_and(|p| p.valid()) {
            return Err("The placement transform cannot be represented by Blender.".into());
        }
        let next = if existing.transform == next.transform {
            // A correction is not a bulk evidence edit. Keep unchanged rows
            // exactly, including any earlier evidence and signed zeros.
            if (next.placement_confidence.is_some()
                && next.placement_confidence != existing.placement_confidence)
                || (next.placement_evidence.is_some()
                    && next.placement_evidence != existing.placement_evidence)
            {
                return Err(
                    "Only moved placements can change their confidence or evidence.".into(),
                );
            }
            existing.clone()
        } else {
            next
        };
        instances.push(next);
    }
    if !old
        .instances
        .iter()
        .zip(&instances)
        .any(|(a, b)| a.transform != b.transform)
    {
        return Err("The proposed transforms are unchanged.".into());
    }
    let proposal = Proposal {
        items: Vec::new(),
        instances,
        assumptions: None,
    };
    proposal.validate(&old.items)?;
    Ok(proposal)
}

fn live_pin(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
) -> R<(String, projects::DeliveryReads)> {
    projects::capture_project_reads(root, || {
        let inputs = super::assembly::resolve(root, project, book, draft)?;
        crate::asset_studio_jobs::assembly::placement_authority(&inputs, draft)
    })
}

fn still_same(root: &Path, project: &str, expected: &Book) -> R<Book> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    if book != *expected {
        return Err(CHANGED.into());
    }
    Ok(book)
}

/// Caller owns the same Asset Studio lease used by normal catalog submissions.
pub(super) fn submit_locked(
    root: &Path,
    project: &str,
    book: &Book,
    index: usize,
    input: Submit,
    foreign: &HashSet<Uuid>,
) -> R<Value> {
    let draft = &book.drafts[index];
    if draft.mode != Mode::Composite {
        return Err("Placement correction is only available for Composite Assembly.".into());
    }
    let job_rev = input
        .expected_job_revision
        .ok_or("Supply both Assembly job and workflow revisions from asset_job_get.")?;
    if job_rev != revision(draft, project, b"job")
        || input.expected_revision != revision(draft, project, b"workflow")
    {
        return Err("The Assembly catalog revision is stale. Read asset_job_get and retry.".into());
    }
    if draft.catalog.is_some() {
        return Err("A placement or catalog proposal is already pending. Review it first.".into());
    }
    if !input.items.is_empty() || input.assumptions.is_some() {
        return Err("Assembly requires items:[] and does not accept catalog assumptions.".into());
    }
    let proposal = correction(draft, input.instances.ok_or(EXACT)?, foreign)?;
    let (authority_sha256, proof) = live_pin(root, project, book, draft)?;
    let sequence = draft
        .catalog_review_sequence
        .unwrap_or_default()
        .max(draft.accepted_catalog.as_ref().map_or(0, |c| c.sequence))
        .checked_add(1)
        .ok_or("The catalog proposal sequence is exhausted.")?;
    let snapshot = Pending {
        proposal,
        basis: basis(draft),
        sequence,
        placement: Some(Scope {
            id: Uuid::new_v4(),
            accepted_catalog_sha256: accepted_pin(draft).ok_or(UNVERIFIED)?,
            authority_sha256,
        }),
    };
    let mut next = still_same(root, project, book)?;
    let saved = &mut next.drafts[index];
    saved.catalog = Some(snapshot);
    if !super::valid(saved) {
        return Err("Cannot save the exact Assembly placement proposal.".into());
    }
    let result = saved.detail(project);
    proof.recheck(root).map_err(|_| UNVERIFIED)?;
    next.save(root)?;
    Ok(result)
}

fn target(book: &Book, shown: &Draft, proposal_id: Uuid) -> R<usize> {
    book.drafts
        .iter()
        .position(|d| {
            d == shown && d.stage == Stage::Assembly && pending_id(d) == Some(proposal_id)
        })
        .ok_or_else(|| CHANGED.into())
}

/// Not a public tool. Accept requires the exact resolved base proof, while
/// Reject can discard the identified proposal even if its model inputs broke.
pub(crate) fn review(
    root: &Path,
    project: &str,
    shown: &Draft,
    proposal_id: Uuid,
    decision: Decision,
) -> R<Draft> {
    check_project(root, project)?;
    target(&Book::load(root)?, shown, proposal_id)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let before = Book::load(root)?;
    let index = target(&before, shown, proposal_id)?;
    let draft = &before.drafts[index];
    let pending = draft.catalog.as_ref().ok_or(CHANGED)?;
    let scope = pending.placement.as_ref().ok_or(CHANGED)?;
    let proof = if matches!(decision, Decision::Accept) {
        let foreign = foreign_ids(&before, &draft.id);
        if !pending.current(draft) || pending.proposal.ids().any(|id| foreign.contains(&id)) {
            return Err(UNVERIFIED.into());
        }
        let (sha, proof) = live_pin(root, project, &before, draft).map_err(|_| UNVERIFIED)?;
        if sha != scope.authority_sha256 {
            return Err(UNVERIFIED.into());
        }
        Some(proof)
    } else {
        None
    };
    let mut next = still_same(root, project, &before)?;
    let saved = &mut next.drafts[index];
    if proof.is_some() {
        // Do not replace the accepted catalog, assumptions, items, or any
        // downstream records. Only exact accepted placement rows are changed.
        saved
            .accepted_catalog
            .as_mut()
            .ok_or(CHANGED)?
            .proposal
            .instances = pending.proposal.instances.clone();
    }
    saved.catalog_review_sequence = Some(pending.sequence);
    saved.catalog = None;
    if !super::valid(saved) {
        return Err(UNVERIFIED.into());
    }
    let result = saved.clone();
    if let Some(proof) = proof {
        proof.recheck(root).map_err(|_| UNVERIFIED)?;
    }
    next.save(root)?;
    Ok(result)
}

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub(crate) instance_id: Uuid,
    pub(crate) master_id: Uuid,
    pub(crate) master_name: String,
    pub(crate) position: [[f64; 3]; 2],
    pub(crate) rotation: [[f64; 3]; 2],
    pub(crate) scale: [[f64; 3]; 2],
    pub(crate) confidence: &'static str,
    pub(crate) earlier_evidence: Option<String>,
    pub(crate) evidence: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Review {
    pub(crate) proposal_id: Uuid,
    pub(crate) inputs_verified: bool,
    changed_count: usize,
    #[serde(skip)]
    pub(crate) changes: Vec<Change>,
}

pub(in crate::asset_studio_jobs) fn inspection(
    draft: &Draft,
    authority: Option<&str>,
) -> Option<Review> {
    let pending = draft.catalog.as_ref()?;
    let scope = pending.placement.as_ref()?;
    let old = accepted(draft)?;
    let names: BTreeMap<_, _> = old
        .items
        .iter()
        .filter_map(|r| Some((r.id?, r.name.as_str())))
        .collect();
    let changes: Vec<_> = old
        .instances
        .iter()
        .zip(&pending.proposal.instances)
        .filter(|(a, b)| a.transform != b.transform)
        .filter_map(|(a, b)| {
            let master_name = names.get(&a.master_item_id)?.to_string();
            Some(Change {
                instance_id: a.id?,
                master_id: a.master_item_id,
                master_name,
                position: [a.transform.position, b.transform.position],
                rotation: [a.transform.rotation, b.transform.rotation],
                scale: [a.transform.scale, b.transform.scale],
                confidence: match b.placement_confidence {
                    Some(Confidence::SourceSupported) => "source-supported",
                    Some(Confidence::Inferred) => "inferred",
                    Some(Confidence::Uncertain) => "uncertain",
                    None => "not specified",
                },
                earlier_evidence: a.placement_evidence.clone(),
                evidence: b.placement_evidence.clone(),
            })
        })
        .collect();
    Some(Review {
        proposal_id: scope.id,
        inputs_verified: authority == Some(scope.authority_sha256.as_str())
            && pending.current(draft),
        changed_count: changes.len(),
        changes,
    })
}

pub(in crate::asset_studio_jobs) fn summary(draft: &Draft) -> Option<Value> {
    let pending = draft.catalog.as_ref()?;
    let scope = pending.placement.as_ref()?;
    let before = accepted(draft)?;
    let count = before
        .instances
        .iter()
        .zip(&pending.proposal.instances)
        .filter(|(a, b)| a.transform != b.transform)
        .count();
    Some(json!({"proposalId": scope.id, "status": "pending", "changedCount": count}))
}
