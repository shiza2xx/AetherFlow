//! Prepare one explicit batch without changing any accepted source or review state.
use super::*;
use super::super::normalize::{self, Rect};
use serde_json::Number;

type Labels = BTreeMap<String, [Number; 2]>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Proof {
    pub(super) source_candidate_id: Uuid,
    source_sha256: String,
    source_bounds: Rect,
    rect: Rect,
    padding: u32,
    landmarks: Labels,
    batch_fingerprint: String,
}

impl Proof {
    pub(super) fn matches(&self, row: &Record, source: &Record) -> bool {
        let inset = self.padding.saturating_mul(2);
        let x = self.rect.x;
        let y = self.rect.y;
        row.format == Format::Png && row.crop.is_none() && row.inherited_from.is_none()
            && source.status == Status::Accepted && source.target == row.target
            && source.context_sha256 == row.context_sha256 && self.source_sha256 == source.sha256
            && crate::characters::valid_digest(&self.batch_fingerprint)
            && self.source_bounds.fits(source.width, source.height)
            && (128..=4096).contains(&row.width) && (128..=4096).contains(&row.height)
            && inset < row.width.min(row.height) && x >= self.padding && y >= self.padding
            && self.rect.fits(row.width - self.padding, row.height - self.padding)
            && x == (row.width - self.rect.width) / 2 && y == (row.height - self.rect.height) / 2
            && labels(&self.landmarks, source.width, source.height).is_ok()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct View {
    role: String,
    source_artifact_id: Uuid,
    expected_source_sha256: String,
    bounds: Rect,
    #[serde(default)]
    landmarks: Labels,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    id: String,
    expected_revision: u64,
    mode: String,
    item_id: Uuid,
    #[serde(default = "axis")]
    width: u32,
    #[serde(default = "axis")]
    height: u32,
    #[serde(default = "inset")]
    padding: u32,
    views: Vec<View>,
}

fn axis() -> u32 { 1024 }
fn inset() -> u32 { 64 }

fn labels(values: &Labels, width: u32, height: u32) -> R<normalize::Landmarks> {
    let labels = values.iter().map(|(key, value)| {
        (key.clone(), [value[0].as_f64().unwrap_or(f64::NAN), value[1].as_f64().unwrap_or(f64::NAN)])
    }).collect();
    normalize::validate_landmarks(&labels, width, height)?;
    Ok(labels)
}

fn publish(
    root: &Path,
    files: &[(PathBuf, Vec<u8>)],
    commit: &mut dyn FnMut() -> R<Value>,
) -> R<Value> {
    let Some(((path, bytes), rest)) = files.split_first() else { return commit(); };
    with_candidate_file(root, path, bytes, || publish(root, rest, commit))
}

pub(crate) fn prepare(root: &Path, project: &str, req: Request) -> R<Value> {
    if req.project_id != project || req.mode != "normalize" || req.item_id.is_nil() {
        return Err("Supply the exact project, Images item and normalization mode.".into());
    }
    let expected = open_drafts(root, project)?.into_iter().find(|row| row.id == req.id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(&expected, project, b"workflow") != req.expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    if expected.stage != Stage::Images {
        return Err("Open the Images stage before preparing normalized views.".into());
    }
    if req.views.is_empty() || req.views.len() > normalize::MAX_VIEWS {
        return Err("Specify one to six explicit accepted Color views.".into());
    }
    let bounds: Vec<_> = req.views.iter().map(|view| view.bounds).collect();
    let placed = normalize::layout(req.width, req.height, req.padding, &bounds)?;
    let mut scoped = Vec::new();
    let mut unique = HashSet::new();
    let mut input_pixels = 0u64;
    for view in &req.views {
        if !unique.insert(view.role.as_str()) || view.source_artifact_id.is_nil()
            || !crate::characters::valid_digest(&view.expected_source_sha256)
        {
            return Err("Supply unique roles and exact accepted Color candidate IDs and SHA-256 values.".into());
        }
        let target = Target { item_id: req.item_id, role: view.role.clone() };
        let shown = request::render(root, project, &expected, target)?;
        let source = expected.color_candidates.checked_accepted(root, &expected.id, &shown)?;
        if source.id != view.source_artifact_id || source.sha256 != view.expected_source_sha256 {
            return Err("A normalization source is not the current accepted Color for its exact item and role.".into());
        }
        if !view.bounds.fits(source.width, source.height) {
            return Err("A normalization rectangle lies outside its accepted Color source.".into());
        }
        let landmarks = labels(&view.landmarks, source.width, source.height)?;
        input_pixels += source.width as u64 * source.height as u64;
        if input_pixels > 32_000_000 {
            return Err("Normalization inputs exceed the total pixel limit.".into());
        }
        scoped.push((shown, source, landmarks));
    }
    let warning_inputs: Vec<_> = req.views.iter().zip(&scoped)
        .map(|(view, (_, _, landmarks))| (view.role.as_str(), view.bounds, landmarks)).collect();
    let warnings = normalize::warnings(&warning_inputs);
    let fingerprint = serde_json::to_vec(&json!({
        "workflowId":expected.workflow_id,"itemId":req.item_id,"canvas":[req.width,req.height],
        "padding":req.padding,"views":req.views,
        "colorContexts":scoped.iter().map(|(shown,_,_)|shown.color_context_sha256.as_str()).collect::<Vec<_>>(),
    })).map_err(|error| error.to_string())?;
    let fingerprint = format!("{:x}", Sha256::digest(&fingerprint));
    let mut locked = request::lock_expected(root, project, &expected)?;
    let draft = locked.draft_mut();
    let mut records = Vec::new();
    let mut files = Vec::new();
    let mut output_bytes = 0usize;
    for ((view, (shown, source, _)), rect) in req.views.iter().zip(&scoped).zip(placed) {
        if draft.color_candidates.0.iter().any(|r| {
            r.target == shown.target && r.context_sha256 == shown.color_context_sha256
                && r.status == Status::Pending
        }) {
            return Err("Review the existing pending Color views before preparing this normalization batch.".into());
        }
        let pixels = source.verified_pixels(root)?.into_rgba8();
        let image = normalize::raster(&pixels, view.bounds, req.width, req.height, rect)?;
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image).write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| format!("Could not encode the normalized image: {error}"))?;
        let png = png.into_inner();
        output_bytes += png.len();
        if output_bytes > 96 * 1024 * 1024 {
            return Err("Normalization output exceeds the total encoded byte limit.".into());
        }
        let proof = Proof {
            source_candidate_id: source.id,
            source_sha256: source.sha256.clone(),
            source_bounds: view.bounds,
            rect,
            padding: req.padding,
            landmarks: view.landmarks.clone(),
            batch_fingerprint: fingerprint.clone(),
        };
        let row = Record {
            id: Uuid::new_v4(), target: shown.target.clone(),
            sha256: format!("{:x}", Sha256::digest(&png)),
            context_sha256: shown.color_context_sha256.clone(),
            format: Format::Png, name: "Normalized color.png".into(), width: req.width, height: req.height,
            bytes: png.len() as u64, status: Status::Pending, review: None, active: false,
            inherited_from: None, crop: None, normalization: Some(proof),
        };
        if !row.valid() || draft.color_candidates.0.iter().any(|old| {
            old.target == row.target && old.context_sha256 == row.context_sha256 && old.sha256 == row.sha256
        }) {
            return Err("A normalized view already exists or exceeds its storage limits. No views added.".into());
        }
        files.push((row.path(&draft.id), png));
        records.push(row);
    }
    let mut commit = || {
        let draft = locked.draft_mut();
        let mut views = Vec::new();
        for (row, (shown, source, _)) in records.iter().zip(&scoped) {
            row.read_preview(root, &draft.id)?;
            source.verify_original_bytes(root)?;
            if &request::render(root, project, draft, shown.target.clone())? != shown {
                return Err("The color inputs changed before saving the normalization batch.".into());
            }
            views.push(json!({"role":row.target.role,"candidateId":row.id,
                              "sha256":row.sha256,"normalization":row.normalization}));
        }
        draft.color_candidates.0.extend(records.iter().cloned());
        let reply = json!({"projectId":project,"jobId":draft.id,"itemId":req.item_id,
            "workflowRevision":revision(draft,project,b"workflow"),"batchFingerprint":fingerprint,
            "status":"pending","width":req.width,"height":req.height,"padding":req.padding,
            "views":views,"warnings":warnings});
        locked.save(root, project)?;
        Ok(reply)
    };
    publish(root, &files, &mut commit)
}
