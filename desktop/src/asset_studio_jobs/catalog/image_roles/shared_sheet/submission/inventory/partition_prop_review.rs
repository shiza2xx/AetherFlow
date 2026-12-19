//! Native human-only review of one exact per-prop geometry in a partition.
//! Approval never writes the FBX, the GLB, or any partition/source evidence.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PartitionReviewKey {
    pub(crate) id: Uuid,
    pub(crate) status: ReturnStatus,
    pub(crate) faces: usize,
    item_id: Uuid,
    operation_id: Uuid,
    source_id: Uuid,
    sheet_id: Uuid,
    inventory_id: Uuid,
    inventory_receipt_sha256: String,
    receipt_sha256: String,
    revision: u64,
    fbx_sha256: String,
    glb_sha256: String,
    active: bool,
}

pub(crate) struct PartitionReviewRow {
    pub(crate) item_id: Uuid,
    pub(crate) name: String,
    // Most recent current pending first. Older pending versions remain
    // explicitly selectable; none is an automatic viewport fallback.
    pub(crate) pending: Vec<PartitionReviewKey>,
    pub(crate) accepted: Option<PartitionReviewKey>,
    pub(crate) earlier: usize,
}

impl GeometryReturn {
    fn reviewable_or_current(&self) -> bool {
        self.status == ReturnStatus::Pending
            || (self.status == ReturnStatus::Accepted && self.active)
    }

    fn key(&self, partition: &Partition, revision: u64) -> PartitionReviewKey {
        PartitionReviewKey {
            id: self.id,
            status: self.status,
            faces: self.face_count,
            item_id: self.item_id,
            operation_id: self.operation_id,
            source_id: self.shared_source_id,
            sheet_id: self.sheet_artifact_id,
            inventory_id: partition.inventory_operation_id,
            inventory_receipt_sha256: partition.inventory_receipt_sha256.clone(),
            receipt_sha256: partition.receipt_sha256.clone(),
            revision,
            fbx_sha256: self.fbx_sha256.clone(),
            glb_sha256: self.glb_sha256.clone(),
            active: self.active,
        }
    }
}

fn exact_partition<'a>(book: &'a Book, draft: &Draft, row: &GeometryReturn) -> R<&'a Partition> {
    book.shared_partitions
        .for_source(row.shared_source_id)
        .filter(|op| {
            op.job_id == draft.id
                && op.operation_id == row.operation_id
                && op.candidate_ids.contains(&row.id)
        })
        .ok_or_else(|| "This candidate has no exact partition operation for its prop.".into())
}

/// Read current row selectors, not a bulk opening of every package. Viewing or
/// deciding requires per-candidate checks against the sealed bytes separately.
pub(crate) fn partition_review_rows(
    root: &Path,
    project: &str,
    expected: &Draft,
) -> R<Vec<PartitionReviewRow>> {
    if expected.stage != Stage::Geometry || expected.shared_geometry_returns.is_empty() {
        return Ok(Vec::new());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let expected_revision = revision(expected, project, b"workflow");
    let draft = geometry(&book, project, &expected.id, expected_revision)?;
    if draft != expected {
        return Err("The separated prop review scope changed. Reopen Geometry.".into());
    }
    let Some(current) = draft.shared_sheets.0.iter().find(|sheet| sheet.active) else {
        return Ok(Vec::new());
    };
    let Ok(binding) = SheetBinding::read(root, project, draft, current.id) else {
        return Ok(Vec::new());
    };
    let source_ids: HashSet<_> = draft
        .shared_sources
        .0
        .iter()
        .filter(|s| s.status == ReturnStatus::Accepted && s.sheet == binding)
        .map(|s| s.id)
        .collect();
    let rows = binding
        .members
        .iter()
        .map(|member| {
            let mut result = PartitionReviewRow {
                item_id: member.item_id,
                name: member.item_name.clone(),
                pending: Vec::new(),
                accepted: None,
                earlier: 0,
            };
            for row in draft
                .shared_geometry_returns
                .0
                .iter()
                .rev()
                .filter(|r| r.item_id == member.item_id)
            {
                if row.sheet_artifact_id == binding.artifact_id
                    && source_ids.contains(&row.shared_source_id)
                    && row.reviewable_or_current()
                {
                    let key = row.key(exact_partition(&book, draft, row)?, expected_revision);
                    if row.active {
                        result.accepted = Some(key);
                    } else {
                        result.pending.push(key);
                    }
                } else {
                    result.earlier += 1;
                }
            }
            Ok(result)
        })
        .collect::<R<_>>()?;
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(draft) {
        return Err("The separated prop review scope changed. Reopen Geometry.".into());
    }
    Ok(rows)
}

struct Bound<'a> {
    draft: &'a Draft,
    partition: &'a Partition,
    row: &'a GeometryReturn,
    model: &'a Model,
    inventory: &'a Operation,
}

