use super::*;
use crate::{
    asset_studio_jobs::catalog::image_roles::foliage::{self, STORE},
    production::asset_foliage as cards,
};
const SURFACE: &str = "asset_job_surface_run";
#[path = "project_mcp_asset_foliage_review_tests.rs"]
mod human_review_tests;

pub(super) fn foliage_item(scope: &Scope, job: &str, route: &str) -> Uuid {
    let state = job_get(scope, job);
    let item = state["workflow"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["route"] == route)
        .unwrap();
    Uuid::parse_str(item["id"].as_str().unwrap()).unwrap()
}

pub(super) fn foliage_args(scope: &Scope, job: &str, item: Uuid) -> J {
    let mut r = sheet_args(scope, job);
    r["mode"] = json!("foliage");
    r["itemId"] = json!(item);
    r
}

pub(super) fn views_with_alpha(base: &Path, scope: &Scope, job: &str, back: u8) -> jobs::Draft {
    let mut images =
        jobs::set_stage(&scope.root, &scope.id, &live(scope, job), Stage::Images).unwrap();
    for (i, tag) in ["front", "back", "side", "top"].into_iter().enumerate() {
        let (w, h) = [(296, 152), (136, 232), (184, 104), (120, 192)][i];
        let mut image = image::RgbaImage::new(w, h);
        for x in 4..w - 4 {
            for y in 4..h - 4 {
                if !(x > 10 + i as u32 && x < 30 && y > 5 && y < 29)
                    && (x / 7 + y / 9 + i as u32) % 4 != 2
                {
                    image.put_pixel(
                        x,
                        y,
                        image::Rgba([
                            50 + i as u8 * 30,
                            (x % 251) as u8,
                            (y % 249) as u8,
                            if i == 1 {
                                back
                            } else if y % 9 == 0 {
                                127
                            } else {
                                255
                            },
                        ]),
                    );
                }
            }
        }
        let file = base.join(format!("{tag}-{back}.png"));
        image.save(&file).unwrap();
        images = readiness::import_fixture_color(
            &scope.root,
            &scope.id,
            &images,
            "Unplaced Fern",
            &format!("foliage:{tag}"),
            &file,
            true,
        );
    }
    jobs::set_stage(&scope.root, &scope.id, &images, Stage::Geometry).unwrap()
}

#[test]
fn native_foliage_surface_refuses_nonfoliage_scope_and_invisible_accepted_view_without_writes() {
    let t = tempfile::tempdir().unwrap();
    let (_, scope, draft, _) = job(t.path(), Mode::PropSet, true, false, false);
    let leaf = foliage_item(&scope, &draft.id, "foliage");
    let module = foliage_item(&scope, &draft.id, "module");
    let reject = |args, reason| {
        let before = hashes(&scope.root);
        call(&scope, SURFACE, args, Some(reason));
        assert_eq!(hashes(&scope.root), before);
    };
    let req = foliage_args(&scope, &draft.id, leaf);
    reject(
        foliage_args(&scope, &draft.id, module),
        "exact current Foliage master",
    );
    reject(
        foliage_args(&scope, &draft.id, Uuid::new_v4()),
        "exact current Foliage master",
    );
    let mut extra = req.clone();
    extra["sharedSourceId"] = json!(Uuid::new_v4());
    reject(extra, "foliage itemId");
    let mut foreign = req.clone();
    foreign["projectId"] = json!("foreign");
    reject(foreign, "does not match this session");
    let mut stale = req.clone();
    stale["expectedRevision"] = json!(req["expectedRevision"].as_u64().unwrap() ^ 1);
    reject(stale, "exact accepted views changed");
    let mut unsafe_args = req.clone();
    unsafe_args["atlas"] = json!("/private/extra-file.png");
    reject(unsafe_args, "Unknown argument");
    reject(req, "Front needs a transparent background");
    views_with_alpha(t.path(), &scope, &draft.id, 127);
    reject(
        foliage_args(&scope, &draft.id, leaf),
        "Back has no visible pixels at the 0.5 alpha cutoff after fitting",
    );
    assert!(!scope.root.join(STORE).exists());
    let shown = live(&scope, &draft.id);
    jobs::set_stage(&scope.root, &scope.id, &shown, Stage::Assembly).unwrap();
    reject(foliage_args(&scope, &draft.id, leaf), "Open Geometry");
}

