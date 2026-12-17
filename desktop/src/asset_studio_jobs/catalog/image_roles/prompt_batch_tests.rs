use super::*;
use std::collections::BTreeMap;

const HUMAN: &str =
    "Exact front stone lintel and shallow weathering, with the original tall timber silhouette.";
const FIRST: &str =
    "Matching front depth relief, dark recesses and pale close ridges on the original shape.";
const OTHER: &str =
    "Preserve the exact relief, number of ledges and spacing at the original orthographic scale.";
const LEAF: &str =
    "Rear foliage crown, keep the same narrow branch clusters and clear transparent background.";

struct Fixture {
    temp: tempfile::TempDir,
    project: projects::Project,
    draft: Draft,
    wall: Uuid,
    ready: Uuid,
    waiting: Uuid,
    fern: Uuid,
    approved_wall: PathBuf,
    approved_wall_id: Uuid,
    pending_wall_id: Uuid,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Manual prompts test project").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let source = temp.path().join("source.png");
        let alt = temp.path().join("candidate.png");
        image::RgbaImage::from_pixel(32, 24, image::Rgba([77, 42, 18, 255]))
            .save(&source)
            .unwrap();
        image::RgbaImage::from_pixel(32, 24, image::Rgba([18, 81, 65, 255]))
            .save(&alt)
            .unwrap();
        let source_stage = create_with_local_source(
            root,
            pid,
            "Study".into(),
            "Restored stone, timber and foliage".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let cropped = save_crop(
            root,
            pid,
            &source_stage,
            Some(Rect {
                x: 2,
                y: 3,
                width: 21,
                height: 15,
            }),
        )
        .unwrap();
        let compose = set_stage(root, pid, &cropped, Stage::Composition).unwrap();
        let args = json!({"projectId":pid,"id":compose.id,
        "expectedRevision":revision(&compose,pid,b"workflow"),
        "items":[
            {"name":"North wall","route":"module","viewType":"wall","depthEnabled":true},
            {"name":"Same title","route":"shared-prop","views":["side","front"],"depthEnabled":true},
            {"name":"Same title","route":"shared-prop","views":["front"],"depthEnabled":true},
            {"name":"Fern 葉","route":"foliage"}
        ]});
        submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
        let pending = latest(root, &compose.id);
        let approved = review(root, pid, &pending, Decision::Accept).unwrap();
        let images = set_stage(root, pid, &approved, Stage::Images).unwrap();
        let ids = retained_items(&images)
            .iter()
            .map(|r| r.id.unwrap())
            .collect::<Vec<_>>();
        let [wall, ready, waiting, fern] = ids.try_into().unwrap();
        let (images, approved_wall_id) = color(root, pid, &images, wall, &source, true);
        let accepted = depth_request::prepare(root, pid, &images, depth_target(wall))
            .unwrap()
            .color;
        assert_eq!(accepted.id, approved_wall_id);
        let approved_wall = accepted.path;
        let (images, pending_wall_id) = color(root, pid, &images, wall, &alt, false);
        assert_ne!(approved_wall_id, pending_wall_id);
        let (images, _) = color(root, pid, &images, ready, &source, true);
        let (images, _) = color(root, pid, &images, waiting, &source, false);
        let shown = request::prepare(
            root,
            pid,
            &images,
            request::Target {
                item_id: wall,
                role: "image:front".into(),
            },
        )
        .unwrap();
        let (draft, _) = saved_prompt::save(root, pid, &images, &shown, HUMAN).unwrap();
        Self {
            temp,
            project,
            draft,
            wall,
            ready,
            waiting,
            fern,
            approved_wall,
            approved_wall_id,
            pending_wall_id,
        }
    }

    fn root(&self) -> &Path {
        &self.project.root
    }
    fn id(&self) -> &str {
        &self.project.info.id
    }
    fn draft(&self) -> Draft {
        latest(self.root(), &self.draft.id)
    }
    fn page(&self, n: usize) -> CheckedPage {
        prepare(self.root(), self.id(), &self.draft.id, n).unwrap()
    }
    fn run(&self, args: Value) -> R<Value> {
        save(
            self.root(),
            self.id(),
            serde_json::from_value(args).unwrap(),
        )
    }
}

