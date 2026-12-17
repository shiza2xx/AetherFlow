use super::*;

fn good(mark: &str) -> String {
    let mut text = "# Character reference plan\n".to_owned();
    for (i, h) in HEADINGS.iter().enumerate() {
        text.push_str(&format!(
            "\n## {h}\n- {}{mark}, with a visible seam and a fixed shoulder landmark.\n",
            if i == 2 {
                "Допущение: the back panel repeats the collar stitching. "
            } else {
                ""
            }
        ));
    }
    text
}

struct Fixture {
    temp: tempfile::TempDir,
    home: projects::Library,
    project: projects::Project,
    card: Character,
    source: PathBuf,
}

fn example(gif: bool, with_source: bool) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let home = projects::Library::at(temp.path().join("library"));
    let project = home.create("Same title").unwrap();
    let source = temp.path().join(if gif {
        "same-preview.gif"
    } else {
        "same-preview.png"
    });
    image::RgbaImage::from_pixel(36, 40, image::Rgba([179, 49, 90, 255]))
        .save(&source)
        .unwrap();
    let catalog = characters::Catalog::default()
        .create(&project.root, "Снежная стража")
        .unwrap();
    let card = catalog.selected().unwrap();
    let card = if with_source {
        catalog
            .import_reference(&project.root, &card.id, &source)
            .unwrap()
            .selected()
            .unwrap()
            .clone()
    } else {
        card.clone()
    };
    Fixture {
        temp,
        home,
        project,
        card,
        source,
    }
}

impl Fixture {
    fn folder(&self) -> PathBuf {
        self.card.path(&self.project.root)
    }
    fn scope(&self, route: &Route) -> SourceScope {
        SourceScope::new(
            &self.project.root,
            &self.project.info.id,
            &self.card,
            route.revision,
        )
        .unwrap()
    }
}

#[test]
fn character_reference_plan_validates_character_sections_and_utf16() {
    let text = good("A practical reference");
    assert_eq!(
        validate(&format!(" \r\n{}\r\n", text.replace('\n', "\r\n"))).unwrap(),
        text.trim()
    );
    assert!(validate(&template()).is_err());
    assert!(
        validate(&text.replace("## Painterly style", "## Different heading"))
            .unwrap_err()
            .contains("missing")
    );
    let placeholder = text.replace(
        "## Painterly style\n- A practical reference, with a visible seam and a fixed shoulder landmark.",
        "## Painterly style\n- [Replace this long placeholder with the visible paint guidance]",
    );
    assert!(
        validate(&placeholder)
            .unwrap_err()
            .contains("needs concrete")
    );
    assert!(
        validate(&text.replace("## Identity and proportions", "## identity AND proportions"))
            .is_ok()
    );
    assert!(
        validate(&text.replace(
            "## Visible evidence",
            "- Assumption: [TODO]\n\n## Visible evidence"
        ))
        .unwrap_err()
        .contains("Every hidden-part assumption")
    );
    let long = format!("{text}{}", "🌨".repeat(30_000));
    assert!(long.chars().count() < 60_000);
    assert!(validate(&long).unwrap_err().contains("longer"));
}

#[test]
fn character_reference_plan_source_gate_disable_empty_and_exact_gif_history() {
    let mut f = example(true, false);
    let initial = Route::open(&f.folder()).unwrap();
    assert!(!f.folder().join(INDEX).exists());
    assert!(
        !serde_json::to_value(&initial)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("character_plan")
    );
    let enabled = f.scope(&initial).set_enabled(true, || true).unwrap();
    assert_eq!(enabled.completed, 0);
    let empty = f.scope(&enabled);
    assert_eq!(empty.status().unwrap(), PlanStatus::Needed);
    assert_eq!(
        empty.save(&good("Winter dusk"), || true).err().as_deref(),
        Some(ART_MISSING)
    );
    assert!(empty.advance(&enabled).is_err());
    assert!(!f.folder().join(FILES).exists());
    let catalog = characters::Catalog::open(&f.project.root)
        .unwrap()
        .import_reference(&f.project.root, &f.card.id, &f.source)
        .unwrap();
    f.card = catalog.get(&f.card.id).unwrap().clone();
    assert!(
        empty
            .save(&good("Earlier empty request"), || true)
            .err()
            .unwrap()
            .contains("changed")
    );
    let active = f.scope(&enabled);
    assert_eq!(
        active.artwork(0).unwrap().get_pixel(10, 10).0,
        [179, 49, 90, 255]
    );
    assert!(
        enabled
            .advance(&f.folder(), &[f.card.references[0].digest().into()])
            .is_err()
    );
    let text = good("Winter dusk");
    let calls = std::cell::Cell::new(0);
    assert!(
        active
            .save(&text, || {
                let n = calls.get() + 1;
                calls.set(n);
                n < 3
            })
            .err()
            .unwrap()
            .contains("closed")
    );
    assert_eq!(Route::open(&f.folder()).unwrap(), enabled);
    assert!(!f.folder().join(FILES).exists());
    let saved = active.save(&text, || true).unwrap();
    assert_eq!(saved.completed, 0);
    assert_eq!(saved.revision, enabled.revision + 1);
    assert_eq!(f.scope(&saved).status().unwrap(), PlanStatus::Current(1));
    assert_eq!(f.scope(&saved).save(&text, || true).unwrap(), saved);
    let off = f.scope(&saved).set_enabled(false, || true).unwrap();
    assert_eq!(f.scope(&off).status().unwrap(), PlanStatus::Disabled);
    assert_eq!(f.scope(&off).history(1).unwrap(), text.trim());
    assert_eq!(
        off.clone()
            .advance(&f.folder(), &[f.card.references[0].digest().into()])
            .unwrap()
            .completed,
        1
    );
}

