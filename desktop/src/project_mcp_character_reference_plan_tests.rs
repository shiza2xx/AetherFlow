use super::*;
use crate::production::{
    Face, Part, Route, Slot,
    character_reference_plan::{SourceScope, template},
};

#[test]
fn character_reference_plan_color_stdio_preserves_independent_depth_and_mixed_atomicity() {
    let tmp = tempfile::tempdir().unwrap();
    let library = projects::Library::at(tmp.path().join("library"));
    let project = library.create("Character plan contract").unwrap();
    let scope = Scope {
        root: project.root,
        id: project.info.id,
    };
    let source = tmp.path().join("guidance.png");
    image::RgbImage::from_pixel(44, 35, image::Rgb([210, 40, 20]))
        .save(&source)
        .unwrap();
    let cat = characters::Catalog::default()
        .create(&scope.root, "Snow traveller")
        .unwrap();
    let id = cat.selected().unwrap().id.clone();
    let gif = tmp.path().join("plan-only.gif");
    image::RgbaImage::from_pixel(32, 39, image::Rgba([64, 155, 185, 255]))
        .save(&gif)
        .unwrap();
    let catalog = cat
        .import_reference(&scope.root, &id, &source)
        .unwrap()
        .import_reference(&scope.root, &id, &gif)
        .unwrap();
    let card = catalog.get(&id).unwrap();
    let refs = card
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect::<Vec<_>>();
    let folder = card.path(&scope.root);
    let source_scope =
        |r: &Route| SourceScope::new(&scope.root, &scope.id, card, r.revision).unwrap();
    let req = |r: &Route, purpose| {
        json!({
            "projectId": scope.id, "id": id, "expectedRevision": r.revision,
            "expectedSourceSha256s": refs, "purpose":purpose
        })
    };
    let color_slot = Slot::View(Part::Head, Face::Front, false);
    let depth_slot = Slot::View(Part::Head, Face::Front, true);
    let unfilled_color = Slot::View(Part::Body, Face::Back, false);
    let context = "guided_manual_image_prompts_context";
    let save = "guided_manual_image_prompts_save";
    let original = Route::open(&folder)
        .unwrap()
        .advance(&folder, &refs)
        .unwrap();
    let earlier_color = call(&scope, context, req(&original, "color"), None);
    let before_no_plan = earlier_color["targets"].clone();
    assert!(earlier_color.get("referencePlan").is_none());

    let reopened = original.reopen(&folder, 0).unwrap();
    let enabled = source_scope(&reopened).set_enabled(true, || true).unwrap();
    let text = template()
        .lines()
        .map(|line| {
            if line.starts_with("- Assumption:") {
                "- Assumption: the unseen cuff mirrors the visible stitch spacing.".to_owned()
            } else if line.starts_with("- ") || line == "-" {
                "- Preserve the three narrow folds and the exact repeated stitching.".to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let saved = source_scope(&enabled).save(&text, || true).unwrap();
    assert_eq!(saved.completed, 0);
    let off = source_scope(&saved).set_enabled(false, || true).unwrap();
    let optional = off.advance(&folder, &refs).unwrap();
    let disabled = call(&scope, context, req(&optional, "color"), None);
    assert_eq!(disabled["targets"], before_no_plan);
    assert!(disabled.get("referencePlan").is_none());

    let reopened = optional.reopen(&folder, 0).unwrap();
    let enabled = source_scope(&reopened).set_enabled(true, || true).unwrap();
    let active = source_scope(&enabled).advance(&enabled).unwrap();
    let actual = call(&scope, context, req(&active, "color"), None);
    assert_eq!(actual["referencePlan"]["role"], "quoted-user-guidance");
    assert_eq!(actual["referencePlan"]["version"], 1);
    assert_eq!(actual["referencePlan"]["markdown"], text.trim());
    let hash = format!("{:x}", Sha256::digest(text.trim().as_bytes()));
    assert_eq!(actual["referencePlan"]["sha256"], hash);
    assert_eq!(
        actual["referencePlan"]["lineageSha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(actual["generationDispatched"], false);
    assert_ne!(actual["targets"], before_no_plan);
    assert!(
        actual["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("referencePlan").is_none())
    );
    let row = |d: &J, slot: Slot| {
        d["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["slotId"] == slot.key())
            .unwrap()["lineageHash"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let planned = row(&actual, unfilled_color);
    let color = active.ingest(&folder, color_slot, &source).unwrap();
    let depth = call(&scope, context, req(&color, "depth"), None);
    assert!(depth.get("referencePlan").is_none());
    let depth_lineage = row(&depth, depth_slot);
    let gif_member = card.references[1].source(&folder);
    let gif_bytes = fs::read(&gif_member).unwrap();
    let mut broken_gif = gif_bytes.clone();
    broken_gif[7] ^= 1;
    fs::write(&gif_member, broken_gif).unwrap();
    let frozen = hashes(&scope.root);
    call(
        &scope,
        context,
        req(&color, "color"),
        Some("exact saved source artwork"),
    );
    assert_eq!(
        call(&scope, context, req(&color, "depth"), None)["targets"],
        depth["targets"]
    );
    assert_eq!(hashes(&scope.root), frozen);
    fs::write(&gif_member, gif_bytes).unwrap();
    let current_color = call(&scope, context, req(&color, "color"), None);
    assert!(
        current_color["targets"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row["references"].as_array().unwrap())
            .all(|r| r["mime"] != "image/gif" && r["sha256"] != refs[1])
    );
    assert_ne!(planned, row(&disabled, unfilled_color));
    let prompt = "Exact one-line user text only. Neither the Markdown guide nor any hidden directions are pasted into it.";
    let args = |r: &Route, rows| {
        json!({
            "projectId":scope.id,"id":id,"expectedRevision":r.revision,"expectedSourceSha256s":refs,"outputs":rows
        })
    };
    let output = |slot: Slot, lineage: &str| json!({"slotId":slot.key(),"lineageHash":lineage,"prompt":prompt});
    let color_row = output(unfilled_color, &row(&current_color, unfilled_color));
    let color_saved = call(&scope, save, args(&color, vec![color_row]), None);
    assert_eq!(color_saved["saved"], 1);
    let route = Route::open(&folder).unwrap();
    let with_text = call(&scope, context, req(&route, "color"), None);
    let p = with_text["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["slotId"] == unfilled_color.key())
        .unwrap();
    assert_eq!(p["savedPrompt"], prompt);
    let path = folder
        .join(crate::production::FILES)
        .join(format!("{hash}.md"));
    let original_plan = fs::read(&path).unwrap();
    let mut changed = original_plan.clone();
    changed[0] ^= 1;
    fs::write(&path, changed).unwrap();
    let before = hashes(&scope.root);
    call(
        &scope,
        context,
        req(&route, "color"),
        Some("exact saved reference plan"),
    );
    let depth_again = call(&scope, context, req(&route, "depth"), None);
    assert_eq!(depth_again["targets"], depth["targets"]);
    let depth_row = output(depth_slot, &depth_lineage);
    call(
        &scope,
        save,
        args(
            &route,
            vec![depth_row.clone(), output(unfilled_color, &planned)],
        ),
        Some("exact saved reference plan"),
    );
    assert_eq!(hashes(&scope.root), before);
    let depth_saved = call(&scope, save, args(&route, vec![depth_row]), None);
    assert_eq!(depth_saved["saved"], 1);
    assert_eq!(depth_saved["stageAdvanced"], false);
    fs::write(path, original_plan).unwrap();
    let final_route = Route::open(&folder).unwrap();
    let p = call(&scope, context, req(&final_route, "color"), None);
    assert_eq!(p["referencePlan"], actual["referencePlan"]);
    assert_eq!(final_route.completed, 1);
}