fn latest(root: &Path, id: &str) -> Draft {
    Book::load(root)
        .unwrap()
        .drafts
        .into_iter()
        .find(|row| row.id == id)
        .unwrap()
}

fn depth_target(item_id: Uuid) -> depth_request::Target {
    depth_request::Target {
        item_id,
        role: "depth:front".into(),
    }
}

fn color(
    root: &Path,
    project: &str,
    draft: &Draft,
    item: Uuid,
    file: &Path,
    accept: bool,
) -> (Draft, Uuid) {
    let (shown, _) = candidate::open(
        root,
        project,
        draft,
        request::Target {
            item_id: item,
            role: "image:front".into(),
        },
    )
    .unwrap();
    let result = candidate::import(root, project, draft, &shown, file).unwrap();
    let key = result.card.latest.unwrap().key;
    let id = key.id();
    let draft = if accept {
        candidate::review_pending(root, project, &result.draft, &shown, &key, Decision::Accept)
            .unwrap()
            .0
    } else {
        result.draft
    };
    (draft, id)
}

fn packet(checked: &CheckedPage) -> Value {
    let (_, json) = checked
        .page
        .text
        .as_ref()
        .unwrap()
        .split_once("Checked prompt batch (JSON):\n")
        .unwrap();
    serde_json::from_str(json).unwrap()
}

fn slot<'a>(checked: &'a CheckedPage, item: Uuid, role: &str) -> &'a Slot {
    checked
        .page
        .slots
        .iter()
        .find(|r| r.item == item && r.role == role)
        .unwrap()
}

fn state(root: &Path, project: &str, draft: &Draft, item: Uuid, role: &str) -> Value {
    status(
        root,
        project,
        draft,
        serde_json::from_value(json!({
            "mode":"batch","itemId":item,"role":role
        }))
        .unwrap(),
    )
    .unwrap()
}

fn row(s: &Slot, prompt: &str) -> Value {
    json!({"itemId":s.item,"role":s.role,"lineageHash":s.lineage.as_deref().unwrap(),"prompt":prompt})
}

