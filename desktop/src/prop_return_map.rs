//! Preview fixed return slots, then explicitly submit one verified result.
use crate::{
    asset_jobs,
    assets_catalog::{self, Catalog},
    projects,
    prop_batches::{Batch, Member},
    workspace::{PropReturn, Review},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_MAP: u64 = 128 * 1024;
const MAX_MEMBER_SOURCE: u64 = 128 * 1024 * 1024;
const MAX_RETURN: u64 = 384 * 1024 * 1024;
const MAX_RETURNS: u64 = 768 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Ready { sha256: String, triangles: usize },
    Missing,
    Invalid(String),
    Blocked(String),
}

impl State {
    pub fn label(&self) -> String {
        match self {
            Self::Ready { sha256, triangles } => format!(
                "Ready for manual review · {triangles} triangles · {}…",
                &sha256[..12]
            ),
            Self::Missing => "Missing return/model.glb".into(),
            Self::Invalid(reason) => format!("Invalid: {reason}"),
            Self::Blocked(reason) => format!("Blocked: {reason}"),
        }
    }
}

pub struct Row {
    pub member: Member,
    pub asset_name: String,
    pub job_title: String,
    pub relative_return: PathBuf,
    pub state: State,
    pinned: Option<Pinned>,
}

struct Pinned {
    review: Review,
    handoff_hash: String,
}

pub struct Scan {
    root: PathBuf,
    project: String,
    map_hash: String,
    pub batch: Batch,
    pub folder: PathBuf,
    pub rows: Vec<Row>,
}