impl Bound<'_> {
    fn verify(&self, root: &Path) -> R<Receipt> {
        self.model
            .verify(root)
            .map_err(|_| "The registered shared GLB failed review verification.")?;
        let input = self.inventory.read(root)?;
        self.partition
            .read(root, &self.partition.folder(), self.draft, &input)
    }
}

fn bound<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    expected: &Draft,
    shown: &PartitionReviewKey,
) -> R<Bound<'a>> {
    let draft = geometry(book, project, &expected.id, shown.revision)?;
    if draft != expected {
        return Err("The separated prop review scope changed. Reopen Geometry.".into());
    }
    let row = draft
        .shared_geometry_returns
        .0
        .iter()
        .find(|r| r.id == shown.id && r.item_id == shown.item_id && r.reviewable_or_current())
        .ok_or("The exact separated prop candidate is no longer available. Reopen Geometry.")?;
    let partition = exact_partition(book, draft, row)?;
    if row.key(partition, shown.revision) != *shown {
        return Err("The exact separated prop candidate changed. Reopen Geometry.".into());
    }
    let (model, inventory) = scoped_inputs(
        root,
        project,
        book,
        draft,
        row.shared_source_id,
        partition.inventory_operation_id,
    )?;
    if inventory.binding.sheet_artifact_id != row.sheet_artifact_id
        || inventory.receipt_sha256 != partition.inventory_receipt_sha256
        || !members(draft, &inventory.binding)?.contains(&row.item_id)
    {
        return Err(
            "The separated prop no longer belongs to its exact current accepted sheet.".into(),
        );
    }
    Ok(Bound {
        draft,
        partition,
        row,
        model,
        inventory,
    })
}


#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct PartitionGuidePin {
    pub(in super::super) job_id: String,
    pub(in super::super) item_id: Uuid,
    pub(in super::super) partition_geometry_id: Uuid,
    pub(in super::super) source_sha256: String,
    pub(in super::super) source_bytes: u64,
    partition_operation_id: Uuid,
    shared_source_id: Uuid,
    sheet_artifact_id: Uuid,
    partition_receipt_sha256: String,
    review: HumanReview,
}

impl PartitionGuidePin {
    // Historical guides remain backed up after a later separately reviewed return.
    pub(in super::super) fn binds(&self, draft: &Draft) -> bool {
        self.job_id == draft.id
            && (1..=crate::glb::MAX_FILE).contains(&self.source_bytes)
            && valid_digest(&self.partition_receipt_sha256)
            && draft.shared_geometry_returns.0.iter().any(|row| {
                row.id == self.partition_geometry_id
                    && row.item_id == self.item_id
                    && row.operation_id == self.partition_operation_id
                    && row.shared_source_id == self.shared_source_id
                    && row.sheet_artifact_id == self.sheet_artifact_id
                    && row.status == ReturnStatus::Accepted
                    && row.glb_sha256 == self.source_sha256
                    && row.review.as_ref() == Some(&self.review)
            })
    }
}

pub(in super::super) fn is_partition_geometry(draft: &Draft, id: Uuid) -> bool {
    draft.shared_geometry_returns.0.iter().any(|row| row.id == id)
}

pub(in super::super) fn partition_guide_pin(
    root: &Path,
    project: &str,
    book: &Book,
    draft: &Draft,
    item: Uuid,
    id: Uuid,
    sha: &str,
) -> R<(PartitionGuidePin, std::fs::File)> {
    let row = draft.shared_geometry_returns.0.iter()
        .find(|row| row.id == id && row.item_id == item && row.active
            && row.status == ReturnStatus::Accepted && row.glb_sha256 == sha)
        .ok_or("Select the exact current human-accepted separated prop geometry and SHA-256.")?;
    let review = row.review.clone().ok_or("The separated prop has no human approval.")?;
    let partition = exact_partition(book, draft, row)?;
    let shown = row.key(partition, revision(draft, project, b"workflow"));
    let binding = bound(root, project, book, draft, &shown)?;
    let receipt = binding.verify(root)?;
    let (index, group) = receipt.evidence.groups.iter().enumerate()
        .find(|(_, group)| group.item_id == item)
        .filter(|(index, group)| partition.candidate_ids.get(*index) == Some(&id)
            && group.glb.sha256 == sha)
        .ok_or("The separated prop guide source does not match the partition receipt.")?;
    let relative = partition.folder().join(PartitionFormat::Glb.file_name(index));
    let file = projects::open_regular_member(root, &relative)
        .map_err(|_| "Cannot open the verified separated prop GLB.")?;
    Ok((PartitionGuidePin {
        job_id: draft.id.clone(),
        item_id: item,
        partition_geometry_id: id,
        source_sha256: sha.to_owned(),
        source_bytes: group.glb.bytes,
        partition_operation_id: row.operation_id,
        shared_source_id: row.shared_source_id,
        sheet_artifact_id: row.sheet_artifact_id,
        partition_receipt_sha256: partition.receipt_sha256.clone(),
        review,
    }, file))
}

