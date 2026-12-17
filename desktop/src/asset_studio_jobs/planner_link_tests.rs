use super::*;
use crate::{
    asset_studio_jobs::{self as jobs, INDEX, SOURCES, Stage},
    plan::{SourcePin, Status},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const NAME: &str = "Тихая арка · 雪";
const BRIEF: &str = "Keep the two columns separate.\nUse the exact pinned arch reference.";

struct Fixture {
    _temp: tempfile::TempDir,
    library: projects::Library,
    project: projects::Project,
    board: Board,
    scope: Scope,
    other_task: Id,
    dependency: Id,
    concept: String,
    other_concept: String,
    image: gallery::Image,
    picked: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("library"));
        let project = library.create(NAME).unwrap();
        let picked = temp.path().join("arch.png");
        image::RgbaImage::from_fn(54, 33, |x, y| {
            image::Rgba([x as u8, (y * 3) as u8, 120, 255])
        })
        .save(&picked)
        .unwrap();
        let (gallery, concept) = Gallery::open(&project.root)
            .unwrap()
            .import(
                &project.root,
                None,
                std::slice::from_ref(&picked),
                Some(NAME),
                None,
            )
            .unwrap();
        let (gallery, other_concept) = gallery
            .import(
                &project.root,
                None,
                std::slice::from_ref(&picked),
                Some(NAME),
                None,
            )
            .unwrap();
        let row = gallery.get(&concept).unwrap();
        let image = row.images[0].clone();
        assert_eq!(gallery.get(&other_concept).unwrap().images[0], image);
        let exact = gallery
            .verify_concept_image(&project.root, &concept, row.revision, &image.sha256)
            .unwrap();
        let pin = SourcePin {
            image_sha256: image.sha256.clone(),
            preview_sha256: exact.preview_sha256,
        };
        let (board, (task, other_task, dependency)) = Board::load(&project.root)
            .unwrap()
            .update(&project.root, |board| {
                let (task, other_task, dependency) =
                    (board.new_id()?, board.new_id()?, board.new_id()?);
                board.tasks.push(Task {
                    id: dependency,
                    name: "Exact prerequisite".into(),
                    status: Status::Done,
                    progress: 100,
                    ..Task::default()
                });
                for (id, cid) in [(task, &concept), (other_task, &other_concept)] {
                    board.tasks.push(Task {
                        id,
                        concept_id: Some(cid.clone()),
                        source: Some(pin.clone()),
                        name: NAME.into(),
                        description: BRIEF.into(),
                        dependencies: vec![dependency],
                        ..Task::default()
                    });
                }
                Ok((task, other_task, dependency))
            })
            .unwrap();
        let scope = Scope {
            root: project.root.clone(),
            project: project.info.id.clone(),
            task,
        };
        Self {
            _temp: temp,
            library,
            project,
            board,
            scope,
            other_task,
            dependency,
            concept,
            other_concept,
            image,
            picked,
        }
    }

    fn edit(&mut self, edit: impl FnOnce(&mut Board) -> R<()>) {
        self.board = self.board.update(&self.scope.root, edit).unwrap().0;
    }

    fn prepare(&self) -> Prepared {
        prepare(self.scope.clone(), &self.board).unwrap().0
    }

    fn make(&self, prepared: &Prepared) -> String {
        confirm(prepared, Mode::Composite, NAME, BRIEF, || Ok(())).unwrap()
    }

    fn decoy(&self) -> Draft {
        jobs::create_with_local_source(
            &self.scope.root,
            &self.scope.project,
            NAME.into(),
            BRIEF.into(),
            Mode::Composite,
            ImageMode::Manual,
            &self.picked,
        )
        .unwrap()
    }
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, here: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(here).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn index(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join(INDEX)).unwrap()).unwrap()
}