fn args(project: &str, draft: &Draft, outputs: Vec<Value>) -> Value {
    json!({"mode":"batch","projectId":project,"id":draft.id,
        "expectedJobRevision":revision(draft,project,b"job"),
        "expectedWorkflowRevision":revision(draft,project,b"workflow"),"outputs":outputs})
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for ent in fs::read_dir(dir).unwrap() {
            let ent = ent.unwrap();
            let path = ent.path();
            if ent.file_type().unwrap().is_dir() {
                walk(root, &path, out)
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(root, root, &mut result);
    result
}

#[test]
fn bounded_pages_keep_exact_roles_visible_and_copy_only_ready_under_exact_custody() {
    let f = Fixture::new();
    fs::remove_file(f.root().join(LOCK)).unwrap();
    let before = snapshot(f.root());
    let first = f.page(0);
    let second = f.page(1);
    assert_eq!(first.page.pages, 2);
    assert_eq!(first.page.total_roles, 13);
    assert_eq!(
        first
            .page
            .slots
            .iter()
            .map(|r| (r.item, r.role))
            .collect::<Vec<_>>(),
        [
            (f.wall, "image:front"),
            (f.wall, "image:side"),
            (f.wall, "depth:front"),
            (f.wall, "depth:side"),
            (f.ready, "image:front"),
            (f.ready, "image:side"),
            (f.ready, "depth:front"),
            (f.waiting, "image:front"),
        ]
    );
    assert_eq!(
        second
            .page
            .slots
            .iter()
            .map(|r| (r.item, r.role))
            .collect::<Vec<_>>(),
        [
            (f.waiting, "depth:front"),
            (f.fern, "foliage:front"),
            (f.fern, "foliage:back"),
            (f.fern, "foliage:side"),
            (f.fern, "foliage:top"),
        ]
    );
    assert_eq!(slot(&first, f.wall, "image:front").status, Status::Current);
    assert_eq!(slot(&first, f.wall, "depth:side").status, Status::Waiting);
    assert_eq!(
        slot(&second, f.waiting, "depth:front").status,
        Status::Waiting
    );
    assert_ne!(f.ready, f.waiting);
    assert_eq!(
        slot(&first, f.ready, "image:front").name,
        slot(&first, f.waiting, "image:front").name
    );
    assert_eq!(slot(&first, f.ready, "depth:front").status, Status::Empty);
    let local = packet(&first);
    let output = local["save"]["arguments"]["outputs"].as_array().unwrap();
    assert_eq!(output.len(), 6);
    assert_eq!(local["save"]["tool"], TOOL);
    assert_eq!(local["save"]["arguments"]["mode"], "batch");
    assert_eq!(
        local["save"]["arguments"]["expectedJobRevision"],
        revision(&f.draft, f.id(), b"job")
    );
    assert_eq!(
        local["save"]["arguments"]["expectedWorkflowRevision"],
        revision(&f.draft, f.id(), b"workflow")
    );
    for (target, result) in local["targets"].as_array().unwrap().iter().zip(output) {
        assert_eq!(target["itemId"], result["itemId"]);
        assert_eq!(target["role"], result["role"]);
        assert_eq!(target["lineageHash"], result["lineageHash"]);
        assert_eq!(result["prompt"], "");
    }
    let depth = local["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["itemId"] == json!(f.wall) && t["role"] == "depth:front")
        .unwrap();
    assert_eq!(
        depth["reference"]["pairedAcceptedColor"]["candidateId"],
        json!(f.approved_wall_id)
    );
    assert_ne!(
        depth["reference"]["pairedAcceptedColor"]["candidateId"],
        json!(f.pending_wall_id)
    );
    assert_eq!(
        depth["reference"]["pairedAcceptedColor"]["path"],
        json!(f.approved_wall)
    );
    assert_eq!(
        depth["reference"]["pairedAcceptedColor"]["sha256"],
        format!("{:x}", Sha256::digest(fs::read(&f.approved_wall).unwrap()))
    );
    assert_eq!(
        depth["reference"]["style"]["sha256"],
        depth_request::STYLE_SHA256
    );
    assert!(depth["reference"]["style"].get("path").is_none());
    assert_eq!(
        local["sharedDesign"]["colorSource"]["cropPxFromTopLeft"],
        json!({"x":2,"y":3,"width":21,"height":15})
    );
    assert!(!first.page.text.as_ref().unwrap().contains(HUMAN));
    assert_eq!(
        state(f.root(), f.id(), &f.draft, f.wall, "image:front"),
        json!({"itemId":f.wall,"role":"image:front","status":"current",
               "lineageHash":slot(&first,f.wall,"image:front").lineage})
    );
    let wait = state(f.root(), f.id(), &f.draft, f.waiting, "depth:front");
    assert_eq!(wait["status"], "waiting");
    assert!(wait["lineageHash"].is_null());
    assert!(!wait.to_string().contains(f.root().to_str().unwrap()));
    assert!(prepare(f.root(), f.id(), &f.draft.id, 2).is_err());
    first.recheck(f.root(), f.id()).unwrap();
    assert_eq!(snapshot(f.root()), before);
    assert!(!f.root().join(LOCK).exists());
    let ready = checked_slot(f.root(), f.id(), &f.draft, None, f.wall, "image:side").unwrap();
    let (oversized, reason) = super::packet(
        f.root(),
        f.id(),
        &f.draft,
        0,
        2,
        Some(&"a".repeat(MAX_PACKET_BYTES)),
        &[ready],
    )
    .unwrap();
    assert!(oversized.is_none() && reason.unwrap().contains("480 KiB"));
}

#[test]
fn partial_return_commits_only_valid_rows_preserves_current_text_and_first_occurrence() {
    let f = Fixture::new();
    let (a, b) = (f.page(0), f.page(1));
    let depth = row(slot(&a, f.wall, "depth:front"), FIRST);
    let foliage = row(slot(&b, f.fern, "foliage:back"), LEAF);
    let mut invalid_foreign = depth.clone();
    invalid_foreign["itemId"] = json!(Uuid::new_v4());
    let mut unrequired = foliage.clone();
    unrequired["role"] = json!("image:front");
    let mut invalid = depth.clone();
    invalid["itemId"] = json!("untrusted/raw/fixture.txt");
    let side = slot(&a, f.ready, "image:side");
    let req = args(
        f.id(),
        &f.draft,
        vec![
            row(slot(&a, f.wall, "image:front"), OTHER),
            depth.clone(),
            row(side, "bad"),
            row(side, OTHER),
            foliage.clone(),
            invalid_foreign,
            unrequired,
            invalid,
        ],
    );
    let mut before = snapshot(f.root());
    let saved = f.run(req.clone()).unwrap();
    assert_eq!(saved["saved"], 2);
    assert_eq!(saved["remaining"], 5);
    assert_eq!(
        saved["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "already-saved",
            "saved",
            "invalid",
            "duplicate",
            "saved",
            "stale-or-owner-mismatch",
            "stale-or-owner-mismatch",
            "invalid"
        ]
    );
    assert!(saved["results"][7]["itemId"].is_null());
    for private in [
        FIRST,
        HUMAN,
        OTHER,
        LEAF,
        "untrusted/raw/fixture.txt",
        f.root().to_str().unwrap(),
    ] {
        assert!(!saved.to_string().contains(private));
    }
    let installed = f.draft();
    let mut without = installed.clone();
    without.manual_color_prompts = f.draft.manual_color_prompts.clone();
    without.manual_depth_prompts = f.draft.manual_depth_prompts.clone();
    assert_eq!(without, f.draft);
    assert_eq!(saved["jobRevision"], revision(&installed, f.id(), b"job"));
    assert_eq!(
        saved["workflowRevision"],
        revision(&installed, f.id(), b"workflow")
    );
    assert_ne!(saved["jobRevision"], req["expectedJobRevision"]);
    assert_ne!(saved["workflowRevision"], req["expectedWorkflowRevision"]);
    let persisted = serde_json::to_value(&installed).unwrap();
    assert_eq!(
        persisted["manualColorPrompts"][format!("{}:image:front", f.wall)]["current"]["text"],
        HUMAN
    );
    assert_eq!(
        persisted["manualColorPrompts"][format!("{}:foliage:back", f.fern)]["current"]["text"],
        LEAF
    );
    assert_eq!(
        persisted["manualDepthPrompts"][format!("{}:depth:front", f.wall)]["current"]["text"],
        FIRST
    );
    before.remove(Path::new(INDEX));
    let mut after = snapshot(f.root());
    after.remove(Path::new(INDEX));
    assert_eq!(after, before);
    let after = snapshot(f.root());
    assert!(
        f.run(req)
            .unwrap_err()
            .contains("asset job or workflow changed")
    );
    let mut overwrite = depth;
    overwrite["prompt"] = json!(OTHER);
    let idempotent = f
        .run(args(f.id(), &installed, vec![overwrite, foliage]))
        .unwrap();
    assert_eq!(idempotent["saved"], 0);
    assert_eq!(idempotent["remaining"], 0);
    assert_eq!(idempotent["jobRevision"], saved["jobRevision"]);
    assert_eq!(idempotent["workflowRevision"], saved["workflowRevision"]);
    assert!(
        idempotent["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "already-saved")
    );
    let valid = row(slot(&a, f.ready, "image:front"), OTHER);
    assert!(f.run(args(f.id(), &installed, vec![])).is_err());
    assert!(
        f.run(args(f.id(), &installed, vec![valid.clone(); 9]))
            .is_err()
    );
    let mut stale_workflow = args(f.id(), &installed, vec![valid]);
    stale_workflow["expectedWorkflowRevision"] = json!(0);
    assert!(f.run(stale_workflow).is_err());
    assert_eq!(snapshot(f.root()), after);
}

#[test]
fn recolor_moves_only_the_replaced_prompt_lineage_to_history_and_portably_retains_it() {
    let f = Fixture::new();
    let old = row(slot(&f.page(0), f.wall, "depth:front"), FIRST);
    f.run(args(f.id(), &f.draft, vec![old.clone()])).unwrap();
    let current = f.draft();
    let (shown, card) = candidate::open(
        f.root(),
        f.id(),
        &current,
        request::Target {
            item_id: f.wall,
            role: "image:front".into(),
        },
    )
    .unwrap();
    let pending = card.latest.unwrap().key;
    assert_eq!(pending.id(), f.pending_wall_id);
    let accepted = candidate::review_pending(
        f.root(),
        f.id(),
        &current,
        &shown,
        &pending,
        Decision::Accept,
    )
    .unwrap()
    .0;
    let fresh = f.page(0);
    let stale = slot(&fresh, f.wall, "depth:front");
    assert_eq!(stale.status, Status::Earlier);
    assert_ne!(json!(stale.lineage), old["lineageHash"]);
    assert_eq!(slot(&fresh, f.wall, "image:front").status, Status::Current);
    let never_replace = snapshot(f.root());
    let old_lineage = f.run(args(f.id(), &accepted, vec![old])).unwrap();
    assert_eq!(
        old_lineage["results"][0]["status"],
        "stale-or-owner-mismatch"
    );
    assert_eq!(snapshot(f.root()), never_replace);
    let replaced = row(stale, OTHER);
    f.run(args(f.id(), &accepted, vec![replaced.clone()]))
        .unwrap();
    let new = f.draft();
    let book = serde_json::to_value(&new).unwrap();
    let key = format!("{}:depth:front", f.wall);
    assert_eq!(book["manualDepthPrompts"][&key]["current"]["text"], OTHER);
    assert_eq!(
        book["manualDepthPrompts"][&key]["history"][0]["text"],
        FIRST
    );
    assert_eq!(
        book["manualDepthPrompts"][&key]["history"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let backup_dir = f.temp.path().join("archive");
    fs::create_dir(&backup_dir).unwrap();
    let archive = f.project.backup(&backup_dir).unwrap();
    let restored = projects::Library::at(f.temp.path().join("restore"))
        .restore(&archive)
        .unwrap();
    assert_ne!(restored.info.id, f.id());
    let recreated = latest(&restored.root, &new.id);
    assert_eq!(recreated, new);
    let baseline = snapshot(&restored.root);
    let state = state(
        &restored.root,
        &restored.info.id,
        &recreated,
        f.wall,
        "depth:front",
    );
    assert_ne!(state["lineageHash"], replaced["lineageHash"]);
    assert_eq!(state["status"], "stale");
    assert!(
        save(
            &restored.root,
            &restored.info.id,
            serde_json::from_value(args(f.id(), &new, vec![replaced])).unwrap()
        )
        .is_err()
    );
    assert_eq!(snapshot(&restored.root), baseline);
}

#[test]
fn changed_authoritative_original_fences_checked_copy_and_only_its_depth_return() {
    let f = Fixture::new();
    let before = f.page(0);
    let depth = row(slot(&before, f.wall, "depth:front"), FIRST);
    let untouched = row(slot(&before, f.ready, "depth:front"), OTHER);
    let mut damaged = fs::read(&f.approved_wall).unwrap();
    damaged[0] ^= 0x80;
    fs::write(&f.approved_wall, &damaged).unwrap();
    assert_eq!(before.recheck(f.root(), f.id()).unwrap_err(), COPY_CHANGED);
    let warning = state(f.root(), f.id(), &f.draft, f.wall, "depth:front");
    assert_eq!(warning["status"], "waiting");
    assert!(
        warning["reason"]
            .as_str()
            .unwrap()
            .contains("could not be verified")
    );
    assert!(warning["lineageHash"].is_null());
    let fresh = f.page(0);
    assert_eq!(slot(&fresh, f.wall, "depth:front").status, Status::Waiting);
    assert_eq!(slot(&fresh, f.ready, "depth:front").status, Status::Empty);
    let view = packet(&fresh);
    assert!(
        view["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|target| target["itemId"] != json!(f.wall) || target["role"] != "depth:front")
    );
    let saved = f
        .run(args(f.id(), &f.draft, vec![depth, untouched]))
        .unwrap();
    assert_eq!(saved["results"][0]["status"], "stale-or-owner-mismatch");
    assert_eq!(saved["results"][1]["status"], "saved");
    assert_eq!(fs::read(&f.approved_wall).unwrap(), damaged);
    let after = snapshot(f.root());
    let source = f.draft.source.as_ref().unwrap().members(&f.draft.id)[0]
        .0
        .clone();
    fs::write(f.root().join(&source), b"broken input").unwrap();
    let broken = snapshot(f.root());
    assert!(
        prepare(f.root(), f.id(), &f.draft.id, 0)
            .err()
            .unwrap()
            .contains("saved source")
    );
    assert_eq!(snapshot(f.root()), broken);
    fs::write(f.root().join(&source), &after[&source]).unwrap();
    assert_eq!(snapshot(f.root()), after);
}
