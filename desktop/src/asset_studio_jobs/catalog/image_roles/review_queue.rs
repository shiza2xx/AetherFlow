//! One exact pending image decision at a time, independent of generator state.
//! The queue is a read-only snapshot; only a human decision edits the Book.
use super::{depth_request, request, *};
use std::collections::BTreeMap;

pub(super) const CHANGED: &str =
    "The pending image or its exact inputs changed. Refresh the review queue.";
pub(crate) const AMBIGUOUS: &str = "More than one current candidate for this view. Review and reject an exact alternative first. Restore any damaged original before reviewing it.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Color,
    Depth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub item: Uuid,
    pub role: String,
    pub id: Uuid,
    pub(super) sha256: String,
    pub(super) lineage: String,
}

pub(crate) struct Pending {
    pub key: Key,
    pub name: String,
    pub dimensions: (u32, u32),
}

pub(crate) struct Row {
    pub pending: Pending,
    pub item_name: String,
    pub issue: Option<&'static str>,
}

pub(crate) struct Snapshot {
    pub draft: Draft,
    pub rows: Vec<Row>,
}

pub(crate) struct Visual {
    pub id: Uuid,
    pub name: String,
    pub dimensions: (u32, u32),
    pub pixels: image::RgbaImage,
}

pub(crate) struct Inspection {
    pub image: Visual,
    /// Approved color in the Color lane; the exact paired color in Depth.
    pub comparison: Option<Visual>,
    pub prior_depth: Option<Visual>,
    pub comparison_issue: Option<&'static str>,
    pub ticket: Ticket,
}

pub(crate) struct Ticket {
    root: PathBuf,
    project: String,
    draft: Draft,
    lane: Lane,
    pub key: Key,
    pub accepts: bool,
    reads: projects::DeliveryReads,
}

fn require(draft: &Draft) -> R<()> {
    if draft.stage != Stage::Images || draft.image_generation_mode != ImageMode::Manual {
        return Err("Open Manual Images before reviewing image candidates.".into());
    }
    require_images_catalog(draft)
}

fn role_order(role: &str) -> u8 {
    match role.rsplit_once(':').map(|(_, view)| view) {
        Some("front") => 0,
        Some("back") => 1,
        Some("side") => 2,
        Some("top") => 3,
        _ => u8::MAX,
    }
}

/// Read one exact saved job (not a name or the active/nearest candidate).
/// Only compute lineage for roles with saved Pending records; decode no image
/// candidates here. Unavailable and earlier records remain visible.
pub(crate) fn list(root: &Path, project: &str, id: &str, lane: Lane) -> R<Snapshot> {
    let (snapshot, _) = projects::capture_project_reads(root, || {
        check_project(root, project)?;
        let book = Book::load(root)?;
        let draft = book
            .drafts
            .into_iter()
            .find(|r| r.id == id)
            .ok_or(CHANGED)?;
        require(&draft)?;
        let plan = request::verified_inputs(root, &draft)?;
        let pending = match lane {
            Lane::Color => draft.color_candidates.queue_pending(),
            Lane::Depth => draft.depth_candidates.queue_pending(),
        };
        let mut slots: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for row in pending {
            slots
                .entry((row.key.item, row.key.role.clone()))
                .or_default()
                .push(row);
        }
        let mut rows = Vec::new();
        for req in requirements(&draft) {
            let mut roles = match lane {
                Lane::Color => req.color_roles,
                Lane::Depth => req.required_depth_roles,
            };
            roles.sort_by_key(|r| role_order(r));
            for role in roles {
                let Some(mut pending) = slots.remove(&(req.item_id, role.clone())) else {
                    continue;
                };
                pending.sort_by_key(|r| r.key.id);
                let lineage = current_lineage(
                    root,
                    project,
                    &draft,
                    plan.as_deref(),
                    lane,
                    req.item_id,
                    &role,
                )?;
                for pending in pending {
                    let issue = match lineage.as_deref() {
                        None => Some("No current accepted color for this exact depth view."),
                        Some(value) if value != pending.key.lineage => {
                            Some("This pending candidate was prepared for earlier inputs.")
                        }
                        _ => None,
                    };
                    rows.push(Row {
                        pending,
                        item_name: req.name.clone(),
                        issue,
                    });
                }
            }
        }
        for ((item, _), mut list) in slots {
            list.sort_by_key(|r| r.key.id);
            let name = retained_items(&draft)
                .iter()
                .find(|row| row.id == Some(item))
                .map_or_else(|| "Earlier master".to_string(), |row| row.name.clone());
            rows.extend(list.into_iter().map(|pending| Row {
                pending,
                item_name: name.clone(),
                issue: Some("This master or view is no longer required by the accepted catalog."),
            }));
        }
        Ok(Snapshot { draft, rows })
    })?;
    Ok(snapshot)
}

fn current_lineage(
    root: &Path,
    project: &str,
    draft: &Draft,
    plan: Option<&str>,
    lane: Lane,
    item: Uuid,
    role: &str,
) -> R<Option<String>> {
    let color_role = match lane {
        Lane::Color => role.to_string(),
        Lane::Depth => format!("image:{}", role.strip_prefix("depth:").ok_or(CHANGED)?),
    };
    if lane == Lane::Depth
        && !retained_items(draft).iter().any(|master| {
            master.id == Some(item)
                && master
                    .views
                    .iter()
                    .any(|view| color_role == super::color_role(master, *view))
        })
    {
        return Ok(None);
    }
    let paired = request::render_with_plan(
        root,
        project,
        draft,
        request::Target {
            item_id: item,
            role: color_role.clone(),
        },
        plan,
    )?;
    if lane == Lane::Color {
        return Ok(Some(paired.color_context_sha256));
    }
    let Some(color) = draft
        .color_candidates
        .queue_accepted_pin(root, &draft.id, &paired)
    else {
        return Ok(None);
    };
    depth_request::binding(
        project,
        draft,
        &depth_request::Target {
            item_id: item,
            role: role.into(),
        },
        &color_role,
        &color,
    )
    .map(|(_, lineage)| Some(lineage))
}

