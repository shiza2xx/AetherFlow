//! Read-only MCP projection of native manual jobs, never a production runner.
use crate::{
    asset_jobs::{self, Job},
    assets_catalog::{self, Asset, Catalog, Kind},
    projects,
    workspace::{Review, Slot},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

pub const CONTRACT: &str = "native_manual_prop_v1";

fn catalog(root: &Path) -> Result<Catalog, String> {
    let path = Path::new(assets_catalog::INDEX);
    let status =
        projects::checked(root, path).map_err(|_| "Cannot inspect scoped asset catalog.")?;
    if status.is_none() {
        return Ok(Catalog::default());
    }
    let file = projects::open_regular_member(root, path)
        .map_err(|_| "Cannot open scoped asset catalog.")?;
    Catalog::from_stream(file).map_err(|_| "Invalid scoped asset catalog.".into())
}

pub fn list(
    root: &Path,
    project: &str,
    asset_id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Value, String> {
    let cats = catalog(root)?;
    if let Some(id) = asset_id
        && (!assets_catalog::valid_id(id) || cats.get(id).is_none())
    {
        return Err("Exact assetId not found in this project.".into());
    }
    let mut entries = cats
        .entries
        .iter()
        .filter(|a| asset_id.is_none_or(|id| id == a.id))
        .flat_map(|a| a.prop_jobs.iter().map(move |j| (a, j)))
        .filter(|(a, j)| {
            query.is_empty()
                || [
                    a.id.as_str(),
                    a.name.as_str(),
                    j.id.as_str(),
                    j.title.as_str(),
                ]
                .into_iter()
                .any(|text| text.to_lowercase().contains(query))
        });
    let mut rows = Vec::new();
    for (a, job) in entries.by_ref().skip(offset).take(limit) {
        rows.push(json!({
            "id": job.id, "title": job.title, "assetId": a.id, "assetName": a.name,
            "sourceSha256": job.reference.image.sha256, "baselineSha256": job.baseline_sha256,
        }));
    }
    let next = entries.next().map(|_| offset.saturating_add(rows.len()));
    Ok(json!({
        "contract": CONTRACT, "projectId": project, "jobs": rows,
        "pagination": {"offset": offset, "limit": limit, "nextOffset": next},
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Check {
    member: &'static str,
    sha256: String,
    verified: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    NotProp,
    MissingCurrent,
    ChangedCurrent,
    Ready,
    OwnCandidate,
    OtherCandidate,
    Current,
}

impl State {
    fn for_job(card: &Asset, job: &Job, review: &Review) -> Self {
        if card.kind != Kind::Prop {
            return Self::NotProp;
        }
        let Some(current) = &review.current else {
            return Self::MissingCurrent;
        };
        if let Some(candidate) = &review.candidate {
            return if job.matches_revision(&card.id, candidate) {
                Self::OwnCandidate
            } else {
                Self::OtherCandidate
            };
        }
        if job.matches_revision(&card.id, current) {
            Self::Current
        } else if current.id() != job.baseline_sha256 {
            Self::ChangedCurrent
        } else {
            Self::Ready
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::NotProp => "not_a_prop",
            Self::MissingCurrent => "missing_current",
            Self::ChangedCurrent => "current_changed",
            Self::Ready => "awaiting_manual_return",
            Self::OwnCandidate => "candidate_pending_review",
            Self::OtherCandidate => "other_candidate_pending",
            Self::Current => "return_is_current",
        }
    }

    fn return_blocker(self) -> Option<&'static str> {
        match self {
            Self::Ready => None,
            Self::NotProp => Some("card_no_longer_prop"),
            Self::MissingCurrent => Some("current_missing"),
            Self::ChangedCurrent => Some("current_sha256_changed"),
            Self::OwnCandidate => Some("this_job_candidate_pending"),
            Self::OtherCandidate => Some("another_candidate_pending"),
            Self::Current => Some("this_job_return_is_current"),
        }
    }

    fn ui_actions(self) -> &'static [&'static str] {
        match self {
            Self::Ready => &["Export handoff", "Return GLB…"],
            Self::OwnCandidate => &["Review Candidate"],
            Self::OtherCandidate => &["Continue work"],
            Self::Current => &["Continue work"],
            _ => &[],
        }
    }
}

fn slots(card: &Asset, job: &Job, review: &Review) -> Value {
    let entry =
        |slot| {
            review.get(slot).map(|r| json!({
        "name": r.name, "sha256": r.id(), "fromThisJob": job.matches_revision(&card.id, r),
    }))
        };
    json!({ "current": entry(Slot::Current), "candidate": entry(Slot::Candidate), "previous": entry(Slot::Previous) })
}

pub fn get(
    root: &Path,
    project: &str,
    asset: &str,
    id: &str,
    validate: bool,
) -> Result<Value, String> {
    if !assets_catalog::valid_id(asset) || !asset_jobs::valid_id(id) {
        return Err("Provide an exact native assetId and prop job id.".into());
    }
    let assets = catalog(root)?;
    let card = assets
        .get(asset)
        .ok_or("Exact assetId not found in this project.")?;
    let job = card
        .prop_jobs
        .iter()
        .find(|j| j.id == id)
        .ok_or("Exact prop job not found on that card.")?;
    let review = asset_jobs::load_review(root, asset)
        .map_err(|_| "Cannot read the target card review manifest.")?;
    let state = State::for_job(card, job, &review);
    let mut blockers: Vec<_> = state.return_blocker().into_iter().collect();
    if state == State::OtherCandidate
        && review
            .current
            .as_ref()
            .is_some_and(|r| r.id() != job.baseline_sha256)
    {
        blockers.push("current_sha256_changed");
    }
    let checks = if validate {
        // Scope all reads to the remembered paths and never use caller paths.
        let mut checks: Vec<_> = job
            .reference
            .backup_files(root)
            .into_iter()
            .enumerate()
            .map(|(i, (file, sha))| Check {
                member: if i == 0 {
                    "source_original"
                } else {
                    "source_preview"
                },
                sha256: sha.into(),
                verified: asset_jobs::check_reference_member(root, &file, sha, i == 0).is_ok(),
            })
            .collect();
        for (slot, member) in [
            (Slot::Current, "current"),
            (Slot::Candidate, "candidate"),
            (Slot::Previous, "previous"),
        ] {
            if let Some(r) = review.get(slot) {
                checks.push(Check {
                    member,
                    sha256: r.id().into(),
                    verified: asset_jobs::verify_target_bytes(root, asset, r.id()).is_ok(),
                });
            }
        }
        let (actual_root, info) =
            projects::inspect_project(root).map_err(|_| "Project changed during validation.")?;
        if actual_root != root
            || info.id != project
            || catalog(root)?.get(asset) != Some(card)
            || asset_jobs::load_review(root, asset).ok().as_ref() != Some(&review)
        {
            return Err("The job or review changed during validation. Read it again.".into());
        }
        for c in checks.iter().filter(|c| !c.verified) {
            blockers.push(match c.member {
                "source_original" => "source_original_unverified",
                "source_preview" => "source_preview_unverified",
                "current" => "current_file_unverified",
                "candidate" => "candidate_file_unverified",
                _ => "previous_file_unverified",
            });
        }
        Some(checks)
    } else {
        None
    };
    let integrity = checks
        .as_ref()
        .map(|checks| checks.iter().all(|c| c.verified));
    // Keep metadata and actual integrity distinct. A bad disk member can never
    // be represented as a runnable step by the validation endpoint.
    let actions = if integrity == Some(false) {
        &[][..]
    } else {
        state.ui_actions()
    };
    Ok(json!({
        "contract": CONTRACT, "projectId": project, "assetId": card.id, "assetName": card.name,
        "job": {"id": job.id, "title": job.title, "goal": job.goal, "mode": "manual_prop",
            "source": {"conceptId": job.reference.concept_id, "conceptRevision": job.reference.concept_revision,
                "name": job.reference.image.name, "sha256": job.reference.image.sha256,
                "previewSha256": job.reference.preview_sha256},
            "baselineSha256": job.baseline_sha256},
        "state": state.key(), "review": slots(card, job, &review),
        "returnBlockers": blockers, "integrityVerified": integrity, "fileChecks": checks,
        "readyForManualReturn": integrity.map(|ok| ok && state == State::Ready),
        "uiActions": actions, "executesActions": false,
    }))
}