#[test]
fn character_reference_plan_stale_is_readonly_and_portable_checks_exact_versions() {
    let mut f = example(false, true);
    let first = good("First design");
    let initial = Route::open(&f.folder()).unwrap();
    let enabled = f.scope(&initial).set_enabled(true, || true).unwrap();
    let a = f.scope(&enabled).save(&first, || true).unwrap();
    let old = f.scope(&a);
    let old_member = plan_member(&f.folder(), a.character_plan.versions.last().unwrap());
    let original_hash = digest(&fs::read(&old_member).unwrap());
    let fresh_png = f.temp.path().join("added-shoulder-reference.png");
    image::RgbaImage::from_pixel(36, 40, image::Rgba([85, 65, 126, 255]))
        .save(&fresh_png)
        .unwrap();
    let catalog = characters::Catalog::open(&f.project.root)
        .unwrap()
        .import_reference(&f.project.root, &f.card.id, &fresh_png)
        .unwrap();
    f.card = catalog.get(&f.card.id).unwrap().clone();
    assert!(
        old.save(&good("Old late draft"), || true)
            .err()
            .unwrap()
            .contains("changed")
    );
    let active = f.scope(&a);
    assert_eq!(active.status().unwrap(), PlanStatus::Earlier);
    assert!(active.advance(&a).err().unwrap().contains("earlier"));
    let source = f.card.references[1].source(&f.folder());
    let original = fs::read(&source).unwrap();
    let mut damaged = original.clone();
    damaged[15] ^= 1;
    fs::write(&source, &damaged).unwrap();
    assert_eq!(active.history(1).unwrap(), first.trim());
    assert!(active.artwork(1).is_err());
    assert!(
        active
            .save(&good("Cannot adopt damaged source"), || true)
            .is_err()
    );
    fs::write(&source, &original).unwrap();
    // A deliberate save of even the same bytes under new exact artwork creates
    // a new immutable lineage, but still shares only that owned content file.
    let b = active.save(&first, || true).unwrap();
    let p = &b.character_plan.versions;
    assert_eq!(p[0].sha256, p[1].sha256);
    assert_ne!(p[0].lineage_sha256, p[1].lineage_sha256);
    let c = f
        .scope(&b)
        .save(&good("New checked plan"), || true)
        .unwrap();
    let foreign = example(false, true);
    assert_eq!(
        foreign.card.references[0].digest(),
        f.card.references[0].digest()
    );
    assert_ne!(foreign.card.id, f.card.id);
    assert!(foreign.scope(&Route::default()).history(1).is_err());
    let new_member = plan_member(&f.folder(), c.character_plan.versions.last().unwrap());
    let current = fs::read(&new_member).unwrap();
    let mut changed = current.clone();
    changed[0] ^= 1;
    fs::write(&new_member, &changed).unwrap();
    assert!(matches!(
        f.scope(&c).status().unwrap(),
        PlanStatus::Unverified(_)
    ));
    assert!(f.scope(&c).advance(&c).is_err());
    assert_eq!(f.scope(&c).history(1).unwrap(), first.trim());
    assert!(f.home.backup(&f.project, None).is_err());
    fs::write(&new_member, &current).unwrap();
    let next = f.scope(&c).advance(&c).unwrap();
    assert_eq!(next.completed, 1);
    assert_eq!(next.source.len(), 2);
    assert_eq!(digest(&fs::read(old_member).unwrap()), original_hash);
    let backup = f.home.backup(&f.project, None).unwrap();
    let restored = f.home.restore(&backup).unwrap();
    assert_ne!(restored.info.id, f.project.info.id);
    let folder = f.card.path(&restored.root);
    let route = Route::open(&folder).unwrap();
    assert_eq!(route, next);
    let replay =
        SourceScope::new(&restored.root, &restored.info.id, &f.card, next.revision).unwrap();
    assert_eq!(replay.history(2).unwrap(), first.trim());
    assert_eq!(replay.status().unwrap(), PlanStatus::Current(3));
    assert!(
        replay
            .save(&good("No writes from completed Source"), || true)
            .is_err()
    );
}
