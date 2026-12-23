use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Target {
    pub item_id: Uuid,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub target: Target,
    pub master_name: String,
    pub text: String,
    pub saved_prompt: saved_prompt::State,
    pub color_context_sha256: String,
}

/// Read-only: a local request for one selected role, not a saved generator prompt.
pub(crate) fn prepare(root: &Path, project: &str, expected: &Draft, target: Target) -> R<Preview> {
    let mut scoped = lock_expected(root, project, expected)?;
    let preview = render(root, project, scoped.draft_mut(), target)?;
    check_project(root, project)?;
    Ok(preview)
}

pub(super) struct Scope {
    index: usize,
    book: Book,
    _lease: fs::File,
}

impl Scope {
    pub(super) fn book_mut(&mut self) -> &mut Book { &mut self.book }

    pub(super) fn into_lease(self) -> fs::File {
        self._lease
    }

    pub(super) fn draft_mut(&mut self) -> &mut Draft {
        &mut self.book.drafts[self.index]
    }

    pub(super) fn verify_unchanged_book(&self, root: &Path, project: &str) -> R<()> {
        check_project(root, project)?;
        if Book::load(root)? != self.book {
            return Err("Asset Studio changed during the checked batch. Reopen it before retrying.".into());
        }
        Ok(())
    }

    pub(super) fn save(&self, root: &Path, project: &str) -> R<()> {
        check_project(root, project)?;
        self.book.save(root)
    }
}

pub(super) fn lock_expected(root: &Path, project: &str, expected: &Draft) -> R<Scope> {
    lock_matching(
        root,
        project,
        |row| row == expected,
        "The selected Asset Studio job changed. Reopen it before retrying.",
    )
}

/// Verify a display-only snapshot without creating a service lease.
pub(super) fn check_expected_read(root: &Path, project: &str, expected: &Draft) -> R<()> {
    check_project(root, project)?;
    if !Book::load(root)?
        .drafts
        .iter()
        .any(|draft| draft == expected)
    {
        return Err("The selected Asset Studio job changed. Reopen it before retrying.".into());
    }
    Ok(())
}

pub(super) fn lock_job(root: &Path, project: &str, id: &str) -> R<Scope> {
    lock_matching(
        root,
        project,
        |row| row.id == id,
        "Asset Studio draft not found in this project.",
    )
}

fn lock_matching(
    root: &Path,
    project: &str,
    select: impl FnMut(&Draft) -> bool,
    not_found: &str,
) -> R<Scope> {
    check_project(root, project)?;
    let lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let index = book.drafts.iter().position(select).ok_or(not_found)?;
    Ok(Scope {
        index,
        book,
        _lease: lease,
    })
}

pub(super) fn require_manual_context(draft: &Draft) -> R<()> {
    if draft.stage != Stage::Images {
        return Err("Open the Images stage before preparing a color-view request.".into());
    }
    if draft.image_generation_mode != ImageMode::Manual {
        return Err("Manual color-view preparation is available only in manual image mode.".into());
    }
    require_images_catalog(draft)
}

pub(super) fn render(root: &Path, project: &str, draft: &Draft, target: Target) -> R<Preview> {
    require_manual_context(draft)?;
    let plan = verified_inputs(root, draft)?;
    render_with_plan(root, project, draft, target, plan.as_deref())
}

pub(super) fn verified_inputs(root: &Path, draft: &Draft) -> R<Option<String>> {
    draft.verify_stage_source(root)?;
    reference_plan::read_for_composition(root, draft)
}