pub(crate) fn preview_partition_prop(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &PartitionReviewKey,
) -> R<(String, crate::glb::Scene)> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let binding = bound(root, project, &book, expected, shown)?;
    let package = binding.verify(root)?;
    let (index, part) = package
        .evidence
        .groups
        .iter()
        .enumerate()
        .find(|(_, group)| group.item_id == binding.row.item_id)
        .filter(|(index, _)| binding.partition.candidate_ids.get(*index) == Some(&shown.id))
        .ok_or("The selected prop has no exact verified partition preview.")?;
    let leaf = PartitionFormat::Glb.file_name(index);
    let member = binding.partition.folder().join(&leaf);
    let open = || {
        projects::open_regular_member(root, &member)
            .map_err(|_| "Cannot open the exact partition GLB for review.")
    };
    let file = open()?;
    let stamp = file
        .metadata()
        .map_err(|_| "Cannot verify the exact partition GLB preview.")?;
    let scene =
        crate::glb::load_sized_verified_stream(leaf.into(), file, part.glb.bytes, &part.glb.sha256)
            .map_err(|_| "The exact partition GLB failed preview verification.")?;
    if scene.triangles != shown.faces || scene.nodes.len() != 1 {
        return Err("The exact partition preview does not contain its verified prop faces.".into());
    }
    let latest = Book::load(root)?;
    let fresh = bound(root, project, &latest, expected, shown)?;
    if fresh.inventory != binding.inventory
        || fresh.partition != binding.partition
        || fresh.model != binding.model
        || !open()?
            .metadata()
            .is_ok_and(|after| crate::viewer_inspect::same_object(&stamp, &after))
    {
        return Err(
            "The separated prop changed while opening its preview. Reopen Geometry.".into(),
        );
    }
    let name = fresh
        .draft
        .shared_sources
        .0
        .iter()
        .find(|s| s.id == shown.source_id)
        .and_then(|s| s.sheet.members.iter().find(|m| m.item_id == shown.item_id))
        .map(|member| member.item_name.clone())
        .ok_or("The selected prop name is not in its reviewed sheet.")?;
    check_project(root, project)?;
    Ok((name, scene))
}

impl SharedGeometryReturns {
    fn decide(&mut self, id: Uuid, item: Uuid, decision: Decision, receipt: HumanReview) -> R<()> {
        if !self
            .0
            .iter()
            .any(|r| r.id == id && r.item_id == item && r.status == ReturnStatus::Pending)
        {
            return Err("The exact shown separated prop is no longer pending.".into());
        }
        for row in self.0.iter_mut().filter(|r| r.item_id == item) {
            if row.id == id {
                row.status = match decision {
                    Decision::Accept => ReturnStatus::Accepted,
                    Decision::Reject => ReturnStatus::Rejected,
                };
                row.active = matches!(decision, Decision::Accept);
                row.review = Some(receipt.clone());
            } else if matches!(decision, Decision::Accept) {
                // Only move this exact item's current pointer. Do not alter
                // the prior candidate status, receipt or any other prop.
                row.active = false;
            }
        }
        if !self.valid_review_state() {
            return Err("Cannot record the exact separated prop decision.".into());
        }
        Ok(())
    }
}

