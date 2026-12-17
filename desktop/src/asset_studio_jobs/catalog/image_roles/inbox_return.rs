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
    let file = projects::open_regular_member(root, member)
        .map_err(|_| "The inbox image is missing or not a regular project-local copy.")?;
    let stamp = file.metadata().map_err(|_| "Cannot inspect the exact selected inbox image.")?;
    let limit = match target.kind {
        Kind::Color => COLOR_BYTES,
        Kind::Depth => crate::production::MAX_AI_DEPTH_BYTES,
    };
    let size = stamp.len();
    if size == 0 || size > limit {
        return Err("The selected image is empty or over its file size limit.".into());
    }
    let scratch = tempfile::Builder::new().prefix("af-studio-image-return-").tempdir().map_err(err)?;
    let copy = scratch.path().canonicalize().map_err(err)?.join(member.file_name().unwrap());
    let mut snapshot = OpenOptions::new().write(true).create_new(true).open(&copy).map_err(err)?;
    let (actual_size, sha) = projects::stream(file, &mut snapshot, size)?;
    if actual_size != size || sha != req.expected_sha256 {
        return Err("The selected inbox image SHA-256 or size does not match.".into());
    }
    snapshot.sync_all().map_err(err)?;
    drop(snapshot);
    let after = projects::open_regular_member(root, member)?.metadata().map_err(err)?;
    if !crate::viewer_inspect::same_object(&stamp, &after) {
        return Err("The selected inbox image changed during capture.".into());
    }
    let (next, added) = match &plan {
        Current::Color(p) => {
            let r = candidate::import(root, project, &draft, p, &copy)?;
            (r.draft, r.added)
        }
        Current::Depth(p) => {
            let (r, _, added) = depth_candidate::import(root, project, &draft, p, &copy)?;
            (r, added)
        }
    };
    Ok(json!({
        "projectId":project,"id":target.id,"itemId":target.item_id,"role":target.role,"kind":target.kind,
        "workflowRevision":revision(&next,project,b"workflow"),"sha256":sha,
        "status":if added {"pending-review"} else {"existing"},
        "added":added,"approvedByThisCall":false,"stageAdvanced":false,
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
