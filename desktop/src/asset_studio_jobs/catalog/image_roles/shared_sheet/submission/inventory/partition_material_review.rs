//! Local human-only review of the sealed material preview for one shared prop.
//! The original model, sealed FBX and material evidence never change here.
use super::super::texture_handoff::Live;
use super::*;

const REOPEN: &str = "The selected material or its inputs changed. Reopen Geometry.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MaterialReviewKey {
    pub(crate) id: Uuid,
    pub(crate) status: ReturnStatus,
    pub(crate) faces: u64,
    item_id: Uuid,
    source_id: Uuid,
    source_sha256: String,
    baseline_id: Uuid,
    baseline_sha256: String,
    preview_sha256: String,
    receipt_sha256: String,
    lineage_sha256: String,
    active: bool,
    revision: u64,
}

pub(crate) struct MaterialReviewRow {
    pub(crate) item_id: Uuid,
    pub(crate) name: String,
    pub(crate) pending: Option<MaterialReviewKey>,
    pub(crate) accepted: Option<MaterialReviewKey>,
    pub(crate) earlier: usize,
    pub(crate) rejected: usize,
    pub(crate) next: &'static str,
    pub(crate) intake: Option<MaterialIntakeKey>,
    pub(crate) ready_for_handoff: bool,
}

pub(crate) struct MaterialPreview {
    pub(crate) name: String,
    pub(crate) scene: glb::Scene,
    pub(crate) front_id: Uuid,
    pub(crate) front_sha256: String,
    pub(crate) warnings: Vec<&'static str>,
}

impl MaterialReturn {
    fn key(&self, revision: u64) -> MaterialReviewKey {
        MaterialReviewKey {
            id: self.id,
            status: self.status,
            faces: self.summary.faces(),
            item_id: self.item_id,
            source_id: self.source_id,
            source_sha256: self.source_sha256.clone(),
            baseline_id: self.baseline_candidate_id,
            baseline_sha256: self.baseline_sha256.clone(),
            preview_sha256: self.preview.sha256.clone(),
            receipt_sha256: self.receipt.sha256.clone(),
            lineage_sha256: self.lineage_sha256.clone(),
            active: self.active,
            revision,
        }
    }
}

/// Populate selectors outside painting. Cache the verified partition for
/// several props from the same operation; opening/deciding validates all of
/// the selected payloads separately, not every candidate on list refresh.
pub(crate) fn material_review_rows(
    root: &Path,
    project: &str,
    expected: &Draft,
) -> R<Vec<MaterialReviewRow>> {
    if expected.stage != Stage::Geometry
        || !retained_items(expected)
            .iter()
            .any(|i| i.route == Route::SharedProp)
    {
        return Ok(Vec::new());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let rev = revision(expected, project, b"workflow");
    let draft = geometry(&book, project, &expected.id, rev).map_err(|_| REOPEN)?;
    if draft != expected {
        return Err(REOPEN.into());
    }
    let mut live = Live::new(root, project, &book, draft).ok();
    let mut rows = Vec::new();
    for item in retained_items(draft)
        .iter()
        .filter(|i| i.route == Route::SharedProp)
    {
        let Some(item_id) = item.id else {
            continue;
        };
        let versions: Vec<_> = draft
            .shared_material_returns
            .0
            .iter()
            .filter(|r| r.item_id == item_id)
            .collect();
        let has_accepted = draft
            .shared_geometry_returns
            .0
            .iter()
            .any(|v| v.item_id == item_id && v.active);
        let group = if has_accepted {
            live.as_mut()
                .and_then(|live| live.material_group(item_id).ok())
                .map(|(g, _)| g)
        } else {
            None
        };
        let mut row = MaterialReviewRow {
            item_id,
            name: item.name.clone(),
            pending: None,
            accepted: None,
            earlier: 0,
            rejected: 0,
            intake: None,
            ready_for_handoff: group.is_some(),
            next: if group.is_some() {
                "Choose or drop one textured GLB, FBX, OBJ or ZIP."
            } else {
                "Accept the separated model and original color Front first."
            },
        };
        for candidate in versions {
            if candidate.status == ReturnStatus::Rejected {
                row.rejected += 1;
                continue;
            }
            let current = group.as_ref().is_some_and(|g| {
                book.shared_material_sources.0.iter().any(|s| {
                    s.id == candidate.source_id
                        && s.job_id == draft.id
                        && candidate.matches_source(s)
                        && s.binding == *g
                })
            });
            if current && candidate.reviewable_or_current() {
                if candidate.active {
                    row.accepted = Some(candidate.key(rev));
                } else {
                    row.pending = Some(candidate.key(rev));
                }
            } else {
                row.earlier += 1;
            }
        }
        if row.pending.is_none()
            && row.accepted.is_none()
            && let Some(group) = group
        {
            row.intake = Some(MaterialIntakeKey {
                item: item_id,
                revision: rev,
                lineage: group.fingerprint()?,
            });
        }
        rows.push(row);
    }
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(REOPEN.into());
    }
    Ok(rows)
}