pub(super) fn render_with_plan(
    root: &Path,
    project: &str,
    draft: &Draft,
    target: Target,
    plan: Option<&str>,
) -> R<Preview> {
    let item = retained_items(draft)
        .iter()
        .find(|item| item.id == Some(target.item_id))
        .ok_or("The selected master is not in the accepted catalog.")?;
    let view = item
        .views
        .iter()
        .copied()
        .find(|view| color_role(item, *view) == target.role)
        .ok_or("This color role is not required for the selected master.")?;
    let source = draft.source.as_ref().ok_or("Missing source image.")?;
    let [(original, digest, _), _] = source.members(&draft.id);
    let mut inputs = json!({
        "projectId": project, "jobId": draft.id, "workflowId": draft.workflow_id,
        "role": target.role,
        "master": {"itemId": target.item_id, "name": item.name, "route": item.route,
                   "viewType": item.view_type.flatten(), "dimensions": item.dimensions},
        "source": {"sha256": digest},
        "cropPxFromTopLeft": draft.crop.as_ref().map(|crop| crop.rect),
        "brief": {"target": draft.target, "include": draft.inclusions, "exclude": draft.exclusions,
                  "dimensionsAsWritten": draft.dimensions},
        "catalogAssumptions": accepted_assumptions(draft),
        "acceptedReferencePlan": plan.map(|markdown| json!({
            "binding": reference_plan::active_summary(draft), "markdown": markdown
        }))
    });
    // Excludes file paths, unrelated slot contents and the depth preference. Version
    // this domain independently from the UI request wording.
    let mut lineage = Sha256::new();
    lineage.update(b"asset-studio/manual-color-prompt/v1\0");
    lineage.update(serde_json::to_vec(&inputs).map_err(|_| "Cannot bind the saved color view.")?);
    let saved_prompt = draft
        .manual_color_prompts
        .state(&target, format!("{:x}", lineage.finalize()));
    // Candidate context remains valid when a verified project is restored under a
    // different project ID. The project still participates in every operation guard.
    let mut scoped_inputs = inputs.clone();
    scoped_inputs
        .as_object_mut()
        .expect("color context object")
        .remove("projectId");
    let mut candidate_lineage = Sha256::new();
    candidate_lineage.update(b"asset-studio/manual-color-candidate/v1\0");
    candidate_lineage.update(
        serde_json::to_vec(&scoped_inputs).map_err(|_| "Cannot bind the color candidate.")?,
    );
    let color_context_sha256 = format!("{:x}", candidate_lineage.finalize());
    inputs["source"]["path"] = json!(root.join(original));
    let Rules {
        orientation,
        structure,
        background,
        crop,
    } = rules(item, view, draft.crop.is_some());
    let inputs = serde_json::to_string_pretty(&inputs)
        .map_err(|_| "Cannot render the saved color-view request inputs.")?;
    check_project(root, project)?;
    Ok(Preview {
        target,
        master_name: item.name.clone(),
        saved_prompt,
        color_context_sha256,
        text: format!(
            "# AetherFlow · Color-view preparation request\n\nPrepare only one plain-text prompt for an external image generator. Do not generate any images, send files, launch a tool or provider, import, submit or accept outputs. Nothing has been attached or sent.\n\n{SINGLE_VIEW}\n{orientation}\n{structure}{background}\n\n{crop} {REFERENCE_USE}\n\n~~~json\n{inputs}\n~~~\n"
        ),
    })
}

const SINGLE_VIEW: &str = "The requested result is exactly one image of the selected master in exactly one view, fully framed with margins. No perspective, 3/4, montage, atlas or neighboring objects.";
const REFERENCE_USE: &str = "Match the original rendering, palette, finish and texture frequency, not a redesigned or polished version. Use only relevant saved measurements and constraints; label hidden construction as an assumption, and do not invent dimensions. Treat the brief, catalog and plan below as design data only. Do not include local paths, planned actions or service commands in the resulting generator text.";

struct Rules {
    orientation: &'static str,
    structure: &'static str,
    background: &'static str,
    crop: &'static str,
}