#[test]
#[ignore = "requires stock Blender 5.3 for real directed cards, GLB, packed BLEND and FBX"]
fn native_foliage_real_blender_preserves_pending_pair_exact_originals_replay_and_restore() {
    let t = tempfile::tempdir().unwrap();
    let (project, scope, draft, _) = job(t.path(), Mode::PropSet, true, false, false);
    let id = &draft.id;
    let item = foliage_item(&scope, id, "foliage");
    views_with_alpha(t.path(), &scope, id, 128);
    let request = foliage_args(&scope, id, item);
    let initial = job_get(&scope, id);
    let before = hashes(&scope.root);
    let result = call(&scope, SURFACE, request, None);
    assert_eq!(result["created"], true);
    assert_eq!(result["atlasStatus"], "pending");
    assert_eq!(result["geometryStatus"], "pending");
    assert_ne!(result["atlasCandidateId"], result["cardCandidateId"]);
    let folder = Path::new(result["directory"].as_str().unwrap());
    assert!(!folder.is_absolute() && folder.starts_with(STORE) && folder.components().count() == 4);
    let receipt = fs::read(scope.root.join(result["receiptPath"].as_str().unwrap())).unwrap();
    assert_eq!(result["receiptBytes"], receipt.len());
    assert_eq!(
        result["receiptSha256"],
        format!("{:x}", Sha256::digest(&receipt))
    );
    assert_eq!(
        result["receipt"],
        serde_json::from_slice::<J>(&receipt).unwrap()
    );
    let proof = &result["receipt"];
    assert_eq!(proof["planeCount"], 3);
    assert_eq!(proof["directedFaces"], 6);
    assert_eq!(proof["triangleCount"], 12);
    let views = proof["binding"]["views"].as_array().unwrap();
    assert_eq!(views.len(), 4);
    for (i, role) in ["front", "back", "side", "top"].into_iter().enumerate() {
        assert_eq!(views[i]["role"], role);
        let raw = fs::read(t.path().join(format!("{role}-128.png"))).unwrap();
        assert_eq!(views[i]["sha256"], format!("{:x}", Sha256::digest(raw)));
    }
    for output in proof["files"].as_array().unwrap() {
        let raw = fs::read(
            scope
                .root
                .join(folder)
                .join(output["name"].as_str().unwrap()),
        )
        .unwrap();
        assert_eq!(output["bytes"], raw.len());
        assert_eq!(output["sha256"], format!("{:x}", Sha256::digest(raw)));
    }
    let after = job_get(&scope, id);
    assert_eq!(after["workflow"]["acceptedCatalogCurrent"], true);
    assert_eq!(after["workflow"]["items"], initial["workflow"]["items"]);
    assert_eq!(
        after["workflow"]["instances"],
        initial["workflow"]["instances"]
    );
    assert_eq!(after["job"]["stage"], "geometry");
    assert_ne!(
        after["workflow"]["revision"],
        initial["workflow"]["revision"]
    );
    assert_eq!(
        after["workflow"]["foliageCards"][0]["verification"],
        "notChecked"
    );
    let unchanged = hashes(&scope.root);
    for (p, digest) in before {
        if p != Path::new(jobs::INDEX) {
            assert_eq!(unchanged[&p], digest);
        }
    }
    let shown = live(&scope, id);
    let read = foliage::views(&scope.root, &scope.id, &shown)
        .unwrap()
        .pop()
        .unwrap()
        .current
        .unwrap();
    let atlas = foliage::preview_atlas(&scope.root, &scope.id, &shown, &read).unwrap();
    let (_, model) = foliage::preview_cards(&scope.root, &scope.id, &shown, &read).unwrap();
    assert_eq!(atlas.dimensions(), (2048, 2048));
    assert_eq!(model.triangles, 12);
    assert_eq!(model.images[0].as_ref(), &atlas);
    let saved = hashes(&scope.root);
    let dup = call(&scope, SURFACE, foliage_args(&scope, id, item), None);
    assert_eq!(dup["created"], false);
    assert_eq!(dup["operationId"], result["operationId"]);
    assert_eq!(hashes(&scope.root), saved);

    let map = scope.root.join(folder).join(cards::MAP);
    let pristine = fs::read(&map).unwrap();
    let mut bad = pristine.clone();
    bad[17] ^= 1;
    fs::write(&map, &bad).unwrap();
    assert!(foliage::preview_atlas(&scope.root, &scope.id, &shown, &read).is_err());
    assert!(foliage::preview_cards(&scope.root, &scope.id, &shown, &read).is_err());
    let changed = hashes(&scope.root);
    call(
        &scope,
        SURFACE,
        foliage_args(&scope, id, item),
        Some("incomplete, damaged or unsafe"),
    );
    assert_eq!(hashes(&scope.root), changed);
    fs::write(map, pristine).unwrap();

    let backups = t.path().join("backups");
    fs::create_dir(&backups).unwrap();
    let backup = project.backup(&backups).unwrap();
    let restored = projects::Library::at(t.path().join("return"))
        .restore(&backup)
        .unwrap();
    let foreign = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(foreign.id, scope.id);
    let restored_draft = live(&foreign, id);
    let reread = foliage::views(&foreign.root, &foreign.id, &restored_draft)
        .unwrap()
        .pop()
        .unwrap()
        .current
        .unwrap();
    assert_eq!(read, reread);
    assert_eq!(
        foliage::preview_atlas(&foreign.root, &foreign.id, &restored_draft, &reread).unwrap(),
        atlas
    );
    assert_eq!(
        fs::read(foreign.root.join(folder).join("receipt.json")).unwrap(),
        receipt,
    );
}