struct Bound<'a> {
    draft: &'a Draft,
    candidate: &'a MaterialReturn,
    source: &'a SourceRecord,
}

fn bound<'a>(
    root: &Path,
    project: &str,
    book: &'a Book,
    expected: &Draft,
    key: &MaterialReviewKey,
) -> R<Bound<'a>> {
    let draft = geometry(book, project, &expected.id, key.revision).map_err(|_| REOPEN)?;
    if draft != expected {
        return Err(REOPEN.into());
    }
    let candidate = draft
        .shared_material_returns
        .0
        .iter()
        .find(|r| r.id == key.id && r.item_id == key.item_id && r.reviewable_or_current())
        .ok_or(REOPEN)?;
    if candidate.key(key.revision) != *key {
        return Err(REOPEN.into());
    }
    if candidate.status == ReturnStatus::Pending
        && let Some(correction) = &candidate.correction
        && !draft.shared_material_returns.0.iter().any(|parent| parent.id == correction.parent_candidate_id
            && parent.item_id == candidate.item_id && parent.active && parent.status == ReturnStatus::Accepted
            && parent.lineage_sha256 == candidate.lineage_sha256 && parent.source_sha256 == correction.parent_source_sha256)
    {
        return Err(REOPEN.into());
    }
    // Same native custody used for submission, including the original GLB
    // and exact live partition+current color. The recorded proxy is distinct.
    let (source, _) =
        scoped(root, project, book, draft, key.item_id, key.source_id).map_err(|why| {
            if why == CHANGED {
                REOPEN.to_owned()
            } else {
                why
            }
        })?;
    candidate.read(root, &candidate.folder(&draft.id), draft, source)?;
    Ok(Bound {
        draft,
        candidate,
        source,
    })
}

pub(crate) fn preview_prop_material(
    root: &Path,
    project: &str,
    expected: &Draft,
    key: &MaterialReviewKey,
) -> R<MaterialPreview> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let shown = bound(root, project, &book, expected, key)?;
    let path = shown.candidate.folder(&shown.draft.id).join(PREVIEW);
    let open = || shown.candidate.preview.open(root, &path);
    let file = open()?;
    let stamp = file
        .metadata()
        .map_err(|_| "Cannot inspect the verified material preview.")?;
    let scene = glb::load_sized_verified_stream(
        PREVIEW.into(),
        file,
        shown.candidate.preview.bytes,
        &key.preview_sha256,
    )
    .map_err(|_| "The exact material preview failed verification.")?;
    // A valid compatibility warning is not proof of equal topology. Just
    // require a renderable proxy, then rebind the exact material review key.
    if scene.triangles == 0 {
        return Err("The exact material preview has no renderable triangles.".into());
    }
    let latest = Book::load(root)?;
    if latest != book {
        return Err(REOPEN.into());
    }
    let fresh = bound(root, project, &latest, expected, key)?;
    if !open()?
        .metadata()
        .is_ok_and(|after| crate::viewer_inspect::same_object(&stamp, &after))
    {
        return Err(REOPEN.into());
    }
    let (name, front_id, front_sha256) = fresh
        .source
        .binding
        .material_reference()
        .ok_or("The selected material has no original color Front identity.")?;
    check_project(root, project)?;
    Ok(MaterialPreview {
        name: name.to_owned(),
        scene,
        front_id,
        front_sha256: front_sha256.to_owned(),
        warnings: fresh.candidate.summary.review_warnings(),
    })
}