// This mutator is reachable only through native Geometry controls. GPUI pins
// the exact ModelSurface entity and paint evidence separately before Accept.
pub(crate) fn review_partition_prop(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &PartitionReviewKey,
    decision: Decision,
) -> R<Draft> {
    if shown.status != ReturnStatus::Pending {
        return Err("Only an exact pending separated prop may be reviewed.".into());
    }
    let (_lease, mut book, draft) = lock_geometry(root, project, &expected.id, shown.revision)?;
    let current = bound(root, project, &book, expected, shown)?;
    current.verify(root)?;
    if Book::load(root)? != book {
        return Err("The separated prop review scope changed. Reopen Geometry.".into());
    }
    check_project(root, project)?;
    let reviewed_at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|at| u64::try_from(at.as_millis()).ok())
        .filter(|at| *at > 0)
        .ok_or("Cannot record the separated prop review time.")?;
    let edited = book
        .drafts
        .iter_mut()
        .find(|r| r.id == draft.id)
        .ok_or("The exact separated prop job changed. Reopen Geometry.")?;
    edited.shared_geometry_returns.decide(
        shown.id,
        shown.item_id,
        decision,
        HumanReview {
            reviewed_at_unix_ms,
            reviewed_by: Reviewer::Human,
        },
    )?;
    let result = edited.clone();
    if !book.shared_partitions.valid(
        &book.owned_drafts().collect::<Vec<_>>(),
        &book.shared_inventories,
    ) {
        return Err("Cannot record the exact separated prop decision.".into());
    }
    book.save(root)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn human(time: u64) -> HumanReview {
        HumanReview {
            reviewed_at_unix_ms: time,
            reviewed_by: Reviewer::Human,
        }
    }

    fn candidate(item: Uuid) -> GeometryReturn {
        GeometryReturn {
            id: Uuid::new_v4(),
            operation_id: Uuid::new_v4(),
            item_id: item,
            shared_source_id: Uuid::new_v4(),
            sheet_artifact_id: Uuid::new_v4(),
            role: GeometryRole::Geometry,
            status: ReturnStatus::Pending,
            face_count: 12,
            fbx_sha256: "a".repeat(64),
            glb_sha256: "b".repeat(64),
            active: false,
            review: None,
        }
    }

    #[test]
    fn partition_review_state_uses_one_exact_current_accept_without_losing_history() {
        let item = Uuid::new_v4();
        let original = candidate(item);
        let replacement = candidate(item);
        let alternative = candidate(item);
        let neighbour = candidate(Uuid::new_v4());
        let mut set = SharedGeometryReturns(vec![
            original.clone(),
            replacement.clone(),
            alternative.clone(),
            neighbour.clone(),
        ]);
        assert!(set.valid_review_state());
        // Same hashes do not authorize another item or another version.
        assert!(
            set.decide(original.id, neighbour.item_id, Decision::Accept, human(10))
                .is_err()
        );
        set.decide(original.id, item, Decision::Accept, human(10))
            .unwrap();
        let accepted = set.0[0].clone();
        assert!(accepted.active);
        assert_eq!(accepted.status, ReturnStatus::Accepted);
        set.decide(replacement.id, item, Decision::Reject, human(20))
            .unwrap();
        assert_eq!(set.0[0], accepted);
        assert_eq!(set.0[1].status, ReturnStatus::Rejected);
        let rejected = set.0[1].clone();
        assert!(
            set.decide(replacement.id, item, Decision::Accept, human(25))
                .is_err()
        );
        set.decide(alternative.id, item, Decision::Accept, human(30))
            .unwrap();
        let mut historical = accepted.clone();
        historical.active = false;
        assert_eq!(set.0[0], historical);
        assert_eq!(set.0[1], rejected);
        assert_eq!(set.0[3], neighbour);
        assert!(set.0[2].active);
        assert!(set.valid_review_state());
        let restored: SharedGeometryReturns = serde_json::from_value(set.summary()).unwrap();
        assert_eq!(restored, set);

        // Old #22 rows parse with no human stroke/current flag. A malformed
        // decision or two current pointers cannot be read as accepted.
        let pending = serde_json::to_value(&original).unwrap();
        assert!(pending.get("active").is_none() && pending.get("review").is_none());
        assert_eq!(
            serde_json::from_value::<GeometryReturn>(pending).unwrap(),
            original
        );
        for (location, key, value) in [
            (0, "active", json!(true)),
            (2, "active", json!(false)),
            (2, "review", Value::Null),
            (3, "review", json!(human(40))),
            (1, "active", json!(true)),
            (1, "review", json!(human(0))),
        ] {
            let mut bad = set.summary();
            bad[location][key] = value;
            assert!(
                !serde_json::from_value::<SharedGeometryReturns>(bad)
                    .unwrap()
                    .valid_review_state(),
                "{location}.{key}"
            );
        }
    }
}
