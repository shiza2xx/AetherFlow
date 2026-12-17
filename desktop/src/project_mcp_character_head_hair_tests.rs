use super::*;
use crate::production::{
    Face, HeadHairMode, Part, Route, Slot, ViewPromptScope,
    character_reference_plan::{SourceScope, template},
};

#[test]
fn character_head_hair_real_stdio_only_head_lineages_change_and_plan_stays_exact() {
    let tmp = tempfile::tempdir().unwrap();
    let library = projects::Library::at(tmp.path().join("library"));
    let project = library.create("Head Color proof").unwrap();
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let source = tmp.path().join("same-colored-artwork.png");
    let depth_file = tmp.path().join("depth.png");
    image::RgbImage::from_pixel(36, 32, image::Rgb([171, 37, 89]))
        .save(&source)
        .unwrap();
    image::GrayImage::from_fn(36, 32, |x, y| image::Luma([(3 * x + 2 * y) as u8]))
        .save(&depth_file)
        .unwrap();
    let catalog = characters::Catalog::default()
        .create(&scope.root, "Aster 雪")
        .unwrap();
    let id = catalog.selected().unwrap().id.clone();
    let catalog = catalog
        .import_reference(&scope.root, &id, &source)
        .unwrap()
        .create(&scope.root, "Aster 雪")
        .unwrap();
    let other_id = catalog.selected().unwrap().id.clone();
    let catalog = catalog
        .import_reference(&scope.root, &other_id, &source)
        .unwrap();
    let card = catalog.get(&id).unwrap();
    let other = catalog.get(&other_id).unwrap();
    let folder = card.path(&scope.root);
    let other_folder = other.path(&scope.root);
    let refs = card
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(other.references[0].digest(), refs[0]);
    let other_start = Route::open(&other_folder)
        .unwrap()
        .advance(&other_folder, &refs)
        .unwrap();
    let source_scope =
        |r: &Route| SourceScope::new(&scope.root, &scope.id, card, r.revision).unwrap();
    let view = |r: &Route| ViewPromptScope {
        root: scope.root.clone(),
        project: scope.id.clone(),
        card: id.clone(),
        revision: r.revision,
        source: refs.clone(),
        texture_group: None,
    };
    let start = Route::open(&folder).unwrap();
    assert!(
        !serde_json::to_value(&start)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("head_hair_mode")
    );
    let enabled = source_scope(&start).set_enabled(true, || true).unwrap();
    let plan = template()
        .lines()
        .map(|s| {
            if s.starts_with("- Assumption:") {
                "- Assumption: The hidden collar continues the same two painted seams.".into()
            } else if s.starts_with("- ") || s == "-" {
                "- Match the hand painted cuff and keep the off-centre seam and collar.".into()
            } else {
                s.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let planned = source_scope(&enabled).save(&plan, || true).unwrap();
    let head_front = Slot::View(Part::Head, Face::Front, false);
    let head_back = Slot::View(Part::Head, Face::Back, false);
    let body_back = Slot::View(Part::Body, Face::Back, false);
    let head_depth = Slot::View(Part::Head, Face::Front, true);
    assert!(
        view(&planned)
            .save_head_hair_mode(&planned, HeadHairMode::Simplified)
            .is_err()
    );
    let ready = source_scope(&planned)
        .advance(&planned)
        .unwrap()
        .ingest(&folder, head_front, &source)
        .unwrap()
        .ingest(&folder, head_depth, &depth_file)
        .unwrap();
    let old_scope = view(&ready);
    let read = "guided_manual_image_prompts_context";
    let save = "guided_manual_image_prompts_save";
    let context = |realm: &Scope, card_id: &str, r: &Route, purpose| {
        call(
            realm,
            read,
            json!({
                "projectId":realm.id,"id":card_id,"expectedRevision":r.revision,
                "expectedSourceSha256s":refs,"purpose":purpose
            }),
            None,
        )
    };
    let depth_before = context(&scope, &id, &ready, "depth");
    let baseline = context(&scope, &id, &ready, "color");
    assert!(
        baseline["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("headHairMode").is_none() && r.get("headHairGuidance").is_none())
    );
    let rows = |v: &J, part| {
        v["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["part"] == part)
            .cloned()
            .collect::<Vec<_>>()
    };
    let find = |v: &J, s: Slot| {
        v["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["slotId"] == s.key())
            .unwrap()
            .clone()
    };
    let arg = |r: &Route, slot: Slot, lineage: &J, text| {
        json!({
            "projectId":scope.id,"id":id,"expectedRevision":r.revision,"expectedSourceSha256s":refs,
            "outputs":[{"slotId":slot.key(),"lineageHash":lineage,"prompt":text}]
        })
    };
    let body_text = "Keep the deliberately uneven textile seam, with dark silver fastenings.";
    call(
        &scope,
        save,
        arg(
            &ready,
            body_back,
            &find(&baseline, body_back)["lineageHash"],
            body_text,
        ),
        None,
    );
    let pre = Route::open(&folder).unwrap();
    let saved_body = context(&scope, &id, &pre, "color");
    let fixed = hashes(&scope.root);
    assert!(
        old_scope
            .save_head_hair_mode(&ready, HeadHairMode::Simplified)
            .is_err()
    );
    assert_eq!(hashes(&scope.root), fixed);
    let before = fs::read(card.references[0].source(&folder)).unwrap();
    let mut changed = before.clone();
    changed[15] ^= 1;
    let art = card.references[0].source(&folder);
    fs::write(&art, changed).unwrap();
    let altered = hashes(&scope.root);
    assert!(
        view(&pre)
            .save_head_hair_mode(&pre, HeadHairMode::Simplified)
            .is_err()
    );
    assert_eq!(hashes(&scope.root), altered);
    fs::write(&art, &before).unwrap();
    let a = view(&pre)
        .save_head_hair_mode(&pre, HeadHairMode::Simplified)
        .unwrap();
    assert_eq!(a.revision, pre.revision + 1);
    assert_eq!(a.completed, pre.completed);
    assert_eq!(a.items, pre.items);
    assert_eq!(a.source, pre.source);
    let mut expected = fixed;
    let route_file = folder
        .join(crate::production::INDEX)
        .strip_prefix(&scope.root)
        .unwrap()
        .to_path_buf();
    let mut after = hashes(&scope.root);
    expected.remove(&route_file);
    after.remove(&route_file);
    assert_eq!(after, expected);
    let features = context(&scope, &id, &a, "color");
    assert_eq!(features["referencePlan"], saved_body["referencePlan"]);
    assert_eq!(rows(&features, "body"), rows(&saved_body, "body"));
    assert_eq!(
        context(&scope, &id, &a, "depth")["targets"],
        depth_before["targets"]
    );
    assert_eq!(Route::open(&other_folder).unwrap(), other_start);
    let untouched = context(&scope, &other_id, &other_start, "color");
    assert!(
        untouched["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("headHairMode").is_none())
    );
    let new_head = rows(&features, "head");
    assert_eq!(new_head.len(), 4);
    for (now, old) in new_head.iter().zip(rows(&saved_body, "head")) {
        assert_eq!(now["slotId"], old["slotId"]);
        assert_eq!(now["headHairMode"], "simplified");
        assert!(
            now["headHairGuidance"]
                .as_str()
                .unwrap()
                .contains("only the hair geometry")
        );
        assert_ne!(now["lineageHash"], old["lineageHash"]);
        assert_eq!(now["references"], old["references"]);
        assert_eq!(now["state"], old["state"]);
    }
    let head_text = "User-controlled actual pasted wording. Visible eye highlight is unchanged.";
    let no_write = hashes(&scope.root);
    let stale = call(
        &scope,
        save,
        arg(
            &a,
            head_back,
            &find(&saved_body, head_back)["lineageHash"],
            head_text,
        ),
        None,
    );
    assert_eq!(stale["results"][0]["status"], "stale-lineage");
    assert_eq!(hashes(&scope.root), no_write);
    let valid = call(
        &scope,
        save,
        arg(
            &a,
            head_back,
            &find(&features, head_back)["lineageHash"],
            head_text,
        ),
        None,
    );
    assert_eq!(valid["saved"], 1);
    let a = Route::open(&folder).unwrap();
    let a_view = view(&a);
    let visible = a_view.visible().unwrap();
    let head = visible
        .current
        .iter()
        .find(|p| p.slot == head_back)
        .unwrap()
        .clone();
    assert_eq!(a_view.checked_copy(&head).unwrap().0, head_text);
    let b = a_view
        .save_head_hair_mode(&a, HeadHairMode::ReferenceFaithful)
        .unwrap();
    assert!(a_view.checked_copy(&head).is_err());
    assert!(view(&b).checked_copy(&head).is_err());
    let b_context = context(&scope, &id, &b, "color");
    assert_eq!(b_context["referencePlan"], features["referencePlan"]);
    assert_eq!(rows(&b_context, "body"), rows(&features, "body"));
    for (now, old) in rows(&b_context, "head").iter().zip(new_head) {
        assert_eq!(now["headHairMode"], "reference-faithful");
        assert_ne!(now["lineageHash"], old["lineageHash"]);
    }
    assert!(find(&b_context, head_back)["savedPrompt"].is_null());
    assert_eq!(
        view(&b)
            .save_head_hair_mode(&b, HeadHairMode::ReferenceFaithful)
            .unwrap(),
        b
    );
    let back = view(&b)
        .save_head_hair_mode(&b, HeadHairMode::Simplified)
        .unwrap();
    let back_context = context(&scope, &id, &back, "color");
    assert_eq!(
        find(&back_context, head_back)["lineageHash"],
        find(&features, head_back)["lineageHash"]
    );
    assert_eq!(find(&back_context, head_back)["savedPrompt"], head_text);
    let backup = library.backup(&project, None).unwrap();
    let restored = library.restore(&backup).unwrap();
    let portable = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(portable.id, scope.id);
    assert_eq!(Route::open(&card.path(&portable.root)).unwrap(), back);
    let restored_context = context(&portable, &id, &back, "color");
    assert_eq!(restored_context["referencePlan"], features["referencePlan"]);
    assert_eq!(find(&restored_context, head_back)["savedPrompt"], head_text);
    assert_eq!(
        find(&restored_context, head_back)["headHairMode"],
        "simplified"
    );
    assert_eq!(find(&restored_context, body_back)["savedPrompt"], body_text);
}