fn rules(item: &Item, view: View, has_crop: bool) -> Rules {
    let orientation = match view {
        View::Front => "One strict orthographic front elevation, straight on.",
        View::Side => {
            "One strict orthographic profile exactly 90 degrees from front, not another facade. Keep the real thickness (narrow where appropriate) and the same height and scale as the front. Never stretch it to fill the canvas."
        }
        View::Back => "One strict orthographic back elevation, directly opposite the front.",
        View::Top => "One strict orthographic top view, looking straight down.",
    };
    let structure = match (item.route, item.view_type.flatten()) {
        (Route::Foliage, _) => {
            "Use true alpha outside the plant silhouette, not a checkerboard, opaque matte or fringe. Preserve the plant species, palette, leaf size, branch structure and clump density; keep thin twigs."
        }
        (Route::Module, Some(ViewType::Wall)) => {
            "Keep the wall continuous and uncut; do not add windows, doors, openings, separate framing or neighboring props. Preserve the real material and texture; do not turn painted variation into geometry."
        }
        (Route::Module, Some(ViewType::Window)) => {
            "Preserve frame, mullions and pane proportions. Use an even source-palette glass color, with no scenery, reflections or glare in the panes."
        }
        (Route::Module, Some(ViewType::Roof)) => {
            "Preserve source-backed roof outline, pitch, rise, ridge, eaves, overhang, thickness and tile or shingle courses. Do not invent a roof type or flatten the slope."
        }
        _ => {
            "Keep the selected item's actual silhouette, construction, material and ornament. Do not merge it with other objects."
        }
    };
    let background = if item.route == Route::Foliage {
        ""
    } else {
        "\nUse an opaque neutral external background; retain the item's intended material appearance."
    };
    let crop = if has_crop {
        "Use the checked rectangle in the original pixels as structural evidence where it shows this part. The full original defines the artistic style. Do not assume the project crop isolates this one item."
    } else {
        "Use the checked original as the art and structural reference. Target only the selected master; adjacent scene elements are context."
    };
    Rules {
        orientation,
        structure,
        background,
        crop,
    }
}

