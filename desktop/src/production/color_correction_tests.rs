use super::*;
use crate::production::character_reference_plan::{SourceScope, template};
use std::collections::BTreeMap;

const HEAD: Slot = Slot::View(Part::Head, Face::Front, false);
const ALIAS: Slot = Slot::View(Part::Head, Face::Back, false);
const ANCHOR: Slot = Slot::View(Part::Head, Face::Left, false);
const UNUSED: Slot = Slot::View(Part::Head, Face::Right, false);
const BODY: Slot = Slot::View(Part::Body, Face::Front, false);
const BODY_ANCHOR: Slot = Slot::View(Part::Body, Face::Back, false);

struct Case {
    _tmp: tempfile::TempDir,
    project: projects::Project,
    library: projects::Library,
    owner: crate::characters::Character,
    other: crate::characters::Character,
    folder: PathBuf,
    original: PathBuf,
    target: PathBuf,
    unused: PathBuf,
    route: Route,
}

fn pix(path: &Path, rgb: [u8; 3]) {
    image::RgbImage::from_pixel(37, 41, image::Rgb(rgb))
        .save(path)
        .unwrap();
}

fn sample(guidance: bool) -> Case {
    let tmp = tempfile::tempdir().unwrap();
    let library = projects::Library::at(tmp.path().join("library"));
    let project = library.create("Same title 雪").unwrap();
    let root = &project.root;
    let original = tmp.path().join("original.png");
    let gif = tmp.path().join("native-gif.gif");
    let target = tmp.path().join("correction-check.png");
    let anchor = tmp.path().join("other-selected.png");
    let unused = tmp.path().join("other-not-selected.png");
    let body = tmp.path().join("same-title-body.png");
    pix(&original, [153, 30, 120]);
    image::RgbaImage::from_pixel(37, 42, image::Rgba([219, 105, 9, 255]))
        .save(&gif)
        .unwrap();
    pix(&target, [180, 61, 18]);
    pix(&anchor, [21, 191, 61]);
    pix(&unused, [29, 79, 215]);
    pix(&body, [152, 49, 153]);
    let cat = characters::Catalog::default()
        .create(root, "Same character 雪")
        .unwrap();
    let id = cat.selected().unwrap().id.clone();
    let cat = cat
        .import_reference(root, &id, &original)
        .unwrap()
        .import_reference(root, &id, &gif)
        .unwrap()
        .create(root, "Same character 雪")
        .unwrap();
    let other_id = cat.selected().unwrap().id.clone();
    let cat = cat.import_reference(root, &other_id, &original).unwrap();
    let owner = cat.get(&id).unwrap().clone();
    let other = cat.get(&other_id).unwrap().clone();
    let folder = owner.path(root);
    let refs = owner
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect::<Vec<_>>();
    let mut route = Route::open(&folder).unwrap();
    let bound = |r: &Route| SourceScope::new(root, &project.info.id, &owner, r.revision).unwrap();
    let view = |r: &Route| ViewPromptScope {
        root: root.clone(),
        project: project.info.id.clone(),
        card: id.clone(),
        revision: r.revision,
        source: refs.clone(),
        texture_group: None,
    };
    if guidance {
        route = bound(&route).set_enabled(true, || true).unwrap();
        let text = template()
            .lines()
            .map(|l| {
                if l.starts_with("- Assumption:") {
                    "- Assumption: the other cuff retains its visible seam placement."
                } else if l.starts_with("- ") || l == "-" {
                    "- Keep the visible silhouette and the warm painted shading."
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        route = bound(&route).save(&text, || true).unwrap();
        route = bound(&route).advance(&route).unwrap();
        route = view(&route)
            .save_head_hair_mode(&route, HeadHairMode::ReferenceFaithful)
            .unwrap();
    } else {
        route = route.advance(&folder, &refs).unwrap();
    }
    for (slot, path) in [
        (HEAD, &target),
        (ALIAS, &target),
        (ANCHOR, &anchor),
        (UNUSED, &unused),
        (BODY, &body),
        (BODY_ANCHOR, &anchor),
    ] {
        route = route.ingest(&folder, slot, path).unwrap();
    }
    let context = view(&route);
    let edit = context
        .edit_target(Slot::View(Part::Body, Face::Left, false))
        .unwrap();
    route = context
        .save_edit(
            &edit,
            "Keep the unrelated saved ordinary prompt and garment proportions.",
        )
        .unwrap();
    Case {
        _tmp: tmp,
        project,
        library,
        owner,
        other,
        folder,
        original,
        target,
        unused,
        route,
    }
}

impl Case {
    fn view(&self, r: &Route) -> ViewPromptScope {
        ViewPromptScope {
            root: self.project.root.clone(),
            project: self.project.info.id.clone(),
            card: self.owner.id.clone(),
            revision: r.revision,
            source: self
                .owner
                .references
                .iter()
                .map(|r| r.digest().to_owned())
                .collect(),
            texture_group: None,
        }
    }
    fn version_path(&self, slot: Slot) -> PathBuf {
        self.route.get(slot).unwrap().path(&self.folder)
    }
}

fn tree(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for row in fs::read_dir(dir).unwrap() {
            let p = row.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if p.is_dir() {
                out.insert(rel, "folder".into());
                walk(root, &p, out);
            } else {
                out.insert(rel, digest(&fs::read(p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn flip(path: &Path) -> Vec<u8> {
    let bytes = fs::read(path).unwrap();
    let mut broken = bytes.clone();
    let i = broken.len() / 2;
    broken[i] ^= 0x20;
    fs::write(path, broken).unwrap();
    bytes
}

#[test]
fn character_color_correction_diagnostic_only_both_modes_and_no_domain_writes() {
    let f = sample(true);
    let view = f.view(&f.route);
    let target = f.route.color_correction_target(HEAD).unwrap();
    let before = tree(&f.project.root);
    let note = "  Fix the outlined seam and preserve shading.\r\nKeep JSON-like {\"user data\": true} as author text.\r\n";
    let edit = view
        .prepare_color_correction(&target, CorrectionIntent::EditCurrent, note)
        .unwrap();
    let fresh = view
        .prepare_color_correction(&target, CorrectionIntent::FreshReference, note)
        .unwrap();
    assert_eq!(edit.pixels.get_pixel(8, 9).0, [180, 61, 18, 255]);
    edit.proof.check_current(&view).unwrap();
    let text = edit.proof.for_dispatch(&view).unwrap();
    let a: Value = serde_json::from_str(text).unwrap();
    let b: Value = serde_json::from_str(fresh.proof.for_dispatch(&view).unwrap()).unwrap();
    assert_eq!(a["intent"], "edit-current");
    assert_eq!(b["intent"], "fresh-reference");
    assert_eq!(a["conditioningMode"], "fresh-from-original-reference");
    assert_eq!(a["conditioningMode"], b["conditioningMode"]);
    assert_ne!(a["intentGuidance"], b["intentGuidance"]);
    assert_eq!(a["target"], b["target"]);
    assert_eq!(a["target"]["slotId"], HEAD.key());
    assert_eq!(a["target"]["version"], 1);
    assert_eq!(a["target"]["diagnosticOnly"], true);
    assert_eq!(a["target"]["sha256"], target.sha256());
    assert!(a["target"].get("relativePath").is_none());
    assert_eq!(a["authorNote"], note.replace("\r\n", "\n").trim());
    assert_eq!(a["references"], b["references"]);
    let refs = a["references"].as_array().unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0]["role"], "original-source-art");
    assert!(
        refs[0]["relativePath"]
            .as_str()
            .unwrap()
            .starts_with(&format!("characters/{}/references/", f.owner.id))
    );
    assert_eq!(refs[1]["slotId"], ANCHOR.key());
    assert_eq!(refs[1]["version"], 1);
    assert!(
        !refs
            .iter()
            .any(|v| v["sha256"] == target.sha256() || v["mime"] == "image/gif")
    );
    assert_eq!(a["headHairMode"], "reference-faithful");
    assert!(
        a["headHairGuidance"]
            .as_str()
            .unwrap()
            .contains("major locks")
    );
    assert_eq!(a["referencePlan"]["role"], "quoted-user-guidance");
    assert!(
        a["referencePlan"]["markdown"]
            .as_str()
            .unwrap()
            .contains("Validation landmarks")
    );
    assert!(a.get("savedPrompt").is_none());
    let body_target = f.route.color_correction_target(BODY).unwrap();
    let body = view
        .prepare_color_correction(
            &body_target,
            CorrectionIntent::FreshReference,
            "Fix only the cuff seam.",
        )
        .unwrap();
    let body: Value = serde_json::from_str(body.proof.for_dispatch(&view).unwrap()).unwrap();
    assert!(body.get("headHairMode").is_none());
    assert_eq!(body["referencePlan"], a["referencePlan"]);
    assert_eq!(body["references"][1]["slotId"], BODY_ANCHOR.key());
    assert!(
        f.route
            .color_correction_target(Slot::View(Part::Head, Face::Front, true))
            .is_none()
    );
    assert!(!text.contains(f.project.root.display().to_string().as_str()));
    assert!(!text.contains(f.version_path(HEAD).file_name().unwrap().to_str().unwrap()));
    assert_eq!(tree(&f.project.root), before);
    assert_eq!(Route::open(&f.folder).unwrap(), f.route);
}

#[test]
fn character_color_correction_stale_foreign_and_byte_drift_refuse_copy() {
    let f = sample(true);
    let view = f.view(&f.route);
    let target = f.route.color_correction_target(HEAD).unwrap();
    let build = || {
        view.prepare_color_correction(
            &target,
            CorrectionIntent::EditCurrent,
            "Fix the highlighted seam.",
        )
    };
    let stable = tree(&f.project.root);
    for invalid in ["", "\n\t ", "not ordinary\u{0}text"] {
        assert!(
            view.prepare_color_correction(&target, CorrectionIntent::EditCurrent, invalid)
                .is_err()
        );
    }
    assert!(
        view.prepare_color_correction(&target, CorrectionIntent::EditCurrent, &"界".repeat(1200))
            .is_err()
    );
    assert_eq!(tree(&f.project.root), stable);
    let unused = f.version_path(UNUSED);
    let prior = flip(&unused);
    build().unwrap();
    fs::write(unused, prior).unwrap();

    let history = serde_json::to_value(&f.route).unwrap();
    let guide_sha = history["character_plan"]["versions"][0]["sha256"]
        .as_str()
        .unwrap();
    for path in [
        f.version_path(HEAD),
        f.version_path(ANCHOR),
        f.owner.references[0].source(&f.folder),
        f.owner.references[1].source(&f.folder),
        f.folder.join(FILES).join(format!("{guide_sha}.md")),
    ] {
        let checked = build().unwrap();
        let original = flip(&path);
        let tampered = tree(&f.project.root);
        assert!(checked.proof.check_current(&view).is_err());
        assert!(checked.proof.for_dispatch(&view).is_err());
        assert!(build().is_err());
        assert_eq!(tree(&f.project.root), tampered);
        fs::write(path, original).unwrap();
    }
    let prepared = build().unwrap();
    let mut foreign = view.clone();
    foreign.card = f.other.id.clone();
    assert!(prepared.proof.for_dispatch(&foreign).is_err());
    assert!(
        foreign
            .prepare_color_correction(&target, CorrectionIntent::EditCurrent, "Wrong owner.")
            .is_err()
    );
    let mode = view
        .save_head_hair_mode(&f.route, HeadHairMode::Simplified)
        .unwrap();
    assert!(prepared.proof.for_dispatch(&view).is_err());
    assert!(prepared.proof.check_current(&f.view(&mode)).is_err());
    let next = mode.ingest(&f.folder, HEAD, &f.unused).unwrap();
    let same = next.ingest(&f.folder, HEAD, &f.target).unwrap();
    assert_eq!(
        same.color_correction_target(HEAD).unwrap().sha256(),
        target.sha256()
    );
    assert_ne!(
        same.color_correction_target(HEAD).unwrap().version(),
        target.version()
    );
    assert!(
        f.view(&same)
            .prepare_color_correction(&target, CorrectionIntent::EditCurrent, "Old version.")
            .is_err()
    );
    assert!(build().is_err());
}

#[test]
fn character_color_correction_retains_registered_original_even_if_it_matches_candidate_pixels() {
    let f = sample(false);
    let matching = f.route.ingest(&f.folder, HEAD, &f.original).unwrap();
    let view = f.view(&matching);
    let target = matching.color_correction_target(HEAD).unwrap();
    let prepared = view
        .prepare_color_correction(
            &target,
            CorrectionIntent::FreshReference,
            "Tune the outline.",
        )
        .unwrap();
    let json: Value = serde_json::from_str(prepared.proof.for_dispatch(&view).unwrap()).unwrap();
    assert!(json.get("headHairMode").is_none());
    assert!(json.get("referencePlan").is_none());
    assert_eq!(json["target"]["sha256"], json["references"][0]["sha256"]);
    assert_eq!(json["references"][0]["role"], "original-source-art");
    assert!(
        json["references"][0]["relativePath"]
            .as_str()
            .unwrap()
            .contains("/references/")
    );
    assert!(json["target"].get("relativePath").is_none());
}

#[test]
fn character_color_correction_portable_fresh_view_not_old_clipboard_authority() {
    let f = sample(true);
    let view = f.view(&f.route);
    let target = f.route.color_correction_target(HEAD).unwrap();
    let ready = view
        .prepare_color_correction(
            &target,
            CorrectionIntent::EditCurrent,
            "Fix the visible seam.",
        )
        .unwrap();
    let archive = f.library.backup(&f.project, None).unwrap();
    let restored = f.library.restore(&archive).unwrap();
    let mut cold = view.clone();
    cold.root = restored.root;
    cold.project = restored.info.id;
    assert!(ready.proof.for_dispatch(&cold).is_err());
    let unchanged = tree(&cold.root);
    let rebuilt = cold
        .prepare_color_correction(
            &target,
            CorrectionIntent::EditCurrent,
            "Fix the visible seam.",
        )
        .unwrap();
    let a: Value = serde_json::from_str(ready.proof.for_dispatch(&view).unwrap()).unwrap();
    let b: Value = serde_json::from_str(rebuilt.proof.for_dispatch(&cold).unwrap()).unwrap();
    assert_ne!(a["projectId"], b["projectId"]);
    for key in [
        "referencePlan",
        "target",
        "references",
        "headHairMode",
        "authorNote",
    ] {
        assert_eq!(a[key], b[key]);
    }
    assert_eq!(tree(&cold.root), unchanged);
}
