use super::*;
use crate::production::{DepthPairState, Face, Part, Route, Slot};

#[test]
fn character_depth_reversed_scoped_stdio_batch_is_exact_and_keeps_empty_only_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let library = projects::Library::at(tmp.path().join("library"));
    let project = library.create("Same title").unwrap();
    let scope = Scope {
        root: project.root,
        id: project.info.id,
    };
    let root = &scope.root;
    let inbox = root.join("production-image-inbox");
    fs::create_dir(&inbox).unwrap();
    let color = inbox.join("red.png");
    let other = inbox.join("blue.png");
    let depth = inbox.join("depth.png");
    image::RgbImage::from_pixel(44, 35, image::Rgb([210, 40, 20]))
        .save(&color)
        .unwrap();
    image::RgbImage::from_pixel(44, 35, image::Rgb([17, 64, 205]))
        .save(&other)
        .unwrap();
    image::GrayImage::from_fn(44, 35, |x, y| image::Luma([(x * 3 + y * 2) as u8]))
        .save(&depth)
        .unwrap();
    let cat = characters::Catalog::default()
        .create(root, "Same title")
        .unwrap();
    let id = cat.selected().unwrap().id.clone();
    let card = cat.import_reference(root, &id, &color).unwrap();
    let card = card.selected().unwrap();
    let references = card
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect::<Vec<_>>();
    let folder = card.path(root);
    let initial = Route::open(&folder)
        .unwrap()
        .advance(&folder, &references)
        .unwrap();
    let head = Slot::View(Part::Head, Face::Front, true);
    let head_color = Slot::View(Part::Head, Face::Front, false);
    let body = Slot::View(Part::Body, Face::Left, true);
    let body_color = Slot::View(Part::Body, Face::Left, false);
    let row = |slot: Slot, path: &Path| {
        json!({
            "slot":slot.key(), "fileName":path.file_name().unwrap().to_str().unwrap(),
            "expectedSha256":format!("{:x}",Sha256::digest(fs::read(path).unwrap())),
        })
    };
    let run = |revision, views: Vec<J>, why| {
        call(
            &scope,
            "guided_view_batch_stage",
            json!({
                "projectId":scope.id,"characterId":id,"expectedRevision":revision,
                "expectedSourceSha256s":references,"views":views
            }),
            why,
        )
    };
    let before = hashes(root);
    run(
        initial.revision,
        vec![row(head, &depth), row(body_color, &color)],
        Some("matching Color view first"),
    );
    assert_eq!(hashes(root), before);
    let checked = run(
        initial.revision,
        vec![
            row(head, &depth),
            row(body, &depth),
            row(head_color, &color),
            row(body_color, &color),
        ],
        None,
    );
    let current = Route::open(&folder).unwrap();
    assert_eq!(checked["revision"], initial.revision + 1);
    assert_eq!(checked["stageAdvanced"], false);
    assert_eq!(checked["reviewApproved"], false);
    assert_eq!(checked["views"][0]["slot"], head.key());
    assert_eq!(
        current.depth_pair_state(head, None),
        DepthPairState::Matched
    );
    assert_eq!(
        current.depth_pair_state(body, None),
        DepthPairState::Matched
    );
    let after = hashes(root);
    run(
        initial.revision,
        vec![row(head, &depth)],
        Some("revision changed"),
    );
    run(current.revision, vec![row(head, &depth)], Some("occupied"));
    assert_eq!(hashes(root), after);
    let replacement = current.ingest(&folder, head_color, &other).unwrap();
    let changed = hashes(root);
    assert_eq!(
        replacement.depth_pair_state(head, None),
        DepthPairState::EarlierColor
    );
    assert_eq!(
        replacement.depth_pair_state(body, None),
        DepthPairState::Matched
    );
    run(
        replacement.revision,
        vec![row(head, &depth)],
        Some("occupied"),
    );
    assert_eq!(hashes(root), changed);
}