fn read_record(root: &Path, path: &Path) -> Result<(Value, String), String> {
    let source =
        projects::open_regular_member(root, path).map_err(|_| "Manifest is missing or unsafe.")?;
    let mut bytes = vec![];
    source
        .take(MAX_MAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the manifest.")?;
    if bytes.len() as u64 > MAX_MAP {
        return Err("Manifest exceeds its size limit.".into());
    }
    let value = serde_json::from_slice(&bytes).map_err(|_| "Invalid JSON manifest.")?;
    Ok((value, format!("{:x}", Sha256::digest(&bytes))))
}

pub fn scan(root: &Path, project: &str, expected: &Batch, folder: &Path) -> Result<Scan, String> {
    let (canonical, info) = projects::inspect_project(root)?;
    if canonical != root || info.id != project {
        return Err("This batch belongs to another project.".into());
    }
    if !expected.valid() || expected.members.len() < 2 {
        return Err("Select a saved manual prop batch with at least two jobs.".into());
    }
    let package = projects::directory(folder)?;
    if projects::reserved_storage(&package) {
        return Err("Select the exported batch folder outside projects and backups.".into());
    }
    let file = Path::new(assets_catalog::INDEX);
    let load_catalog = || Catalog::from_stream(projects::open_regular_member(root, file)?);
    let catalog = load_catalog()?;
    if catalog.prop_batches.iter().find(|b| b.id == expected.id) != Some(expected) {
        return Err("The selected prop batch changed; reopen before checking returns.".into());
    }
    let map_file = Path::new("batch.json");
    let (map, map_hash) = read_record(&package, map_file)?;
    if map["format"] != 1
        || map["kind"] != "manual-prop-batch"
        || map["manualOnly"] != true
        || map["projectId"] != project
        || map["batchId"] != expected.id
    {
        return Err("This batch.json does not belong to the selected project and batch.".into());
    }
    let mapping = map["members"]
        .as_array()
        .filter(|rows| rows.len() == expected.members.len())
        .ok_or("The package member count does not match the saved batch.")?;
    let mut bytes_seen = 0u64;
    let mut rows = vec![];
    for (index, (member, record)) in expected.members.iter().zip(mapping).enumerate() {
        let sub = format!("{:02}-{}", index + 1, member.asset_id);
        let relative_return = Path::new(&sub).join("return").join("model.glb");
        let mut row = Row {
            member: member.clone(),
            asset_name: member.asset_id.clone(),
            job_title: member.job_id.clone(),
            relative_return,
            state: State::Missing,
            pinned: None,
        };
        row.state = match member.resolve(&catalog) {
            Ok((card, job)) => {
                row.asset_name.clone_from(&card.name);
                row.job_title.clone_from(&job.title);
                match scan_row(
                    root,
                    project,
                    &package,
                    member,
                    job,
                    record,
                    &sub,
                    &row.relative_return,
                    &mut bytes_seen,
                ) {
                    Ok((state, pinned)) => {
                        row.pinned = Some(pinned);
                        state
                    }
                    Err(state) => state,
                }
            }
            Err(error) => State::Blocked(error),
        };
        rows.push(row);
    }
    // Same physical content in two folders could be an accidental copy. We
    // can't infer identity from payload, so require a human check in this case.
    let mut counts = std::collections::BTreeMap::new();
    for row in &rows {
        if let State::Ready { sha256, .. } = &row.state {
            *counts.entry(sha256.clone()).or_insert(0_u8) += 1;
        }
    }
    for row in &mut rows {
        if let State::Ready { sha256, .. } = &row.state
            && counts.get(sha256).is_some_and(|&n| n > 1)
        {
            row.state = State::Blocked("Identical GLB bytes in more than one return slot. Confirm which file belongs to each job.".into());
        }
    }
    if load_catalog()? != catalog || read_record(&package, map_file)?.1 != map_hash {
        return Err("The batch changed during the scan. Check it again.".into());
    }
    Ok(Scan {
        root: root.into(),
        project: project.into(),
        map_hash,
        batch: expected.clone(),
        folder: package,
        rows,
    })
}

fn validate_inputs(
    root: &Path,
    project: &str,
    package: &Path,
    m: &Member,
    job: &asset_jobs::Job,
    record: &Value,
    sub: &str,
) -> Result<Pinned, State> {
    let original_name = format!("source.{}", job.reference.image.extension);
    let source = Path::new(sub).join(&original_name);
    let handoff_path = Path::new(sub).join("handoff.json");
    // All paths here come from immutable IDs and normalized file types,
    // never from batch.json strings.
    if record["assetId"] != m.asset_id
        || record["jobId"] != m.job_id
        || record["sourceSha256"] != m.source_sha256
        || record["baselineCurrentSha256"] != m.baseline_sha256
        || record["sourceFile"] != format!("{sub}/{original_name}")
        || record["handoff"] != format!("{sub}/handoff.json")
        || record["suggestedReturn"] != format!("{sub}/return/model.glb")
    {
        return Err(State::Invalid(
            "The map row does not match the saved card, job, hashes or fixed paths.".into(),
        ));
    }
    let Ok((handoff, handoff_hash)) = read_record(package, &handoff_path) else {
        return Err(State::Invalid(
            "The card's handoff.json is missing or unsafe.".into(),
        ));
    };
    if handoff["format"] != 1
        || handoff["kind"] != "manual-prop-handoff"
        || handoff["manualOnly"] != true
        || handoff["projectId"] != project
        || handoff["assetId"] != m.asset_id
        || handoff["jobId"] != m.job_id
        || handoff["baselineCurrentSha256"] != m.baseline_sha256
        || handoff["source"]["file"] != original_name
        || handoff["source"]["sha256"] != m.source_sha256
        || handoff["source"]["conceptId"] != job.reference.concept_id
        || handoff["source"]["conceptRevision"] != job.reference.concept_revision
    {
        return Err(State::Invalid(
            "The card's handoff.json belongs to a different source or job.".into(),
        ));
    }
    let source_ok = (|| {
        let f = projects::open_regular_member(package, &source)?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        if size == 0
            || size > MAX_MEMBER_SOURCE
            || handoff["source"]["bytes"].as_u64() != Some(size)
        {
            return Ok::<bool, String>(false);
        }
        Ok(projects::stream(f, std::io::sink(), size)?.1 == m.source_sha256)
    })();
    if source_ok != Ok(true) {
        return Err(State::Invalid(
            "The original in the packet is missing, unsafe or no longer matches its saved SHA-256."
                .into(),
        ));
    }

    let review = match asset_jobs::load_review(root, &m.asset_id) {
        Ok(r) => r,
        Err(_) => {
            return Err(State::Blocked(
                "The target card review cannot be read.".into(),
            ));
        }
    };
    if let Err(why) = asset_jobs::check_baseline(&review, &m.baseline_sha256) {
        return Err(State::Blocked(why));
    }
    if asset_jobs::check_reference(root, &job.reference).is_err()
        || asset_jobs::verify_target_bytes(root, &m.asset_id, &m.baseline_sha256).is_err()
    {
        return Err(State::Blocked(
            "The project's saved reference or Current file did not verify.".into(),
        ));
    }
    Ok(Pinned {
        review,
        handoff_hash,
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_row(
    root: &Path,
    project: &str,
    package: &Path,
    m: &Member,
    job: &asset_jobs::Job,
    record: &Value,
    sub: &str,
    model: &Path,
    seen: &mut u64,
) -> Result<(State, Pinned), State> {
    let pinned = validate_inputs(root, project, package, m, job, record, sub)?;
    match projects::checked(package, model) {
        Ok(None) => return Err(State::Missing),
        Ok(Some(metadata)) if metadata.is_file() => (),
        _ => {
            return Err(State::Invalid(
                "The return slot is not a regular file or is linked.".into(),
            ));
        }
    }
    let Ok(file) = projects::open_regular_member(package, model) else {
        return Err(State::Invalid(
            "The returned GLB is linked or unreadable.".into(),
        ));
    };
    let Ok(metadata) = file.metadata() else {
        return Err(State::Invalid("Could not inspect the returned GLB.".into()));
    };
    let len = metadata.len();
    if len == 0 || len > MAX_RETURN || seen.saturating_add(len) > MAX_RETURNS {
        return Err(State::Invalid(
            "Return exceeds the GLB or total scan size limit.".into(),
        ));
    }
    *seen += len;
    let scene = match asset_jobs::load_static_return(package.join(model), file) {
        Ok(scene) => scene,
        Err(_) => {
            return Err(State::Invalid(
                "Expected a readable self-contained static GLB.".into(),
            ));
        }
    };
    if scene.bytes.len() as u64 != len {
        return Err(State::Invalid(
            "The GLB changed size during the scan.".into(),
        ));
    }
    let sha256 = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    if sha256 == m.baseline_sha256 {
        return Err(State::Blocked(
            "The returned GLB is identical to Current.".into(),
        ));
    }
    if asset_jobs::load_review(root, &m.asset_id).ok().as_ref() != Some(&pinned.review) {
        return Err(State::Blocked(
            "Target review changed during the scan. Check again.".into(),
        ));
    }
    Ok((
        State::Ready {
            sha256,
            triangles: scene.triangles,
        },
        pinned,
    ))
}

impl Scan {
    /// Confirm only a Ready row from the exact previous scan.
    pub fn submit(
        &self,
        root: &Path,
        project: &str,
        index: usize,
    ) -> Result<(Review, crate::glb::Scene), String> {
        let (canonical, info) = projects::inspect_project(root)?;
        if canonical != root || root != self.root || info.id != project || project != self.project {
            return Err("This scanned return belongs to another project.".into());
        }
        let row = self.rows.get(index).ok_or("Select a scanned return row.")?;
        let (State::Ready { sha256, .. }, Some(pinned)) = (&row.state, &row.pinned) else {
            return Err("Only a Ready row can be submitted.".into());
        };
        let package = projects::directory(&self.folder)?;
        if package != self.folder || projects::reserved_storage(&package) {
            return Err("The scanned package folder changed. Check it again.".into());
        }
        let catalog = Catalog::from_stream(projects::open_regular_member(
            root,
            Path::new(assets_catalog::INDEX),
        )?)?;
        if catalog.prop_batches.iter().find(|b| b.id == self.batch.id) != Some(&self.batch) {
            return Err("The saved batch changed. Check the return folder again.".into());
        }
        let member = &row.member;
        let (card, job) = member.resolve(&catalog)?;
        let map_file = Path::new("batch.json");
        let (map, hash) = read_record(&package, map_file)?;
        if hash != self.map_hash {
            return Err("The batch map changed after the scan. Check it again.".into());
        }
        let sub = format!("{:02}-{}", index + 1, member.asset_id);
        let source = projects::open_regular_member(&package, &row.relative_return)?;
        let size = source.metadata().map_err(|e| e.to_string())?.len();
        if size == 0 || size > MAX_RETURN {
            return Err("Return exceeds its GLB size limit.".into());
        }
        // Verify before parsing; the verified byte buffer also feeds the writer.
        let scene = asset_jobs::load_verified_static_return(
            package.join(&row.relative_return),
            source,
            sha256,
        )
        .map_err(|error| {
            if error.contains("SHA-256") {
                "The returned GLB changed after the scan. Check it again.".into()
            } else {
                error
            }
        })?;
        // A newly placed sibling can make the selection ambiguous. Hash only:
        // no sibling decoding or Review mutation, even when its status changed.
        let mut total = size;
        for sibling in self.rows.iter().filter(|r| r.member != *member) {
            let Some(m) = projects::checked(&package, &sibling.relative_return)? else {
                continue;
            };
            let size = m.len();
            total = total.saturating_add(size);
            if size > MAX_RETURN || total > MAX_RETURNS {
                return Err("The return folders exceed the verification size limit.".into());
            }
            let file = projects::open_regular_member(&package, &sibling.relative_return)?;
            if projects::stream(file, std::io::sink(), size)?.1 == *sha256 {
                return Err(
                    "Identical GLB bytes in more than one return slot. Check the files again."
                        .into(),
                );
            }
        }
        let _catalog_lock = catalog.lock(root)?;
        // Recheck the approved map and live inputs before writing any revision.
        if read_record(&package, map_file)?.1 != self.map_hash {
            return Err("The batch map changed after the scan. Check it again.".into());
        }
        let now = validate_inputs(
            root,
            project,
            &package,
            member,
            job,
            &map["members"][index],
            &sub,
        )
        .map_err(|state| state.label())?;
        if now.handoff_hash != pinned.handoff_hash || now.review != pinned.review {
            return Err(
                "The handoff or target review changed after the scan. Check it again.".into(),
            );
        }
        let origin = PropReturn {
            project_id: project.into(),
            asset_id: member.asset_id.clone(),
            job_id: member.job_id.clone(),
            source_sha256: member.source_sha256.clone(),
            baseline_sha256: member.baseline_sha256.clone(),
        };
        // This takes the per-card Review lock and rejects concurrent changes.
        let next =
            now.review
                .stage_prop_candidate(&card.path(root), &scene.name, &scene.bytes, origin)?;
        Ok((next, scene))
    }
}
