//! File exactly one manual Images result from a bounded project-local inbox.
use super::*;
use std::fs::OpenOptions;

fn err(error: impl std::fmt::Display) -> String { error.to_string() }

const INBOX: &str = "production-image-inbox";
const COLOR_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Color,
    Depth,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ImageReturnTarget {
    project_id: String,
    id: String,
    item_id: Uuid,
    role: String,
    kind: Kind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageImageReturn {
    project_id: String,
    id: String,
    item_id: Uuid,
    role: String,
    kind: Kind,
    expected_revision: u64,
    expected_context_sha256: String,
    expected_sha256: String,
    relative_path: String,
}

#[derive(PartialEq, Eq)]
enum Current {
    Color(request::Preview),
    Depth(depth_request::Preview),
}

impl Current {
    fn pin(&self) -> &str {
        match self {
            Self::Color(s) => &s.color_context_sha256,
            Self::Depth(s) => &s.candidate_lineage,
        }
    }
}

fn draft(root: &Path, project: &str, target: &ImageReturnTarget) -> R<Draft> {
    if target.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    check_project(root, project)?;
    if !valid_id(&target.id) || target.role.is_empty() || target.role.len() > 80 {
        return Err("Select one valid Asset Studio draft, item and role.".into());
    }
    let book = Book::load(root)?;
    let row = book.drafts.iter().find(|d| d.id == target.id).ok_or_else(|| {
        if book.archived_drafts.iter().any(|d| d.draft.id == target.id) {
            archive::RESTORE_FIRST
        } else {
            "Asset Studio draft not found in this project."
        }
    })?;
    if row.stage != Stage::Images || row.image_generation_mode != ImageMode::Manual {
        return Err("Use Manual Images on the exact active draft.".into());
    }
    Ok(row.clone())
}

fn current(root: &Path, project: &str, draft: &Draft, target: &ImageReturnTarget) -> R<Current> {
    match target.kind {
        Kind::Color => request::prepare(
            root, project, draft, request::Target { item_id: target.item_id, role: target.role.clone() },
        ).map(Current::Color),
        Kind::Depth => depth_request::prepare(
            root, project, draft, depth_request::Target { item_id: target.item_id, role: target.role.clone() },
        ).map(Current::Depth),
    }
}

pub(crate) fn context(root: &Path, project: &str, target: ImageReturnTarget) -> R<Value> {
    let draft = draft(root, project, &target)?;
    let current = current(root, project, &draft, &target)?;
    Ok(json!({
        "commonArguments":{"projectId":project,"id":target.id,"itemId":target.item_id,
            "role":target.role,"kind":target.kind,"expectedRevision":revision(&draft,project,b"workflow"),
            "expectedContextSha256":current.pin()},
        "inbox":INBOX,"byteVerification":"notCheckedUntilFiling","reviewRequired":true,
    }))
}

fn inbox_member(path: &str, kind: Kind) -> R<&Path> {
    let base = path.strip_prefix("production-image-inbox/")
        .filter(|s| !s.is_empty() && s.len() <= 160 && s.trim() == *s
            && !s.chars().any(char::is_control) && !s.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*']))
        .ok_or("Use a single file under production-image-inbox, with no subfolders.")?;
    let ext = Path::new(base).extension().and_then(|e| e.to_str()).unwrap_or_default();
    let valid = match kind {
        Kind::Color => ["png", "jpg", "jpeg", "webp"].iter().any(|e| e.eq_ignore_ascii_case(ext)),
        Kind::Depth => ext.eq_ignore_ascii_case("png"),
    };
    if !valid {
        return Err("Use PNG/JPEG/WebP for color or a grayscale PNG for depth.".into());
    }
    Ok(Path::new(path))
}

struct Snapshot {
    _scratch: tempfile::TempDir,
    path: PathBuf,
    size: u64,
}

fn snapshot(root: &Path, member: &Path, kind: Kind, expected: &str, remaining: u64) -> R<Snapshot> {
    let file = projects::open_regular_member(root, member)
        .map_err(|_| "The inbox image is missing or not a regular project-local copy.")?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect the exact selected inbox image.")?;
    let limit = match kind {
        Kind::Color => COLOR_BYTES,
        Kind::Depth => crate::production::MAX_AI_DEPTH_BYTES,
    };
    let size = stamp.len();
    if size == 0 || size > limit {
        return Err("The selected image is empty or over its file size limit.".into());
    }
    if size > remaining {
        return Err("The Asset Studio image batch exceeds 64 MiB.".into());
    }
    let scratch = tempfile::Builder::new().prefix("af-studio-image-return-").tempdir().map_err(err)?;
    let copy = scratch.path().canonicalize().map_err(err)?.join(member.file_name().unwrap());
    let mut snapshot = OpenOptions::new().write(true).create_new(true).open(&copy).map_err(err)?;
    let (actual_size, sha) = projects::stream(file, &mut snapshot, size)?;
    if actual_size != size || sha != expected {
        return Err("The selected inbox image SHA-256 or size does not match.".into());
    }
    snapshot.sync_all().map_err(err)?;
    drop(snapshot);
    let after = projects::open_regular_member(root, member)?.metadata().map_err(err)?;
    if !crate::viewer_inspect::same_object(&stamp, &after) {
        return Err("The selected inbox image changed during capture.".into());
    }
    Ok(Snapshot { _scratch: scratch, path: copy, size })
}

pub(crate) fn stage(root: &Path, project: &str, req: StageImageReturn) -> R<Value> {
    let target = ImageReturnTarget {
        project_id: req.project_id, id: req.id, item_id: req.item_id, role: req.role, kind: req.kind,
    };
    let draft = draft(root, project, &target)?;
    if revision(&draft, project, b"workflow") != req.expected_revision {
        return Err("The Asset Studio workflow revision changed. Read the selected image context again.".into());
    }
    let plan = current(root, project, &draft, &target)?;
    if plan.pin() != req.expected_context_sha256 {
        return Err("The selected image and its exact reference context changed.".into());
    }
    if !crate::characters::valid_digest(&req.expected_sha256) {
        return Err("Supply the exact image SHA-256.".into());
    }
    let member = inbox_member(&req.relative_path, target.kind)?;
    let input = snapshot(root, member, target.kind, &req.expected_sha256, u64::MAX)?;
    let (next, added) = match &plan {
        Current::Color(p) => {
            let r = candidate::import(root, project, &draft, p, &input.path)?;
            (r.draft, r.added)
        }
        Current::Depth(p) => {
            let (r, _, added) = depth_candidate::import(root, project, &draft, p, &input.path)?;
            (r, added)
        }
    };
    Ok(json!({
        "projectId":project,"id":target.id,"itemId":target.item_id,"role":target.role,"kind":target.kind,
        "workflowRevision":revision(&next,project,b"workflow"),"sha256":req.expected_sha256,
        "status":if added {"pending-review"} else {"existing"},
        "added":added,"approvedByThisCall":false,"stageAdvanced":false,
    }))
}

const BATCH_ITEMS: usize = 8;
const BATCH_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum StageMode {
    ManualImages,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageImageBatch {
    project_id: String,
    id: String,
    mode: StageMode,
    expected_revision: u64,
    outputs: Vec<BatchItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchItem {
    item_id: Uuid,
    role: String,
    kind: Kind,
    expected_context_sha256: String,
    expected_sha256: String,
    relative_path: String,
}

struct PlanItem {
    input: BatchItem,
    preview: Current,
    bytes: Prepared,
}

enum Prepared {
    Color(candidate::BatchImage),
    Depth(depth_candidate::BatchImage),
}

impl Prepared {
    fn original(&self) -> Option<&[u8]> {
        match self {
            Self::Color(s) => s.original(),
            Self::Depth(s) => s.original(),
        }
    }
    fn path(&self, job: &str) -> PathBuf {
        match self {
            Self::Color(s) => s.path(job),
            Self::Depth(s) => s.path(job),
        }
    }
    fn verify(&self, root: &Path, job: &str) -> R<()> {
        match self {
            Self::Color(s) => s.verify(root, job),
            Self::Depth(s) => s.verify(root, job),
        }
    }
    fn append_pending(&self, row: &mut Draft) {
        match self {
            Self::Color(s) => s.append_pending(row),
            Self::Depth(s) => s.append_pending(row),
        }
    }
}

// Every nested publication uses the existing per-candidate publisher. If
// a late context check or the single Book save fails, only fresh blobs roll
// back; a previously present file is never overwritten or removed.
fn publish_batch(
    root: &Path, id: &str, rows: &[PlanItem], commit: &mut impl FnMut() -> R<()>,
) -> R<()> {
    let Some((head, rest)) = rows.split_first() else { return commit(); };
    if let Some(original) = head.bytes.original() {
        let path = head.bytes.path(id);
        candidate::with_candidate_file(root, &path, original, || publish_batch(root, id, rest, commit))
    } else {
        publish_batch(root, id, rest, commit)
    }
}

fn batch_preview(
    root: &Path, project: &str, row: &Draft, item: &BatchItem, plan: Option<&str>,
) -> R<Current> {
    match item.kind {
        Kind::Color => request::render_with_plan(root, project, row,
            request::Target { item_id:item.item_id, role:item.role.clone() }, plan).map(Current::Color),
        Kind::Depth => depth_request::render_with_plan(root, project, row,
            depth_request::Target { item_id:item.item_id, role:item.role.clone() }, plan).map(Current::Depth),
    }
}

fn prepare_batch_item(
    root: &Path, project: &str, row: &Draft, plan: Option<&str>, item: BatchItem, remaining: &mut u64,
) -> R<PlanItem> {
    let preview = batch_preview(root, project, row, &item, plan)?;
    if preview.pin() != item.expected_context_sha256 {
        return Err("The selected image and its exact reference context changed.".into());
    }
    let member = inbox_member(&item.relative_path, item.kind)?;
    let snapshot = snapshot(root, member, item.kind, &item.expected_sha256, *remaining)?;
    *remaining = remaining.checked_sub(snapshot.size).ok_or("Batch image byte limit exceeded.")?;
    let bytes = match &preview {
        Current::Color(p) => candidate::BatchImage::prepare(row, p, &snapshot.path, &item.expected_sha256).map(Prepared::Color)?,
        Current::Depth(p) => depth_candidate::BatchImage::prepare(row, p, &snapshot.path, &item.expected_sha256).map(Prepared::Depth)?,
    };
    Ok(PlanItem { input: item, preview, bytes })
}

pub(crate) fn stage_batch(root: &Path, project: &str, req: StageImageBatch) -> R<Value> {
    let StageMode::ManualImages = req.mode;
    if !(1..=BATCH_ITEMS).contains(&req.outputs.len()) {
        return Err("File between one and eight exact Manual Images outputs.".into());
    }
    let mut keys = std::collections::HashSet::new();
    for output in &req.outputs {
        if output.item_id.is_nil() || output.role.is_empty() || output.role.len() > 80
            || !keys.insert((output.item_id, output.role.as_str()))
        {
            return Err("Give one exact item and required role per output without duplicates.".into());
        }
        if !crate::characters::valid_digest(&output.expected_context_sha256)
            || !crate::characters::valid_digest(&output.expected_sha256)
        {
            return Err("Every output requires the exact context and file SHA-256.".into());
        }
        inbox_member(&output.relative_path, output.kind)?;
    }
    let first = &req.outputs[0];
    let row = draft(root, project, &ImageReturnTarget {
        project_id: req.project_id, id: req.id, item_id: first.item_id, role: first.role.clone(), kind: first.kind,
    })?;
    if revision(&row, project, b"workflow") != req.expected_revision {
        return Err("The Asset Studio workflow revision changed. Read the selected image contexts again.".into());
    }

    let mut scope = request::lock_expected(root, project, &row)?;
    request::require_manual_context(&row)?;
    let prompt = request::verified_inputs(root, &row)?;
    let mut remaining = BATCH_BYTES;
    let pending = req.outputs.into_iter()
        .map(|item| prepare_batch_item(root, project, &row, prompt.as_deref(), item, &mut remaining))
        .collect::<R<Vec<_>>>()?;
    let added = pending.iter().filter(|x| x.bytes.original().is_some()).count();
    publish_batch(root, &row.id, &pending, &mut || {
        let current_plan = request::verified_inputs(root, &row)?;
        if current_plan != prompt {
            return Err("Asset Studio source or plan changed during batch filing.".into());
        }
        for item in &pending {
            if batch_preview(root, project, &row, &item.input, prompt.as_deref())? != item.preview {
                return Err("An exact image role or its accepted paired Color changed.".into());
            }
            item.bytes.verify(root, &row.id)?;
        }
        scope.verify_unchanged_book(root, project)?;
        if added > 0 {
            let draft = scope.draft_mut();
            for item in &pending {
                item.bytes.append_pending(draft);
            }
            scope.save(root, project)?;
        }
        Ok(())
    })?;
    Ok(json!({
        "projectId":project,"id":row.id,"workflowRevision":revision(scope.draft_mut(),project,b"workflow"),
        "addedCount":added,"approvedByThisCall":false,"stageAdvanced":false,
        "outputs":pending.iter().map(|p|json!({
            "itemId":p.input.item_id,"role":p.input.role,"kind":p.input.kind,"sha256":p.input.expected_sha256,
            "status":if p.bytes.original().is_some() {"pending-review"} else {"existing"}
        })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
#[test]
fn rejects_paths_outside_the_exact_single_image_inbox() {
    assert!(inbox_member("production-image-inbox/view.webp", Kind::Color).is_ok());
    assert!(inbox_member("production-image-inbox/глубина.png", Kind::Depth).is_ok());
    for name in [
        "view.png", "/production-image-inbox/view.png", "production-image-inbox/../view.png",
        "production-image-inbox/sub/view.png", "production-image-inbox/c:view.png",
        "production-image-inbox/view.png/.", "production-image-inbox/view.glb",
    ] {
        assert!(inbox_member(name, Kind::Color).is_err(), "{name}");
    }
    assert!(inbox_member("production-image-inbox/view.jpg", Kind::Depth).is_err());
}

#[cfg(test)]
#[test]
fn exact_color_candidate_is_pending_idempotent_and_rejects_stale_or_wrong_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let lib = projects::Library::at(temp.path().join("app"));
    let project = lib.create("Exact Asset Studio view").unwrap();
    let root = &project.root;
    let pid = &project.info.id;
    let source = temp.path().join("source.png");
    image::RgbImage::from_pixel(32, 32, image::Rgb([25, 30, 95])).save(&source).unwrap();
    let job = create_with_local_source(root, pid, "North".into(), "Wall".into(), Mode::PropSet,
        ImageMode::Manual, &source).unwrap();
    let composition = set_stage(root, pid, &job, Stage::Composition).unwrap();
    let args = json!({"projectId":pid,"id":job.id,"expectedRevision":revision(&composition,pid,b"workflow"),
        "items":[{"name":"Wall","route":"module","viewType":"wall","views":["front","side"],"depthEnabled":false}]});
    crate::asset_studio_jobs::catalog::submit(root,pid,serde_json::from_value(args).unwrap()).unwrap();
    let pending = open_drafts(root,pid).unwrap().into_iter().find(|r| r.id==job.id).unwrap();
    let accepted = crate::asset_studio_jobs::catalog::review(root,pid,&pending,Decision::Accept).unwrap();
    let images = set_stage(root,pid,&accepted,Stage::Images).unwrap();
    let item = retained_items(&images)[0].id.unwrap();
    let spec = ImageReturnTarget {
        project_id:pid.clone(), id:job.id.clone(), item_id:item, role:"image:front".into(), kind:Kind::Color,
    };
    let discovered = context(root,pid,spec.clone()).unwrap();
    assert!(context(root,pid,ImageReturnTarget{item_id:Uuid::new_v4(),..spec.clone()}).is_err());
    let inbox = root.join(INBOX);
    fs::create_dir(&inbox).unwrap();
    let file = inbox.join("manual-color.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([31, 82, 50, 255])).save(&file).unwrap();
    let original=fs::read(&file).unwrap();
    let sha = format!("{:x}", Sha256::digest(&original));
    let mut args = discovered["commonArguments"].clone();
    args["relativePath"] = json!("production-image-inbox/manual-color.png");
    args["expectedSha256"] = json!(sha);
    let mut wrong=args.clone();
    wrong["expectedSha256"] = json!("a".repeat(64));
    let parse = |value| serde_json::from_value::<StageImageReturn>(value).unwrap();
    assert!(stage(root,pid,parse(wrong)).unwrap_err().contains("SHA-256"));
    assert_eq!(open_drafts(root,pid).unwrap()[0], images);
    let filed=stage(root,pid,parse(args.clone())).unwrap();
    assert_eq!(filed["status"],"pending-review");
    assert_eq!(filed["added"],true);
    assert_eq!(filed["approvedByThisCall"],false);
    assert_eq!(filed["stageAdvanced"],false);
    assert!(stage(root,pid,parse(args.clone())).unwrap_err().contains("workflow revision changed"));
    args["expectedRevision"] = filed["workflowRevision"].clone();
    let replay=stage(root,pid,parse(args)).unwrap();
    assert_eq!(replay["status"],"existing");
    assert_eq!(replay["workflowRevision"],filed["workflowRevision"]);
    assert_eq!(fs::read(&file).unwrap(),original);
    let next=open_drafts(root,pid).unwrap().into_iter().next().unwrap();
    assert_eq!(next.stage,Stage::Images);
    let (_,card)=candidate::open(root,pid,&next,request::Target{item_id:item,role:"image:front".into()}).unwrap();
    assert!(card.latest.is_some() && card.accepted.is_none());
}

#[cfg(test)]
#[test]
fn exact_image_batch_is_atomic_and_does_not_replace_the_accepted_color_parent() {
    let temp = tempfile::tempdir().unwrap();
    let lib = projects::Library::at(temp.path().join("app"));
    let project = lib.create("Exact Asset Studio batch").unwrap();
    let root = &project.root;
    let pid = &project.info.id;
    let source = temp.path().join("source.png");
    image::RgbImage::from_pixel(32, 32, image::Rgb([25, 30, 95])).save(&source).unwrap();
    let job = create_with_local_source(root, pid, "North".into(), "Wall".into(), Mode::PropSet,
        ImageMode::Manual, &source).unwrap();
    let composition = set_stage(root, pid, &job, Stage::Composition).unwrap();
    let args = json!({"projectId":pid,"id":job.id,"expectedRevision":revision(&composition,pid,b"workflow"),
        "items":[{"name":"Wall","route":"shared-prop","views":["front"],"depthEnabled":true}]});
    crate::asset_studio_jobs::catalog::submit(root,pid,serde_json::from_value(args).unwrap()).unwrap();
    let proposed = open_drafts(root,pid).unwrap().remove(0);
    let accepted = crate::asset_studio_jobs::catalog::review(root,pid,&proposed,Decision::Accept).unwrap();
    let images = set_stage(root,pid,&accepted,Stage::Images).unwrap();
    let item = retained_items(&images)[0].id.unwrap();
    let front = request::Target { item_id:item, role:"image:front".into() };
    let first = request::prepare(root,pid,&images,front.clone()).unwrap();
    let initial = candidate::import(root,pid,&images,&first,&source).unwrap();
    let key = initial.card.latest.unwrap().key;
    let (reviewed, _) = candidate::review_pending(root,pid,&initial.draft,&first,&key,Decision::Accept).unwrap();
    let depth_target = depth_request::Target { item_id:item, role:"depth:front".into() };
    let paired = depth_request::prepare(root,pid,&reviewed,depth_target.clone()).unwrap();
    let color = request::prepare(root,pid,&reviewed,front.clone()).unwrap();

    let inbox = root.join(INBOX);
    fs::create_dir(&inbox).unwrap();
    let file = inbox.join("next-color.png");
    image::RgbImage::from_pixel(32, 32, image::Rgb([31, 82, 50])).save(&file).unwrap();
    let gray = inbox.join("depth.png");
    image::GrayImage::from_fn(32, 32, |x, y| image::Luma([
        if (4..28).contains(&x) && (3..29).contains(&y) { (x*5) as u8 } else { 0 }
    ])).save(&gray).unwrap();
    let color_hash = format!("{:x}", Sha256::digest(fs::read(&file).unwrap()));
    let depth_hash = format!("{:x}", Sha256::digest(fs::read(&gray).unwrap()));
    let args = json!({"projectId":pid,"id":job.id,"mode":"manual-images",
        "expectedRevision":revision(&reviewed,pid,b"workflow"),"outputs":[
            {"itemId":item,"role":"image:front","kind":"color","expectedContextSha256":color.color_context_sha256,
             "expectedSha256":color_hash,"relativePath":"production-image-inbox/next-color.png"},
            {"itemId":item,"role":"depth:front","kind":"depth","expectedContextSha256":paired.candidate_lineage,
             "expectedSha256":depth_hash,"relativePath":"production-image-inbox/depth.png"}
        ]});
    let parse = |value| serde_json::from_value::<StageImageBatch>(value).unwrap();
    let before = fs::read(root.join(INDEX)).unwrap();
    let mut invalid = args.clone();
    invalid["outputs"][1]["expectedSha256"] = json!("f".repeat(64));
    assert!(stage_batch(root,pid,parse(invalid)).unwrap_err().contains("SHA-256"));
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
    assert!(!root.join(depth_candidate::STORE).exists());
    let mut duplicate = args.clone();
    duplicate["outputs"][1] = args["outputs"][0].clone();
    assert!(stage_batch(root,pid,parse(duplicate)).unwrap_err().contains("duplicates"));
    let result = stage_batch(root,pid,parse(args.clone())).unwrap();
    assert_eq!(result["addedCount"],2);
    assert_eq!(result["stageAdvanced"],false);
    assert_eq!(result["approvedByThisCall"],false);
    let row = open_drafts(root,pid).unwrap().remove(0);
    let (_, card) = candidate::open(root,pid,&row,front).unwrap();
    assert_eq!(card.accepted.unwrap().key,key);
    assert_ne!(card.latest.unwrap().key,key);
    let fresh = depth_request::prepare(root,pid,&row,depth_target).unwrap();
    assert_eq!(fresh.candidate_lineage, paired.candidate_lineage);
    assert_eq!(fresh.pending_count,1);
    let mut replay = args.clone();
    replay["expectedRevision"] = result["workflowRevision"].clone();
    let sealed = fs::read(root.join(INDEX)).unwrap();
    assert!(stage_batch(root,pid,parse(args)).unwrap_err().contains("revision changed"));
    assert_eq!(stage_batch(root,pid,parse(replay)).unwrap()["addedCount"],0);
    assert_eq!(fs::read(root.join(INDEX)).unwrap(), sealed);
}