/// A checked rendering of only the explicitly selected pending ID. The
/// comparison is never another Pending and depth requires the real paired color.
pub(crate) fn inspect(
    root: &Path,
    project: &str,
    expected: &Draft,
    lane: Lane,
    key: &Key,
) -> R<Inspection> {
    let ((image, comparison, prior_depth, comparison_issue, count), reads) =
        projects::capture_project_reads(root, || {
            request::check_expected_read(root, project, expected)?;
            require(expected)?;
            let draft = expected;
            match lane {
                Lane::Color => {
                    let shown = request::render(
                        root,
                        project,
                        draft,
                        request::Target {
                            item_id: key.item,
                            role: key.role.clone(),
                        },
                    )?;
                    let (i, count) = draft.color_candidates.queue_index(&shown, key)?;
                    let candidate = draft.color_candidates.queue_visual(root, &draft.id, i)?;
                    let (accepted, note) = match draft
                        .color_candidates
                        .queue_comparison(root, &draft.id, &shown)
                    {
                        Ok(image) => (image, None),
                        Err(_) => (
                            None,
                            Some(
                                "The current accepted color could not be verified for comparison.",
                            ),
                        ),
                    };
                    Ok((candidate, accepted, None, note, count))
                }
                Lane::Depth => {
                    let shown = depth_request::render(
                        root,
                        project,
                        draft,
                        depth_request::Target {
                            item_id: key.item,
                            role: key.role.clone(),
                        },
                    )?;
                    let (i, count) = draft.depth_candidates.queue_index(&shown, key)?;
                    let candidate = draft.depth_candidates.queue_visual(root, &draft.id, i)?;
                    let paired = Visual {
                        id: shown.color.id,
                        name: shown.color.name.clone(),
                        dimensions: (shown.color.width, shown.color.height),
                        pixels: shown.color.verified_thumbnail(root)?,
                    };
                    let (prior, note) = match draft
                        .depth_candidates
                        .queue_comparison(root, &draft.id, &shown)
                    {
                        Ok(image) => (image, None),
                        Err(_) => (
                            None,
                            Some(
                                "The current accepted depth could not be verified for comparison.",
                            ),
                        ),
                    };
                    Ok((candidate, Some(paired), prior, note, count))
                }
            }
        })?;
    Ok(Inspection {
        image,
        comparison,
        prior_depth,
        comparison_issue,
        ticket: Ticket {
            root: root.into(),
            project: project.into(),
            draft: expected.clone(),
            lane,
            key: key.clone(),
            accepts: count == 1,
            reads,
        },
    })
}

impl Ticket {
    /// Discard a delayed rendering if its exact original, inputs, or Book
    /// were replaced since the worker decoded it.
    pub(crate) fn still_shown(&self, root: &Path, project: &str) -> R<()> {
        if self.root != root || self.project != project {
            return Err(CHANGED.into());
        }
        self.reads.recheck(root).map_err(|_| CHANGED.into())
    }
}

/// Re-acquire the ordinary decision lease, reverify the selected payload and
/// exact source/plan/pair, and never resolve a different record by recency.
pub(crate) fn decide(root: &Path, project: &str, shown: &Ticket, decision: Decision) -> R<Draft> {
    shown.still_shown(root, project)?;
    if matches!(decision, Decision::Accept) && !shown.accepts {
        return Err(AMBIGUOUS.into());
    }
    let mut scoped = request::lock_expected(root, project, &shown.draft)?;
    let draft = scoped.draft_mut();
    let key = &shown.key;
    let ((i, count), rechecked) = projects::capture_project_reads(root, || {
        check_project(root, project)?;
        require(draft)?;
        let selected = match shown.lane {
            Lane::Color => {
                let context = request::render(
                    root,
                    project,
                    draft,
                    request::Target {
                        item_id: key.item,
                        role: key.role.clone(),
                    },
                )?;
                let selected = draft.color_candidates.queue_index(&context, key)?;
                draft
                    .color_candidates
                    .queue_visual(root, &draft.id, selected.0)?;
                selected
            }
            Lane::Depth => {
                let context = depth_request::render(
                    root,
                    project,
                    draft,
                    depth_request::Target {
                        item_id: key.item,
                        role: key.role.clone(),
                    },
                )?;
                let selected = draft.depth_candidates.queue_index(&context, key)?;
                draft
                    .depth_candidates
                    .queue_visual(root, &draft.id, selected.0)?;
                selected
            }
        };
        request::check_expected_read(root, project, &shown.draft)?;
        Ok(selected)
    })?;
    if matches!(decision, Decision::Accept) && count != 1 {
        return Err(AMBIGUOUS.into());
    }
    match shown.lane {
        Lane::Color => candidate::apply_review(draft, i, decision)?,
        Lane::Depth => depth_candidate::apply_review(draft, i, decision)?,
    }
    let saved = draft.clone();
    shown.still_shown(root, project)?;
    rechecked.recheck(root).map_err(|_| CHANGED)?;
    scoped.save(root, project)?;
    Ok(saved)
}

#[cfg(test)]
#[path = "review_queue_tests.rs"]
mod tests;
