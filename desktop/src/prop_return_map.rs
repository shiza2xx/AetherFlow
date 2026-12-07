//! Read-only preview of an exported manual Prop batch's fixed return slots.
use crate::{
    asset_jobs,
    assets_catalog::{self, Catalog},
    projects,
    prop_batches::{Batch, Member},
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
}

pub struct Scan {
    pub batch: Batch,
    pub folder: PathBuf,
    pub rows: Vec<Row>,
}

fn read_record(root: &Path, path: &Path) -> Result<Value, String> {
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
    serde_json::from_slice(&bytes).map_err(|_| "Invalid JSON manifest.".into())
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
    let map = read_record(&package, map_file)?;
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
        };
        row.state = match member.resolve(&catalog) {
            Ok((card, job)) => {
                row.asset_name.clone_from(&card.name);
                row.job_title.clone_from(&job.title);
                scan_row(
                    root,
                    project,
                    &package,
                    member,
                    job,
                    record,
                    &sub,
                    &row.relative_return,
                    &mut bytes_seen,
                )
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
    if load_catalog()? != catalog || read_record(&package, map_file)? != map {
        return Err("The batch changed during the scan. Check it again.".into());
    }
    Ok(Scan {
        batch: expected.clone(),
        folder: package,
        rows,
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
) -> State {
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
        return State::Invalid(
            "The map row does not match the saved card, job, hashes or fixed paths.".into(),
        );
    }
    let Ok(handoff) = read_record(package, &handoff_path) else {
        return State::Invalid("The card's handoff.json is missing or unsafe.".into());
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
        return State::Invalid(
            "The card's handoff.json belongs to a different source or job.".into(),
        );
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
        return State::Invalid(
            "The original in the packet is missing, unsafe or no longer matches its saved SHA-256."
                .into(),
        );
    }

    let review = match asset_jobs::load_review(root, &m.asset_id) {
        Ok(r) => r,
        Err(_) => return State::Blocked("The target card review cannot be read.".into()),
    };
    if let Err(why) = asset_jobs::check_baseline(&review, &m.baseline_sha256) {
        return State::Blocked(why);
    }
    if asset_jobs::check_reference(root, &job.reference).is_err()
        || asset_jobs::verify_target_bytes(root, &m.asset_id, &m.baseline_sha256).is_err()
    {
        return State::Blocked(
            "The project's saved reference or Current file did not verify.".into(),
        );
    }
    match projects::checked(package, model) {
        Ok(None) => return State::Missing,
        Ok(Some(metadata)) if metadata.is_file() => (),
        _ => return State::Invalid("The return slot is not a regular file or is linked.".into()),
    }
    let Ok(file) = projects::open_regular_member(package, model) else {
        return State::Invalid("The returned GLB is linked or unreadable.".into());
    };
    let Ok(metadata) = file.metadata() else {
        return State::Invalid("Could not inspect the returned GLB.".into());
    };
    let len = metadata.len();
    if len == 0 || len > MAX_RETURN || seen.saturating_add(len) > MAX_RETURNS {
        return State::Invalid("Return exceeds the GLB or total scan size limit.".into());
    }
    *seen += len;
    let scene = match asset_jobs::load_static_return(package.join(model), file) {
        Ok(scene) => scene,
        Err(_) => return State::Invalid("Expected a readable self-contained static GLB.".into()),
    };
    if scene.bytes.len() as u64 != len {
        return State::Invalid("The GLB changed size during the scan.".into());
    }
    let sha256 = format!("{:x}", Sha256::digest(scene.bytes.as_slice()));
    if sha256 == m.baseline_sha256 {
        return State::Blocked("The returned GLB is identical to Current.".into());
    }
    if asset_jobs::load_review(root, &m.asset_id).ok().as_ref() != Some(&review) {
        return State::Blocked("Target review changed during the scan. Check again.".into());
    }
    State::Ready {
        sha256,
        triangles: scene.triangles,
    }
}