fn plan_wire(root: &Path, calls: &[(&str, Value)]) -> Vec<Value> {
    let binary = std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").expect("Set the pinned app path");
    let mut child = Command::new(binary)
        .arg("--project-mcp")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for (offset, (tool, args)) in calls.iter().enumerate() {
        writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":offset+2,"method":"tools/call","params":{"name":tool,"arguments":args}})).unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .skip(1)
        .map(|line| {
            let reply: Value = serde_json::from_str(line).unwrap();
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            assert!(!text.contains(&root.to_string_lossy().to_string()));
            let body: Value = serde_json::from_str(text).unwrap();
            assert_ne!(body["ok"], reply["result"]["isError"]);
            body
        })
        .collect();
    assert_eq!(replies.len(), calls.len());
    replies
}

#[test]
fn asset_job_update_moves_later_adjacent_stages_only_after_real_native_gates() {
    let f = Fixture::new();
    let root = &f.scope.root;
    let project = &f.scope.project;
    let created = jobs::create_with_local_source(
        root,
        project,
        NAME.into(),
        BRIEF.into(),
        Mode::PropSet,
        ImageMode::Manual,
        &f.picked,
    )
    .unwrap();
    let composition = jobs::set_stage(root, project, &created, Stage::Composition).unwrap();
    let get = json!({"projectId":project,"id":composition.id});
    let detail = || plan_wire(root, &[("asset_job_get", get.clone())]).remove(0)["data"].clone();
    let move_to = |from: &str, to: &str| {
        let before = detail();
        plan_wire(
            root,
            &[(
                "asset_job_update",
                json!({"projectId":project,"id":composition.id,
            "expectedRevision":before["job"]["revision"],"expectedStage":from,"stage":to}),
            )],
        )
        .remove(0)
    };
    let accepted_detail = |stage: &str, reply: Value| {
        assert_eq!(reply["ok"], true, "{reply:?}");
        assert_eq!(reply["data"]["job"]["stage"], stage);
        assert_eq!(reply["data"]["startsGeneration"], false);
        reply["data"].clone()
    };

    let saved = tree(root);
    assert!(
        move_to("composition", "images")["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Accept the catalog")
    );
    assert_eq!(tree(root), saved);
    let catalog = plan_wire(
        root,
        &[(
            "asset_job_catalog_submit",
            json!({"projectId":project,"id":composition.id,
        "expectedRevision":detail()["workflow"]["revision"],"items":[{"name":"Wall","route":"module",
            "viewType":"wall","views":["front","side"],"depthEnabled":false}]}),
        )],
    );
    assert_eq!(catalog[0]["ok"], true, "{catalog:?}");
    let pending = tree(root);
    assert!(
        move_to("composition", "images")["error"]["message"]
            .as_str()
            .unwrap()
            .contains("pending proposal")
    );
    assert_eq!(tree(root), pending);
    let candidate = open_draft_by_id(root, &composition.id);
    jobs::catalog::review(root, project, &candidate, jobs::catalog::Decision::Accept).unwrap();
    accepted_detail("images", move_to("composition", "images"));
    let missing = tree(root);
    assert!(
        move_to("images", "geometry")["error"]["message"]
            .as_str()
            .unwrap()
            .contains("add and accept")
    );
    assert_eq!(move_to("images", "assembly")["ok"], false);
    assert_eq!(tree(root), missing);

    let draft = open_draft_by_id(root, &composition.id);
    let front = jobs::catalog::image_roles::readiness::import_fixture_color(
        root,
        project,
        &draft,
        "Wall",
        "image:front",
        &f.picked,
        true,
    );
    assert_eq!(move_to("images", "geometry")["ok"], false);
    jobs::catalog::image_roles::readiness::import_fixture_color(
        root,
        project,
        &front,
        "Wall",
        "image:side",
        &f.picked,
        true,
    );
    let reviewed = tree(root);
    let geometry = accepted_detail("geometry", move_to("images", "geometry"));
    let assembly = accepted_detail("assembly", move_to("geometry", "assembly"));
    assert_eq!(
        assembly["workflow"]["sceneAcceptedCandidateId"],
        Value::Null
    );
    assert_eq!(move_to("assembly", "images")["ok"], false);
    assert_eq!(
        accepted_detail("geometry", move_to("assembly", "geometry"))["workflow"],
        geometry["workflow"]
    );
    accepted_detail("images", move_to("geometry", "images"));
    assert_eq!(tree(root), reviewed);
    accepted_detail("composition", move_to("images", "composition"));
}

fn open_draft_by_id(root: &Path, id: &str) -> Draft {
    Book::load(root)
        .unwrap()
        .drafts
        .into_iter()
        .find(|row| row.id == id)
        .unwrap()
}

#[test]
fn asset_job_update_switches_only_source_and_composition_through_real_mcp() {
    let f = Fixture::new();
    let id = f.make(&f.prepare());
    let neighbor = f.decoy();
    let root = &f.scope.root;
    let get = json!({"projectId":f.scope.project,"id":id});
    let read = || plan_wire(root, &[("asset_job_get", get.clone())]);
    let start = read();
    let source = &start[0]["data"]["job"];
    let before = tree(root);
    let mut args = json!({"projectId":f.scope.project,"id":id,"expectedRevision":source["revision"],
        "expectedStage":"source","stage":"composition"});
    let mut negative = Vec::new();
    for (field, value) in [
        ("id", json!(neighbor.id)),
        ("projectId", json!("project-otherOwner12")),
        ("stage", json!("images")),
        ("expectedStage", json!("composition")),
        ("target", json!("must not save a mixed request")),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        negative.push(("asset_job_update", bad));
    }
    let mut implicit = args.clone();
    implicit.as_object_mut().unwrap().remove("expectedStage");
    negative.push(("asset_job_update", implicit));
    assert!(
        plan_wire(root, &negative)
            .iter()
            .all(|body| body["ok"] == false)
    );
    assert_eq!(tree(root), before);

    let current = open(&f.scope, &id).unwrap().draft;
    let (enabled, _) = jobs::reference_plan::apply(
        root,
        &f.scope.project,
        &current,
        jobs::reference_plan::Action::Toggle(true),
    )
    .unwrap();
    args["expectedRevision"] = read()[0]["data"]["job"]["revision"].clone();
    let with_plan = tree(root);
    let blocked = plan_wire(root, &[("asset_job_update", args.clone())]);
    assert!(
        blocked[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Import and accept the reference plan")
    );
    assert_eq!(tree(root), with_plan);
    jobs::reference_plan::apply(
        root,
        &f.scope.project,
        &enabled,
        jobs::reference_plan::Action::Toggle(false),
    )
    .unwrap();
    args["expectedRevision"] = read()[0]["data"]["job"]["revision"].clone();

    let preview = current.source.as_ref().unwrap().preview(root, &id);
    let preview_bytes = fs::read(&preview).unwrap();
    fs::write(&preview, b"wrong bytes").unwrap();
    let damaged = tree(root);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", args.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), damaged);
    fs::write(&preview, preview_bytes).unwrap();
    let result = plan_wire(root, &[("asset_job_update", args.clone())]);
    assert_eq!(result[0]["ok"], true, "{result:?}");
    let composition = &result[0]["data"]["job"];
    assert_eq!(composition["stage"], "composition");
    assert_eq!(composition["source"], source["source"]);
    assert_eq!(composition["target"], source["target"]);
    assert_eq!(result[0]["data"]["startsGeneration"], false);
    let advanced = tree(root);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", args.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), advanced);
    assert!(
        before
            .iter()
            .all(|(p, b)| p == Path::new(INDEX) || advanced.get(p) == Some(b))
    );
    assert_eq!(advanced.len(), before.len());

    args["expectedRevision"] = composition["revision"].clone();
    args["expectedStage"] = json!("composition");
    args["stage"] = json!("source");
    let reverted = plan_wire(root, &[("asset_job_update", args)]);
    assert_eq!(reverted[0]["ok"], true, "{reverted:?}");
    assert_eq!(reverted[0]["data"]["job"]["stage"], "source");
    assert_eq!(tree(root), before);
}

#[test]
fn asset_job_update_attaches_one_exact_gallery_image_only_to_an_empty_draft_through_real_mcp() {
    let f = Fixture::new();
    let root = &f.scope.root;
    let original_gallery = Gallery::open(root).unwrap();
    let concept = original_gallery.get(&f.concept).unwrap();
    let select = json!({"conceptId":f.concept,"conceptRevision":concept.revision,"imageSha256":f.image.sha256});
    let new = json!({"projectId":f.scope.project,"name":NAME,
        "target":BRIEF,"mode":"composite","imageGenerationMode":"manual"});
    let drafted = plan_wire(
        root,
        &[("asset_job_create", new.clone()), ("asset_job_create", new)],
    );
    let before = &drafted[0]["data"]["job"];
    let decoy = &drafted[1]["data"]["job"];
    assert_eq!(drafted[0]["ok"], true, "{drafted:?}");
    assert_ne!(before["id"], decoy["id"]);
    assert!(before["source"].is_null() && decoy["source"].is_null());
    let args = json!({"projectId":f.scope.project,"id":before["id"],
        "expectedRevision":before["revision"],"sourceGallery":select});
    let baseline = tree(root);
    let mut invalid = Vec::new();
    for (field, value) in [
        ("id", decoy["id"].clone()),
        ("projectId", json!("project-otherOwner12")),
        ("target", json!("unsupported mixed write")),
        ("sourceCrop", Value::Null),
        (
            "sourceGallery",
            json!({"conceptId":f.concept,"conceptRevision":concept.revision+1,"imageSha256":f.image.sha256}),
        ),
        (
            "sourceGallery",
            json!({"conceptId":f.concept,"conceptRevision":concept.revision,"imageSha256":"a".repeat(64)}),
        ),
        (
            "sourceGallery",
            json!({"conceptId":f.concept,"conceptRevision":concept.revision,"path":"external.png"}),
        ),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        invalid.push(("asset_job_update", bad));
    }
    let results = plan_wire(root, &invalid);
    assert!(
        results.iter().all(|body| body["ok"] == false),
        "{results:?}"
    );
    assert_eq!(tree(root), baseline);

    let result = plan_wire(root, &[("asset_job_update", args.clone())]);
    assert_eq!(result[0]["ok"], true, "{result:?}");
    let attached = &result[0]["data"]["job"];
    assert_eq!(attached["sourceArtifactId"], f.image.sha256);
    assert_eq!(attached["source"]["gallery"]["conceptId"], f.concept);
    assert_eq!(
        attached["source"]["gallery"]["conceptRevision"],
        concept.revision
    );
    assert_eq!(attached["stage"], "source");
    assert_eq!(attached["target"], before["target"]);
    assert_eq!(result[0]["data"]["startsGeneration"], false);
    let saved = tree(root);
    let book = Book::load(root).unwrap();
    let id = attached["id"].as_str().unwrap();
    let job = book.drafts.iter().find(|job| job.id == id).unwrap();
    let source = job.source.as_ref().unwrap();
    let members = source.members(id);
    assert_eq!(
        fs::read(root.join(&members[0].0)).unwrap(),
        fs::read(&f.picked).unwrap()
    );
    assert_eq!(saved.len(), baseline.len() + 2);
    assert!(
        baseline
            .iter()
            .all(|(p, b)| p == Path::new(INDEX) || saved.get(p) == Some(b))
    );
    assert_eq!(Gallery::open(root).unwrap(), original_gallery);
    let later = plan_wire(
        root,
        &[(
            "asset_job_get",
            json!({"projectId":f.scope.project,"id":decoy["id"]}),
        )],
    );
    assert_eq!(later[0]["data"]["job"], *decoy);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", args.clone())])[0]["ok"],
        false
    );
    let mut exact = args;
    exact["expectedRevision"] = attached["revision"].clone();
    assert!(
        plan_wire(root, &[("asset_job_update", exact)])[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already has a source")
    );
    assert_eq!(tree(root), saved);
}

#[test]
fn asset_job_update_crops_and_resets_only_the_exact_saved_source_through_real_mcp() {
    let f = Fixture::new();
    let id = f.make(&f.prepare());
    let sibling = f.decoy();
    let root = &f.scope.root;
    let get = json!({"projectId":f.scope.project,"id":id});
    let details = plan_wire(root, &[("asset_job_get", get.clone())]);
    let start = &details[0]["data"]["job"];
    let selected = start["sourceArtifactId"].clone();
    let initial = tree(root);
    let args = json!({"projectId":f.scope.project,"id":id,"expectedRevision":start["revision"],
        "expectedSourceSha256":selected,"sourceCrop":{"x":7,"y":3,"width":20,"height":18}});
    let mut invalid = Vec::new();
    for (field, value) in [
        ("projectId", json!("project-otherOwner12")),
        ("id", json!(sibling.id)),
        ("expectedSourceSha256", json!("1".repeat(64))),
        ("target", json!("must not save a mixed request")),
        ("sourceCrop", json!({"x":50,"y":2,"width":99,"height":18})),
        (
            "sourceCrop",
            json!({"x":4294967295u64,"y":2,"width":2,"height":18}),
        ),
        ("sourceCrop", json!({"x":0,"y":0,"width":1,"height":18})),
        (
            "sourceCrop",
            json!({"x":0,"y":0,"width":2,"height":18,"path":"outside.png"}),
        ),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        invalid.push(("asset_job_update", bad));
    }
    let results = plan_wire(root, &invalid);
    assert!(
        results.iter().all(|body| body["ok"] == false),
        "{results:?}"
    );
    assert_eq!(tree(root), initial);
    let results = plan_wire(root, &[("asset_job_update", args.clone())]);
    assert_eq!(results[0]["ok"], true, "{results:?}");
    let cropped = &results[0]["data"]["job"];
    assert_eq!(cropped["sourceCrop"], args["sourceCrop"]);
    assert_eq!(cropped["source"], start["source"]);
    assert_eq!(cropped["target"], start["target"]);
    assert_eq!(cropped["stage"], "source");
    assert_eq!(results[0]["data"]["startsGeneration"], false);
    let after_crop = tree(root);
    assert_eq!(after_crop.len(), initial.len());
    assert!(
        initial
            .iter()
            .all(|(p, b)| p == Path::new(INDEX) || after_crop.get(p) == Some(b))
    );
    assert_eq!(
        plan_wire(root, &[("asset_job_update", args.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), after_crop);
    let mut exact = args;
    exact["expectedRevision"] = cropped["revision"].clone();
    assert_eq!(
        plan_wire(root, &[("asset_job_update", exact.clone())])[0]["data"]["job"]["revision"],
        cropped["revision"]
    );
    assert_eq!(tree(root), after_crop);

    exact["sourceCrop"] = Value::Null;
    let draft = open(&f.scope, &id).unwrap().draft;
    let preview = draft.source.as_ref().unwrap().preview(root, &id);
    let preview_bytes = fs::read(&preview).unwrap();
    fs::write(&preview, b"wrong bytes").unwrap();
    let damaged = tree(root);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", exact.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), damaged);
    fs::write(preview, preview_bytes).unwrap();
    let cleared = plan_wire(root, &[("asset_job_update", exact.clone())]);
    assert_eq!(cleared[0]["ok"], true, "{cleared:?}");
    assert!(cleared[0]["data"]["job"]["sourceCrop"].is_null());
    assert_eq!(tree(root), initial);

    // At Composition, even an exact revision/source cannot change the crop.
    let draft = open(&f.scope, &id).unwrap().draft;
    jobs::set_stage(root, &f.scope.project, &draft, Stage::Composition).unwrap();
    let active = plan_wire(root, &[("asset_job_get", get)]);
    exact["expectedRevision"] = active[0]["data"]["job"]["revision"].clone();
    let composed = tree(root);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", exact)])[0]["ok"],
        false
    );
    assert_eq!(tree(root), composed);
}

#[test]
fn asset_job_update_edits_only_one_exact_source_brief_through_real_mcp() {
    let f = Fixture::new();
    let id = f.make(&f.prepare());
    let decoy = f.decoy();
    let root = &f.scope.root;
    let get = json!({"projectId":f.scope.project,"id":id});
    let original = plan_wire(root, &[("asset_job_get", get.clone())]);
    let brief = &original[0]["data"];
    let before = tree(root);
    let args = json!({"projectId":f.scope.project,"id":id,"expectedRevision":brief["job"]["revision"],
        "name":"New arch","target":"Keep the northern arch and its two supports.",
        "inclusions":["Left support","Right support"],"dimensions":"4 m × 2 m"});
    let mut invalid = Vec::new();
    for (field, value) in [
        ("projectId", json!("project-otherOwner12")),
        ("id", json!(decoy.id)),
        ("stage", json!("composition")),
        ("sourceArtifactId", json!(f.image.sha256)),
        ("inclusions", json!(["Left\nRight"])),
        ("name", Value::Null),
    ] {
        let mut bad = args.clone();
        bad[field] = value;
        invalid.push(("asset_job_update", bad));
    }
    let results = plan_wire(root, &invalid);
    assert!(
        results.iter().all(|body| body["ok"] == false),
        "{results:?}"
    );
    assert_eq!(tree(root), before);

    let output = plan_wire(root, &[("asset_job_update", args.clone())]);
    assert_eq!(output[0]["ok"], true, "{output:?}");
    let changed = &output[0]["data"];
    assert_eq!(changed["job"]["name"], "New arch");
    assert_eq!(changed["job"]["target"], args["target"]);
    assert_eq!(changed["job"]["inclusions"], args["inclusions"]);
    assert_eq!(changed["job"]["exclusions"], brief["job"]["exclusions"]);
    assert_eq!(changed["job"]["dimensions"], args["dimensions"]);
    assert_eq!(changed["job"]["stage"], "source");
    assert_eq!(changed["job"]["source"], brief["job"]["source"]);
    assert_eq!(changed["job"]["sourceCrop"], brief["job"]["sourceCrop"]);
    assert_ne!(changed["job"]["revision"], brief["job"]["revision"]);
    assert_eq!(changed["startsGeneration"], false);
    let after = tree(root);
    assert!(
        before
            .iter()
            .all(|(p, bytes)| p == Path::new(INDEX) || after.get(p) == Some(bytes))
    );
    assert_eq!(after.len(), before.len());
    assert_eq!(
        Book::load(root)
            .unwrap()
            .drafts
            .iter()
            .find(|job| job.id == decoy.id),
        Some(&decoy)
    );
    assert_eq!(linked_job(&f.scope).unwrap().unwrap().id, id);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", args.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), after);
    let mut exact = args;
    exact["expectedRevision"] = changed["job"]["revision"].clone();
    assert_eq!(
        plan_wire(root, &[("asset_job_update", exact.clone())])[0]["data"]["job"]["revision"],
        changed["job"]["revision"]
    );
    assert_eq!(tree(root), after);

    let current = open(&f.scope, &id).unwrap().draft;
    let composing = jobs::set_stage(root, &f.scope.project, &current, Stage::Composition).unwrap();
    let as_composition = plan_wire(root, &[("asset_job_get", get.clone())]);
    exact["expectedRevision"] = as_composition[0]["data"]["job"]["revision"].clone();
    let saved = tree(root);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", exact.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), saved);
    let archive_ticket = jobs::archive::prepare(root, &f.scope.project, &composing).unwrap();
    jobs::archive::confirm(&archive_ticket, || Ok(())).unwrap();
    let archived = tree(root);
    assert_eq!(
        plan_wire(root, &[("asset_job_update", exact)])[0]["ok"],
        false
    );
    assert_eq!(tree(root), archived);
}

#[test]
fn plan_asset_create_stores_only_exact_manual_drafts_through_real_mcp() {
    let mut f = Fixture::new();
    let decoy = f.decoy();
    let (selected, second, gate) = (f.scope.task, f.other_task, f.dependency);
    f.edit(|b| {
        let p = b.new_id()?;
        b.plans.push(plan::Plan {
            id: p,
            name: "Winter gate".into(),
            ..Default::default()
        });
        for (id, name) in [(selected, "First task"), (second, "Second task")] {
            let task = b.task_mut(id)?;
            task.plan_id = Some(p);
            task.name = name.into();
        }
        b.task_mut(gate)?.status = Status::Todo;
        Ok(())
    });
    let root = &f.scope.root;
    let discovery = plan_wire(
        root,
        &[(
            "plan_get_context",
            json!({"kind":"plan","name":"Winter gate"}),
        )],
    );
    let details = &discovery[0]["data"];
    let first = details["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "First task")
        .unwrap();
    let second = details["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "Second task")
        .unwrap();
    let gallery = Gallery::open(root).unwrap();
    let concept = gallery.get(&f.concept).unwrap();
    let other_concept = gallery.get(&f.other_concept).unwrap();
    let mut args = json!({"projectId":f.scope.project,"id":details["target"]["id"],"kind":"plan",
        "taskId":first["id"],"intent":"asset","mode":"create","name":NAME,
        "assetMode":"composite","target":BRIEF,
        "conceptId":concept.id,"conceptRevision":concept.revision,
        "imageSha256":f.image.sha256,"expectedRevision":details["target"]["revision"]});
    let before = tree(root);
    let result = plan_wire(root, &[("plan_start", args.clone())]);
    assert!(
        result[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Exact prerequisite")
    );
    assert_eq!(tree(root), before);
    let (ready, ()) = f
        .board
        .update(root, |b| {
            b.task_mut(gate)?.status = Status::Done;
            Ok(())
        })
        .unwrap();
    let before = tree(root);
    // Identical source bytes in a different Gallery entry are not a match.
    let mut denied = args.clone();
    denied["expectedRevision"] = json!(ready.revision());
    denied["conceptId"] = json!(other_concept.id);
    denied["conceptRevision"] = json!(other_concept.revision);
    let result = plan_wire(
        root,
        &[("plan_start", args.clone()), ("plan_start", denied)],
    );
    assert!(result.iter().all(|body| body["ok"] == false), "{result:?}");
    assert_eq!(tree(root), before);
    args["expectedRevision"] = json!(ready.revision());
    let first_create = plan_wire(root, &[("plan_start", args.clone())]);
    assert_eq!(first_create[0]["ok"], true, "{first_create:?}");
    let created = &first_create[0]["data"];
    let job = created["assetJobId"].as_str().unwrap();
    assert_ne!(job, decoy.id);
    assert_eq!(created["stage"], "source");
    assert_eq!(created["imageGenerationMode"], "manual");
    assert_eq!(created["startsGeneration"], false);
    assert_eq!(index(root)["plannerLinks"].as_array().unwrap().len(), 1);
    let after_first = tree(root);
    assert_eq!(
        plan_wire(root, &[("plan_start", args.clone())])[0]["ok"],
        false
    );
    assert_eq!(tree(root), after_first);
    let mut resume = args.clone();
    for key in [
        "name",
        "conceptId",
        "conceptRevision",
        "imageSha256",
        "assetMode",
        "target",
    ] {
        resume.as_object_mut().unwrap().remove(key);
    }
    resume["mode"] = json!("resume");
    resume["assetJobId"] = json!(job);
    let resumed = plan_wire(root, &[("plan_start", resume)]);
    assert_eq!(resumed[0]["data"]["context"]["job"]["id"], job);
    assert_eq!(resumed[0]["data"]["context"]["job"]["stage"], "source");
    assert_eq!(tree(root), after_first);

    let mut second_args = args.clone();
    second_args["taskId"] = second["id"].clone();
    second_args["assetMode"] = json!("prop-set");
    second_args["conceptId"] = json!(other_concept.id);
    second_args["conceptRevision"] = json!(other_concept.revision);
    let second_created = plan_wire(root, &[("plan_start", second_args)]);
    assert_eq!(second_created[0]["ok"], true, "{second_created:?}");
    let prop = second_created[0]["data"]["assetJobId"].as_str().unwrap();
    assert_ne!(prop, job);
    let book = index(root);
    assert_eq!(book["plannerLinks"].as_array().unwrap().len(), 2);
    assert!(
        book["plannerLinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["jobId"] == prop && r["mode"] == "prop-set")
    );
    assert_eq!(Board::load(root).unwrap(), ready);
    assert_eq!(Gallery::open(root).unwrap(), gallery);
    let draft = open(&f.scope, job).unwrap().draft;
    let ticket = jobs::archive::prepare(root, &f.scope.project, &draft).unwrap();
    jobs::archive::confirm(&ticket, || Ok(())).unwrap();
    let archived = tree(root);
    let denied = plan_wire(root, &[("plan_start", args)]);
    assert_eq!(denied[0]["error"]["message"], ARCHIVED);
    assert_eq!(tree(root), archived);
}

#[test]
fn plan_asset_resume_keeps_exact_saved_stage_and_is_read_only_through_real_mcp() {
    let mut f = Fixture::new();
    let id = f.make(&f.prepare());
    let decoy = f.decoy();
    let opened = open(&f.scope, &id).unwrap();
    let draft = jobs::set_stage(
        &f.scope.root,
        &f.scope.project,
        &opened.draft,
        Stage::Composition,
    )
    .unwrap();
    let (selected, outsider) = (f.scope.task, f.other_task);
    f.edit(|b| {
        let p = b.new_id()?;
        let q = b.new_id()?;
        for (id, name) in [(p, "Selected Plan"), (q, "Other Plan")] {
            b.plans.push(plan::Plan {
                id,
                name: name.into(),
                ..Default::default()
            });
        }
        b.task_mut(selected)?.plan_id = Some(p);
        b.task_mut(outsider)?.plan_id = Some(q);
        Ok(())
    });


    let root = &f.scope.root;
    let discovery = plan_wire(
        root,
        &[
            (
                "plan_get_context",
                json!({"kind":"plan","name":"Selected Plan"}),
            ),
            (
                "plan_get_context",
                json!({"kind":"plan","name":"Other Plan"}),
            ),
        ],
    );
    let exact = &discovery[0]["data"];
    let other = &discovery[1]["data"];
    let args = json!({"projectId":f.scope.project,"id":exact["target"]["id"],
        "kind":"plan","intent":"asset","mode":"resume","assetJobId":id,
        "taskId":exact["tasks"][0]["id"],"expectedRevision":exact["target"]["revision"]});
    let mut calls = vec![("plan_start", args.clone()), ("plan_start", args.clone())];
    for (field, wrong) in [
        ("id", other["target"]["id"].clone()),
        ("taskId", other["tasks"][0]["id"].clone()),
        ("assetJobId", json!(decoy.id)),
        ("projectId", json!("project-otherOwner12")),
        ("expectedRevision", json!(f.board.revision() - 1)),
        ("mode", json!("create")),
        ("characterId", Value::Null),
    ] {
        let mut request = args.clone();
        request[field] = wrong;
        calls.push(("plan_start", request));
    }
    let original = tree(root);
    let result = plan_wire(root, &calls);
    assert_eq!(result[0], result[1]);
    assert_eq!(result[0]["ok"], true);
    assert_eq!(result[0]["data"]["context"]["job"]["id"], id);
    assert_eq!(result[0]["data"]["context"]["job"]["stage"], "composition");
    assert_eq!(result[0]["data"]["startsGeneration"], false);
    assert!(
        result[2..].iter().all(|body| body["ok"] == false),
        "{result:?}"
    );
    assert_eq!(tree(root), original);

    let ticket = jobs::archive::prepare(root, &f.scope.project, &draft).unwrap();
    let archive = jobs::archive::confirm(&ticket, || Ok(())).unwrap();
    let archived = tree(root);
    let result = plan_wire(root, &[("plan_start", args.clone())]);
    assert_eq!(result[0]["error"]["message"], ARCHIVED);
    assert_eq!(tree(root), archived);
    jobs::archive::restore(&archive.archived, &id, || Ok(())).unwrap();
    let restored = tree(root);
    let result = plan_wire(root, &[("plan_start", args.clone())]);
    assert_eq!(result[0]["data"]["context"]["job"]["stage"], "composition");
    assert_eq!(tree(root), restored);

    let original_source = root.join(&draft.source.as_ref().unwrap().members(&id)[0].0);
    let bytes = fs::read(&original_source).unwrap();
    fs::write(&original_source, b"damaged").unwrap();
    let damaged = tree(root);
    assert_eq!(plan_wire(root, &[("plan_start", args.clone())])[0]["ok"], false);
    assert_eq!(tree(root), damaged);
    fs::write(original_source, bytes).unwrap();
    let (blocked, ()) = f
        .board
        .update(root, |b| {
            b.task_mut(f.dependency)?.status = Status::Todo;
            Ok(())
        })
        .unwrap();
    let mut current = args;
    current["expectedRevision"] = json!(blocked.revision());
    let before = tree(root);
    let result = plan_wire(root, &[("plan_start", current)]);
    assert!(
        result[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Exact prerequisite")
    );
    assert_eq!(tree(root), before);
}

#[test]
fn planner_link_stays_owned_when_job_archived_and_requires_a_new_exact_open_after_restore() {
    let f = Fixture::new();
    let decoy = f.decoy();
    let admission = f.prepare();
    let id = f.make(&admission);
    let opened = open(&f.scope, &id).unwrap();
    let composing = jobs::set_stage(
        &f.scope.root,
        &f.scope.project,
        &opened.draft,
        Stage::Composition,
    )
    .unwrap();
    let old_open = open(&f.scope, &id).unwrap();
    let before = tree(&f.scope.root);
    let link = index(&f.scope.root)["plannerLinks"].clone();
    let prepare = jobs::archive::prepare(&f.scope.root, &f.scope.project, &composing).unwrap();
    assert!(prepare.job.planner_linked);
    let archived = jobs::archive::confirm(&prepare, || Ok(())).unwrap();
    assert_eq!(archived.active, vec![decoy]);
    assert_eq!(
        linked_job(&f.scope).unwrap(),
        Some(LinkedJob {
            id: id.clone(),
            archived: true
        })
    );
    assert_eq!(index(&f.scope.root)["plannerLinks"], link);
    assert!(old_open.recheck(&f.scope).is_err());
    assert_eq!(open(&f.scope, &id).err().unwrap(), ARCHIVED);
    assert_eq!(
        confirm(&admission, Mode::Composite, NAME, BRIEF, || panic!(
            "archived link admitted"
        ))
        .unwrap_err(),
        ARCHIVED
    );
    let backup = f.library.backup(&f.project, None).unwrap();
    let portable = f.library.restore(&backup).unwrap();
    let scope = Scope {
        root: portable.root,
        project: portable.info.id,
        task: f.scope.task,
    };
    assert_eq!(
        linked_job(&scope).unwrap(),
        Some(LinkedJob {
            id: id.clone(),
            archived: true
        })
    );
    assert_eq!(open(&scope, &id).err().unwrap(), ARCHIVED);
    let copy_archive = jobs::archive::list(&scope.root, &scope.project).unwrap();
    jobs::archive::restore(&copy_archive, &id, || Ok(())).unwrap();
    assert_eq!(open(&scope, &id).unwrap().draft.stage, Stage::Composition);
    assert_eq!(index(&scope.root)["plannerLinks"], link);
    jobs::archive::restore(&archived.archived, &id, || Ok(())).unwrap();
    assert_eq!(
        linked_job(&f.scope).unwrap(),
        Some(LinkedJob {
            id: id.clone(),
            archived: false
        })
    );
    let fresh = open(&f.scope, &id).unwrap();
    assert_eq!(fresh.draft.id, id);
    assert_eq!(fresh.draft.stage, Stage::Composition);
    assert!(old_open.recheck(&f.scope).is_err());
    assert_eq!(
        confirm(&admission, Mode::Composite, NAME, BRIEF, || panic!(
            "restored link admitted"
        ))
        .unwrap_err(),
        LINKED
    );
    assert_eq!(index(&f.scope.root)["plannerLinks"], link);
    let after = tree(&f.scope.root);
    assert_eq!(after.len(), before.len());
    for (path, bytes) in before {
        if path != Path::new(INDEX) {
            assert_eq!(after[&path], bytes, "{path:?}");
        }
    }
}

#[test]
fn planner_link_lossless_confirm_replay_and_portable_retained_stage() {
    let mut f = Fixture::new();
    let foreign = Fixture::new();
    assert_eq!(foreign.scope.task, f.scope.task);
    assert_ne!(foreign.scope.project, f.scope.project);
    let decoy = f.decoy();
    assert!(index(&f.scope.root)["plannerLinks"].is_null());
    let original = tree(&f.scope.root);
    let (prepared, preview) = prepare(f.scope.clone(), &f.board).unwrap();
    assert_eq!(preview, fs::read(f.image.thumb(&f.scope.root)).unwrap());
    assert_eq!(prepared.reference.concept_id, f.concept);
    assert_eq!(tree(&f.scope.root), original);
    assert!(linked_job(&f.scope).unwrap().is_none());

    // Drop the returned ID (e.g. the original foreground context closed).
    f.make(&prepared);
    let id = linked_job(&f.scope).unwrap().unwrap().id;
    assert_ne!(id, decoy.id);
    let opened = open(&f.scope, &id).unwrap();
    assert_eq!(opened.rows.len(), 2);
    assert!(opened.rows.contains(&decoy));
    assert_eq!(opened.draft.stage, Stage::Source);
    assert_eq!(opened.draft.image_generation_mode, ImageMode::Manual);
    assert_eq!(opened.draft.mode, Mode::Composite);
    assert_eq!(opened.draft.target, BRIEF);
    assert!(opened.draft.crop.is_none());
    let source = opened.draft.source.as_ref().unwrap();
    assert_eq!(source.gallery.as_ref().unwrap().concept_id, f.concept);
    assert_eq!(source.image, f.image);
    let members = source.members(&id);
    assert_eq!(
        fs::read(f.scope.root.join(&members[0].0)).unwrap(),
        fs::read(&f.picked).unwrap()
    );
    assert_eq!(fs::read(f.scope.root.join(&members[1].0)).unwrap(), preview);
    let after = tree(&f.scope.root);
    assert_eq!(after.len(), original.len() + 2);
    for (path, bytes) in &original {
        if path != Path::new(INDEX) {
            assert_eq!(after.get(path), Some(bytes), "{path:?}");
        }
    }
    // A fresh native reader and identical normalized confirmation are both
    // read-only; the commit hook must not run on replay.
    assert_eq!(
        confirm(
            &prepared,
            Mode::Composite,
            &format!(" {NAME} "),
            &format!("\n{BRIEF} "),
            || panic!("replay would write")
        )
        .unwrap(),
        id,
    );
    assert!(
        confirm(&prepared, Mode::PropSet, NAME, BRIEF, || panic!(
            "different request cannot write"
        ))
        .unwrap_err()
        .contains("Open that saved job")
    );
    assert!(open(&f.scope, &decoy.id).is_err());
    let sibling = Scope {
        task: f.other_task,
        ..f.scope.clone()
    };
    assert!(linked_job(&sibling).unwrap().is_none());
    assert!(open(&sibling, &id).is_err());
    assert!(open(&foreign.scope, &id).is_err());
    assert!(opened.recheck(&sibling).is_err());
    assert_eq!(tree(&f.scope.root), after);

    let composing = jobs::set_stage(
        &f.scope.root,
        &f.scope.project,
        &opened.draft,
        Stage::Composition,
    )
    .unwrap();
    let task = f.scope.task;
    f.edit(|board| {
        let owning = board.task_mut(task)?;
        owning.description = "The Planner text was edited later.".into();
        owning.archived = true;
        Ok(())
    });
    Gallery::open(&f.scope.root)
        .unwrap()
        .archive(&f.scope.root, &f.concept, true)
        .unwrap();
    let later = tree(&f.scope.root);
    assert_eq!(f.make(&prepared), id);
    assert_eq!(open(&f.scope, &id).unwrap().draft, composing);
    assert_eq!(tree(&f.scope.root), later);
    let archive = f.library.backup(&f.project, None).unwrap();
    let restored = f.library.restore(&archive).unwrap();
    assert_ne!(restored.info.id, f.scope.project);
    let copy = Scope {
        root: restored.root,
        project: restored.info.id,
        task,
    };
    let portable = tree(&copy.root);
    assert_eq!(
        linked_job(&copy).unwrap(),
        Some(LinkedJob {
            id: id.clone(),
            archived: false
        })
    );
    assert_eq!(open(&copy, &id).unwrap().draft, composing);
    assert_eq!(tree(&copy.root), portable);
    assert_eq!(portable[Path::new(INDEX)], later[Path::new(INDEX)]);
    assert_eq!(portable[&members[0].0], later[&members[0].0]);
    let mut bad = portable[&members[0].0].clone();
    bad[9] ^= 1;
    fs::write(copy.root.join(&members[0].0), bad).unwrap();
    let damaged = tree(&copy.root);
    assert!(open(&copy, &id).is_err());
    assert_eq!(
        linked_job(&copy).unwrap(),
        Some(LinkedJob {
            id: id.clone(),
            archived: false
        })
    );
    assert_eq!(tree(&copy.root), damaged);
}

#[test]
fn planner_link_refuses_denied_owners_stale_identity_and_managed_byte_changes() {
    let mut f = Fixture::new();
    let owner = f.scope.task;
    let dep = f.dependency;
    f.edit(|board| {
        let dep = board.task_mut(dep)?;
        dep.status = Status::Todo;
        dep.progress = 0;
        Ok(())
    });
    let before = tree(&f.scope.root);
    assert!(
        prepare(f.scope.clone(), &f.board)
            .err()
            .unwrap()
            .contains("Exact prerequisite")
    );
    assert_eq!(tree(&f.scope.root), before);
    f.edit(|board| {
        let dep = board.task_mut(dep)?;
        dep.status = Status::Done;
        dep.progress = 100;
        Ok(())
    });
    for (status, archived, why) in [
        (Status::Blocked, false, "marked blocked"),
        (Status::Cancelled, false, "Closed tasks"),
        (Status::Done, false, "Closed tasks"),
        (Status::Todo, true, "Archived tasks"),
    ] {
        f.edit(|board| {
            let task = board.task_mut(owner)?;
            task.status = status;
            task.progress = if status == Status::Done { 100 } else { 0 };
            task.archived = archived;
            Ok(())
        });
        let before = tree(&f.scope.root);
        assert!(
            prepare(f.scope.clone(), &f.board)
                .err()
                .unwrap()
                .contains(why)
        );
        assert_eq!(tree(&f.scope.root), before);
    }
    f.edit(|board| {
        board.task_mut(owner)?.archived = false;
        Ok(())
    });
    let prepared = f.prepare();
    let old_board = f.board.clone();
    let replacement = f.other_concept.clone();
    f.edit(|board| {
        board.task_mut(owner)?.concept_id = Some(replacement);
        Ok(())
    });
    let before = tree(&f.scope.root);
    assert!(
        prepare(f.scope.clone(), &old_board)
            .err()
            .unwrap()
            .contains("Planner")
    );
    assert!(
        confirm(&prepared, Mode::Composite, NAME, BRIEF, || panic!(
            "stale write"
        ))
        .unwrap_err()
        .contains("Planner")
    );
    assert_eq!(tree(&f.scope.root), before);

    // Even a same-revision noncooperating board replacement with identical
    // names and image hashes cannot substitute the exact task-to-concept pin.
    let prepared = f.prepare();
    let plan_file = f.scope.root.join(plan::FILE_NAME);
    let saved = fs::read(&plan_file).unwrap();
    let mut changed = serde_json::from_slice::<Value>(&saved).unwrap();
    let row = changed["tasks"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == owner)
        .unwrap();
    row["concept_id"] = json!(f.concept);
    fs::write(&plan_file, serde_json::to_vec(&changed).unwrap()).unwrap();
    let before = tree(&f.scope.root);
    assert!(
        confirm(&prepared, Mode::Composite, NAME, BRIEF, || panic!(
            "same-revision drift"
        ))
        .unwrap_err()
        .contains("Planner")
    );
    assert_eq!(tree(&f.scope.root), before);
    fs::write(plan_file, saved).unwrap();

    let prepared = f.prepare();
    let g = Gallery::open(&f.scope.root).unwrap();
    let g = g
        .update(
            &f.scope.root,
            &f.other_concept,
            None,
            Some("Renamed verified frame metadata"),
        )
        .unwrap();
    let before = tree(&f.scope.root);
    assert!(
        confirm(&prepared, Mode::PropSet, NAME, BRIEF, || panic!(
            "updated Gallery"
        ))
        .unwrap_err()
        .contains("Gallery")
    );
    assert_eq!(tree(&f.scope.root), before);
    let g = g.archive(&f.scope.root, &f.other_concept, true).unwrap();
    assert!(
        prepare(f.scope.clone(), &f.board)
            .err()
            .unwrap()
            .contains("archived")
    );
    g.archive(&f.scope.root, &f.other_concept, false).unwrap();
    for path in [f.image.path(&f.scope.root), f.image.thumb(&f.scope.root)] {
        let prepared = f.prepare();
        let original = fs::read(&path).unwrap();
        let mut changed = original.clone();
        changed[10] ^= 1;
        fs::write(&path, changed).unwrap();
        let before = tree(&f.scope.root);
        assert!(prepare(f.scope.clone(), &f.board).is_err());
        assert!(
            confirm(&prepared, Mode::PropSet, NAME, BRIEF, || panic!(
                "tampered Gallery"
            ))
            .is_err()
        );
        assert_eq!(tree(&f.scope.root), before);
        fs::write(path, original).unwrap();
    }
    assert!(linked_job(&f.scope).unwrap().is_none());
    assert!(!f.scope.root.join(SOURCES).exists());
}

#[test]
fn planner_link_failed_publication_and_competing_confirm_leave_one_owner() {
    let f = Fixture::new();
    let prepared = f.prepare();
    let before = tree(&f.scope.root);
    let original = f.image.path(&f.scope.root);
    let good = fs::read(&original).unwrap();
    let mut bad = good.clone();
    bad[10] ^= 1;
    for drift in [false, true] {
        let error = confirm(&prepared, Mode::PropSet, NAME, BRIEF, || {
            assert!(!f.scope.root.join(INDEX).exists());
            assert_eq!(fs::read_dir(f.scope.root.join(SOURCES)).unwrap().count(), 1);
            if drift {
                fs::write(&original, &bad).unwrap();
                Ok(())
            } else {
                Err("Stopped before publication.".into())
            }
        })
        .unwrap_err();
        if drift {
            assert!(error.contains("changed during creation"), "{error}");
            fs::write(&original, &good).unwrap();
        } else {
            assert_eq!(error, "Stopped before publication.");
        }
        assert!(linked_job(&f.scope).unwrap().is_none());
        assert!(!f.scope.root.join(SOURCES).exists());
        let mut after = tree(&f.scope.root);
        assert_eq!(after.remove(Path::new(jobs::LOCK)), Some(Vec::new()));
        assert_eq!(after, before);
    }
    let first = std::thread::scope(|s| {
        let (admitted_tx, admitted_rx) = std::sync::mpsc::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let first = s.spawn(|| {
            confirm(&prepared, Mode::PropSet, NAME, BRIEF, move || {
                admitted_tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                Ok(())
            })
        });
        admitted_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let second = confirm(&prepared, Mode::PropSet, NAME, BRIEF, || {
            panic!("competing save")
        });
        finish_tx.send(()).unwrap();
        assert!(second.unwrap_err().contains("busy"));
        first.join().unwrap().unwrap()
    });
    assert_eq!(
        confirm(&prepared, Mode::PropSet, NAME, BRIEF, || panic!(
            "replay saved twice"
        ))
        .unwrap(),
        first
    );
    let saved = open(&f.scope, &first).unwrap();
    assert_eq!(saved.rows.len(), 1);
    assert_eq!(saved.draft.mode, Mode::PropSet);
    assert_eq!(
        index(&f.scope.root)["plannerLinks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn planner_link_malformed_receipts_do_not_fall_back_to_another_draft() {
    let f = Fixture::new();
    let ordinary = f.decoy();
    let id = f.make(&f.prepare());
    let original = index(&f.scope.root);
    let authentic = original["plannerLinks"][0].clone();
    for (field, value) in [
        ("taskId", json!(f.other_task)),
        ("jobId", json!(ordinary.id)),
        ("sourceSha256", json!("0".repeat(64))),
        ("conceptId", json!(f.other_concept)),
        ("mode", json!("prop-set")),
    ] {
        let mut changed = original.clone();
        changed["plannerLinks"][0][field] = value;
        fs::write(
            f.scope.root.join(INDEX),
            serde_json::to_vec(&changed).unwrap(),
        )
        .unwrap();
        assert!(linked_job(&f.scope).is_err());
        assert!(open(&f.scope, &id).is_err());
        assert!(f.library.backup(&f.project, None).is_err());
    }
    let mut changed = original.clone();
    changed["plannerLinks"] = json!([authentic, authentic]);
    fs::write(
        f.scope.root.join(INDEX),
        serde_json::to_vec(&changed).unwrap(),
    )
    .unwrap();
    assert!(linked_job(&f.scope).is_err());
}

#[test]
fn planner_link_geometry_reads_without_a_lease_before_and_after_restore() {
    use jobs::catalog::{
        self, Decision,
        image_roles::{module_return, photo_export, readiness},
    };
    let f = Fixture::new();
    let id = confirm(&f.prepare(), Mode::PropSet, NAME, BRIEF, || Ok(())).unwrap();
    let (root, pid) = (&f.scope.root, f.scope.project.as_str());
    let shown = open(&f.scope, &id).unwrap().draft;
    let composition = jobs::set_stage(root, pid, &shown, Stage::Composition).unwrap();
    let input = json!({
        "projectId":pid, "id":id, "expectedRevision":catalog::revision(&composition,pid,b"workflow"),
        "items":[{"name":"Exact wall","route":"module","viewType":"wall","views":["front","side"],"depthEnabled":false}],
    });
    catalog::submit(root, pid, serde_json::from_value(input).unwrap()).unwrap();
    let pending = open(&f.scope, &id).unwrap().draft;
    let accepted = catalog::review(root, pid, &pending, Decision::Accept).unwrap();
    let mut draft = jobs::set_stage(root, pid, &accepted, Stage::Images).unwrap();
    for role in ["image:front", "image:side"] {
        draft =
            readiness::import_fixture_color(root, pid, &draft, "Exact wall", role, &f.picked, true);
    }
    let geometry = jobs::set_stage(root, pid, &draft, Stage::Geometry).unwrap();
    let export = photo_export::export(root, pid, &geometry).unwrap();
    assert!(export.current);
    // Start a clean display read after all writer handles were dropped.
    fs::remove_file(root.join(jobs::LOCK)).unwrap();
    let before = tree(root);
    let shown = open(&f.scope, &id).unwrap().draft;
    let photos = photo_export::latest_linked(root, pid, &shown)
        .unwrap()
        .unwrap();
    assert_eq!(photos.id, export.id);
    assert!(photos.current);
    assert_eq!(
        module_return::linked_rows(root, pid, &shown).unwrap().len(),
        1
    );
    assert_eq!(tree(root), before);
    assert!(!root.join(jobs::LOCK).exists());

    let archive = f.library.backup(&f.project, None).unwrap();
    let restored = f.library.restore(&archive).unwrap();
    let scope = Scope {
        root: restored.root,
        project: restored.info.id,
        task: f.scope.task,
    };
    let before = tree(&scope.root);
    assert!(!scope.root.join(jobs::LOCK).exists());
    let linked = open(&scope, &id).unwrap();
    assert_eq!(linked.draft, geometry);
    // Existing detached photo exports are not portable project files.
    // A linked Open must not look up or rebuild a removed derived cache.
    assert!(
        photo_export::latest_linked(&scope.root, &scope.project, &linked.draft)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        module_return::linked_rows(&scope.root, &scope.project, &linked.draft)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(tree(&scope.root), before);
    assert!(!scope.root.join(jobs::LOCK).exists());
    let earlier = linked.draft;
    jobs::set_stage(&scope.root, &scope.project, &earlier, Stage::Images).unwrap();
    let now = tree(&scope.root);
    assert!(photo_export::latest_linked(&scope.root, &scope.project, &earlier).is_err());
    assert!(module_return::linked_rows(&scope.root, &scope.project, &earlier).is_err());
    assert_eq!(tree(&scope.root), now);
}

#[test]
#[ignore = "requires the pinned stock desktop executable"]
fn planner_link_native_stdio_observes_exact_saved_draft_without_writes() {
    let f = Fixture::new();
    let foreign = Fixture::new();
    let id = f.make(&f.prepare());
    let original = tree(&f.scope.root);
    let binary = std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").expect("Set the pinned app path");
    let mut child = Command::new(binary)
        .arg("--project-mcp")
        .arg(&f.scope.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"asset_job_get","arguments":{"projectId":f.scope.project,"id":id}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"asset_job_get","arguments":{"projectId":foreign.scope.project,"id":id}}}),
    ] {
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 4);
    assert!(
        !replies[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"].as_str().unwrap().contains("planner_link"))
    );
    let job: Value =
        serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(job["ok"], true);
    assert_eq!(job["data"]["job"]["id"], id);
    assert_eq!(job["data"]["job"]["target"], BRIEF);
    assert_eq!(job["data"]["job"]["imageGenerationMode"], "manual");
    assert_eq!(job["data"]["job"]["stage"], "source");
    assert_eq!(job["data"]["job"]["sourceArtifactId"], f.image.sha256);
    assert_eq!(job["data"]["startsGeneration"], false);
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(tree(&f.scope.root), original);
}