impl SharedMaterialReturns {
    fn decide(&mut self, key: &MaterialReviewKey, decision: Decision, human: HumanReview) -> R<()> {
        if !self.0.iter().any(|r| {
            r.id == key.id && r.item_id == key.item_id && r.status == ReturnStatus::Pending
        }) {
            return Err(REOPEN.into());
        }
        for row in self.0.iter_mut().filter(|r| r.item_id == key.item_id) {
            if row.id == key.id {
                row.status = match decision {
                    Decision::Accept => ReturnStatus::Accepted,
                    Decision::Reject => ReturnStatus::Rejected,
                };
                row.active = matches!(decision, Decision::Accept);
                row.review = Some(human.clone());
            } else if matches!(decision, Decision::Accept) {
                row.active = false;
            }
        }
        if !self.valid_review_state() {
            return Err("Cannot record the exact material review decision.".into());
        }
        Ok(())
    }
}

/// No Project MCP dispatcher for human authority. The native caller supplies
/// the exact active entity and painted-frame gate on Accept.
pub(crate) fn review_prop_material(
    root: &Path,
    project: &str,
    expected: &Draft,
    key: &MaterialReviewKey,
    decision: Decision,
) -> R<Draft> {
    if key.status != ReturnStatus::Pending {
        return Err("Only an exact Pending material may be reviewed.".into());
    }
    let (_lease, mut book, selected) = lock_geometry(root, project, &expected.id, key.revision)?;
    bound(root, project, &book, expected, key)?;
    if Book::load(root)? != book {
        return Err(REOPEN.into());
    }
    check_project(root, project)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .filter(|n| *n > 0)
        .ok_or("Cannot record material review time.")?;
    let row = book
        .drafts
        .iter_mut()
        .find(|d| d.id == selected.id)
        .ok_or(REOPEN)?;
    row.shared_material_returns.decide(
        key,
        decision,
        HumanReview {
            reviewed_at_unix_ms: now,
            reviewed_by: Reviewer::Human,
        },
    )?;
    let saved = row.clone();
    if !book.shared_material_sources.valid(&book) {
        return Err("Cannot persist an invalid material decision.".into());
    }
    book.save(root)?;
    Ok(saved)
}

#[cfg(test)]
#[test]
fn historical_material_decisions_do_not_block_new_pending_or_move_another_item() {
    let item = Uuid::new_v4();
    let other = Uuid::new_v4();
    let make = |item, lineage: &str| -> MaterialReturn {
        let sha = |s: &str| s.repeat(64);
        // The #25 Pending wire shape contains neither an active pointer nor
        // a human decision. It remains valid after reopening in this version.
        serde_json::from_value(json!({"id":Uuid::new_v4(),"role":"material","itemId":item,
            "sourceId":Uuid::new_v4(),"sourceSha256":sha("a"),"baselineCandidateId":Uuid::new_v4(),
            "baselineSha256":sha("b"),"lineageSha256":sha(lineage),"status":"pending",
            "receipt":{"bytes":10,"sha256":sha("c")},"preview":{"bytes":20,"sha256":sha("d")},
            "summary":{"meshCount":1,"faceCount":3,"geometryCompatible":true,"uvCompatible":true,"warnings":[]}})).unwrap()
    };
    let human = HumanReview {
        reviewed_at_unix_ms: 1,
        reviewed_by: Reviewer::Human,
    };
    let (a, b, neighbor) = (make(item, "e"), make(item, "f"), make(other, "e"));
    let mut records = SharedMaterialReturns(vec![a.clone(), b.clone(), neighbor.clone()]);
    assert!(records.valid_review_state());
    records
        .decide(&a.key(1), Decision::Accept, human.clone())
        .unwrap();
    let active = records.0[0].clone();
    assert!(active.active);
    assert!(
        records
            .decide(&active.key(2), Decision::Reject, human.clone())
            .is_err()
    );
    records
        .decide(&b.key(2), Decision::Reject, human.clone())
        .unwrap();
    assert_eq!(records.0[0], active);
    assert_eq!(records.0[2], neighbor);
    let rejected = records.0[1].clone();
    assert!(!rejected.reviewable_or_current());
    let replacement = make(item, "f");
    records.0.push(replacement.clone());
    assert!(records.valid_review_state());
    records
        .decide(&replacement.key(3), Decision::Accept, human)
        .unwrap();
    assert_eq!(records.0[0].status, ReturnStatus::Accepted);
    assert!(!records.0[0].active);
    assert_eq!(records.0[0].review, active.review);
    assert_eq!(records.0[1], rejected);
    assert_eq!(records.0[2], neighbor);
    assert!(records.0[3].active);
    assert!(records.valid_review_state());
    records.0[0].active = true;
    assert!(!records.valid_review_state());
}