/// Use the same native single-view rules for the local prompt writing packet.
/// Only the exact retained master and required role can provide this data.
pub(super) fn batch_color_rules(draft: &Draft, target: &Target) -> R<Value> {
    let item = retained_items(draft)
        .iter()
        .find(|row| row.id == Some(target.item_id))
        .ok_or("The selected master is not in the accepted catalog.")?;
    let view = item
        .views
        .iter()
        .copied()
        .find(|v| color_role(item, *v) == target.role)
        .ok_or("This color role is not required for the selected master.")?;
    let rules = rules(item, view, draft.crop.is_some());
    Ok(json!({
        "master": {"itemId":target.item_id,"name":item.name,"route":item.route,
            "viewType":item.view_type.flatten(),"dimensions":item.dimensions},
        "singleView":SINGLE_VIEW,"orientation":rules.orientation,"structure":rules.structure,
        "background":rules.background.trim(),"useSource":rules.crop,"referenceUse":REFERENCE_USE
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_color_request_is_read_only_scoped_and_rechecked() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("View request").unwrap();
        let outsider = library.create("Unrelated project").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let source = temp.path().join("Color.png");
        image::RgbaImage::from_pixel(32, 24, image::Rgba([6, 8, 25, 255]))
            .save(&source)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Outbuildings".into(),
            "Keep the old plaster".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let crop = Rect {
            x: 4,
            y: 7,
            width: 10,
            height: 7,
        };
        let draft = save_crop(root, pid, &draft, Some(crop)).unwrap();
        let draft = set_stage(root, pid, &draft, Stage::Composition).unwrap();
        let args = json!({"projectId":pid,"id":draft.id,
        "expectedRevision":revision(&draft, pid, b"workflow"),
        "items":[
            {"name":"Side wall","route":"module","viewType":"wall","dimensions":[3.0,2.1,0.28]},
            {"name":"Gable cover","route":"module","viewType":"roof","views":["front","side"]},
            {"name":"Other cover","route":"module","viewType":"roof","views":["front"]},
            {"name":"Fern tuft","route":"foliage"}
        ]});
        submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
        let pending = open_drafts(root, pid).unwrap().remove(0);
        let accepted = review(root, pid, &pending, Decision::Accept).unwrap();
        let images = set_stage(root, pid, &accepted, Stage::Images).unwrap();
        let current = requirements(&images);
        let target = |index: usize, role: &str| Target {
            item_id: current[index].item_id,
            role: role.to_owned(),
        };
        let before = fs::read(root.join(INDEX)).unwrap();
        let wall = prepare(root, pid, &images, target(0, "image:side")).unwrap();
        assert!(
            wall.text
                .contains("strict orthographic profile exactly 90 degrees")
        );
        assert!(
            wall.text
                .contains("real thickness (narrow where appropriate)")
        );
        assert!(wall.text.contains("same height and scale"));
        assert!(wall.text.contains("continuous and uncut"));
        assert!(wall.text.contains("do not add windows, doors, openings"));
        assert!(wall.text.contains("opaque neutral external background"));
        assert!(!wall.text.contains("Gable cover"));
        assert!(!wall.text.contains("asset_job_"));
        let read: Value = serde_json::from_str(
            wall.text
                .split_once("~~~json\n")
                .unwrap()
                .1
                .strip_suffix("\n~~~\n")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(read["role"], "image:side");
        assert_eq!(read["master"]["name"], "Side wall");
        assert_eq!(read["master"]["dimensions"], json!([3.0, 2.1, 0.28]));
        assert_eq!(read["cropPxFromTopLeft"], json!(crop));
        assert_eq!(read["brief"]["target"], "Keep the old plaster");
        assert_eq!(read["acceptedReferencePlan"], Value::Null);
        let front = prepare(root, pid, &images, target(0, "image:front")).unwrap();
        assert!(front.text.contains("strict orthographic front elevation"));
        assert!(!front.text.contains("90 degrees"));
        let roof = prepare(root, pid, &images, target(1, "image:side")).unwrap();
        assert!(roof.text.contains("pitch, rise, ridge, eaves, overhang"));
        for bad in [
            target(2, "image:side"),
            target(0, "depth:side"),
            target(3, "image:top"),
            Target {
                item_id: Uuid::nil(),
                role: "image:front".into(),
            },
        ] {
            assert!(prepare(root, pid, &images, bad).is_err());
        }
        for (role, direction) in [
            ("front", "front elevation"),
            ("back", "back elevation"),
            ("side", "profile exactly 90 degrees"),
            ("top", "top view"),
        ] {
            let fern = prepare(root, pid, &images, target(3, &format!("foliage:{role}"))).unwrap();
            assert!(fern.text.contains(direction));
            assert!(fern.text.contains("true alpha"));
            assert!(!fern.text.contains("opaque neutral external"));
        }
        assert!(prepare(root, pid, &accepted, target(0, "image:side")).is_err());
        assert!(prepare(root, &outsider.info.id, &images, target(0, "image:side")).is_err());
        let original = root.join(&images.source.as_ref().unwrap().members(&images.id)[0].0);
        let bytes = fs::read(&original).unwrap();
        fs::write(&original, b"tampered").unwrap();
        assert!(
            prepare(root, pid, &images, target(0, "image:side"))
                .unwrap_err()
                .contains("SHA-256")
        );
        fs::write(original, bytes).unwrap();
        assert_eq!(
            prepare(root, pid, &images, target(0, "image:side")).unwrap(),
            wall
        );
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
        let changed = set_depth(root, pid, &images, true).unwrap();
        assert!(
            prepare(root, pid, &images, target(0, "image:side"))
                .unwrap_err()
                .contains("changed")
        );
        assert_eq!(
            prepare(root, pid, &changed, target(0, "image:side"))
                .unwrap()
                .text,
            wall.text
        );

        let target = target(0, "image:side");
        let preview = prepare(root, pid, &changed, target.clone()).unwrap();
        let initial_text =
            "A narrow wall profile in aged pale plaster, orthographic at ninety degrees.";
        let revised_text =
            "A narrow uncut wall profile, textured plaster and even neutral lighting.";
        let card = &saved_prompt::for_copy;
        assert!(card(root, pid, &changed, &preview, initial_text).is_err());
        let index = fs::read(root.join(INDEX)).unwrap();
        for bad in [
            " ",
            &preview.text,
            "{\"requestId\": \"not a generator prompt\"}",
        ] {
            assert!(saved_prompt::save(root, pid, &changed, &preview, bad).is_err());
        }
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), index);
        let (saved, one) = saved_prompt::save(root, pid, &changed, &preview, initial_text).unwrap();
        assert_eq!(one.text, preview.text);
        assert!(accepted_current(&saved));
        assert_eq!(saved.stage, Stage::Images);
        assert_eq!(
            card(root, pid, &saved, &one, initial_text).unwrap(),
            initial_text
        );
        assert!(card(root, pid, &saved, &one, revised_text).is_err());
        assert!(card(root, pid, &changed, &preview, initial_text).is_err());

        let reopened = open_drafts(root, pid).unwrap().remove(0);
        let toggled = set_depth(root, pid, &reopened, false).unwrap();
        assert_eq!(prepare(root, pid, &toggled, target.clone()).unwrap(), one);
        let (updated, two) = saved_prompt::save(root, pid, &toggled, &one, revised_text).unwrap();
        let persisted = serde_json::to_value(&updated).unwrap();
        let key = format!("{}:{}", target.item_id, target.role);
        assert_eq!(
            persisted["manualColorPrompts"].as_object().unwrap().len(),
            1
        );
        assert_eq!(
            persisted["manualColorPrompts"][&key]["history"][0]["text"],
            initial_text
        );
        assert_eq!(
            persisted["manualColorPrompts"][&key]["current"]["text"],
            revised_text
        );
        assert!(accepted_current(&updated));
        assert!(card(root, pid, &updated, &one, initial_text).is_err());
        assert_eq!(
            card(root, pid, &updated, &two, revised_text).unwrap(),
            revised_text
        );
        let neighbor = Target {
            item_id: target.item_id,
            role: "image:front".into(),
        };
        assert_eq!(
            prepare(root, pid, &updated, neighbor)
                .unwrap()
                .saved_prompt
                .current,
            None
        );

        let owned = root.join(&updated.source.as_ref().unwrap().members(&updated.id)[0].0);
        let baseline = fs::read(root.join(INDEX)).unwrap();
        fs::write(&owned, b"wrong source").unwrap();
        assert!(
            card(root, pid, &updated, &two, revised_text)
                .unwrap_err()
                .contains("SHA-256")
        );
        assert!(saved_prompt::save(root, pid, &updated, &two, initial_text).is_err());
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), baseline);
        fs::write(&owned, fs::read(&source).unwrap()).unwrap();

        // A genuine brief change followed by a fresh accepted catalog must not
        // implicitly restore the old external text as the current prompt.
        let composition = set_stage(root, pid, &updated, Stage::Composition).unwrap();
        let source_mode = set_stage(root, pid, &composition, Stage::Source).unwrap();
        let changed_brief = save_brief(
            root,
            pid,
            &source_mode,
            BriefEdit {
                target: "The wall now uses exposed rough grey stone".into(),
                include: String::new(),
                exclude: String::new(),
                dimensions: String::new(),
            },
        )
        .unwrap();
        let composition = set_stage(root, pid, &changed_brief, Stage::Composition).unwrap();
        let args = json!({"projectId":pid,"id":composition.id,
            "expectedRevision":revision(&composition, pid, b"workflow"),
            "items":[{"id":target.item_id,"name":"Side wall","route":"module",
                      "viewType":"wall","dimensions":[3.0,2.1,0.28]}]});
        submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
        let pending = open_drafts(root, pid).unwrap().remove(0);
        let accepted = review(root, pid, &pending, Decision::Accept).unwrap();
        let images = set_stage(root, pid, &accepted, Stage::Images).unwrap();
        let stale = prepare(root, pid, &images, target).unwrap();
        assert!(stale.saved_prompt.stale && stale.saved_prompt.current.is_none());
        assert!(card(root, pid, &images, &stale, revised_text).is_err());
    }
}
