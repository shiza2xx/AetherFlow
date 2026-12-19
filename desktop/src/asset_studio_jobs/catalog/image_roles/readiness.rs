//! Read-only readiness for individual roles. A pending candidate is never ready.
use super::{depth_request, request, *};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Accepted {
    #[default]
    Missing,
    Current,
    Earlier,
    Unverified,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Pending {
    #[default]
    None,
    Review,
    Unverified,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct State {
    pub accepted: Accepted,
    pub pending: Pending,
    pub waiting_for_color: bool,
}

impl State {
    pub fn ready(self) -> bool {
        self.accepted == Accepted::Current && !self.waiting_for_color
    }
}

pub(crate) struct Row {
    pub role: String,
    pub state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SheetFront {
    Color,
    Depth,
}

pub(crate) struct SheetInput {
    pub front: SheetFront,
    pub state: State,
    pub color: State,
}

pub(crate) struct Master {
    pub(crate) item_id: Uuid,
    pub name: String,
    pub roles: Vec<Row>,
    pub sheet_input: Option<SheetInput>,
}

pub(crate) fn check(root: &Path, project: &str, expected: &Draft) -> R<Vec<Master>> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let masters = check_draft(root, project, draft)?;
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(expected) {
        return Err("The job changed during verification. Reopen it and check again.".into());
    }
    Ok(masters)
}

// The caller either holds the draft lease or is the read-only, scoped check above.
fn check_draft(root: &Path, project: &str, draft: &Draft) -> R<Vec<Master>> {
    if draft.stage != Stage::Images {
        return Err("Open the Images stage before checking its required views.".into());
    }
    read_required_views(root, project, draft)
}

pub(in crate::asset_studio_jobs) fn read_required_views(
    root: &Path,
    project: &str,
    draft: &Draft,
) -> R<Vec<Master>> {
    require_images_catalog(draft)?;
    let plan = request::verified_inputs(root, draft)?;
    let mut masters = Vec::new();
    for req in accepted_requirements(draft) {
        let mut roles = Vec::new();
        let mut accepted_colors = std::collections::BTreeMap::new();
        for role in req.color_roles {
            let preview = request::render_with_plan(
                root,
                project,
                draft,
                request::Target {
                    item_id: req.item_id,
                    role: role.clone(),
                },
                plan.as_deref(),
            )?;
            let (state, accepted) = draft.color_candidates.readiness(root, &draft.id, &preview);
            if let Some(color) = accepted {
                accepted_colors.insert(role.clone(), color);
            }
            roles.push(Row { role, state });
        }
        for role in req.required_depth_roles {
            let view = role
                .strip_prefix("depth:")
                .ok_or("Unsupported depth role.")?;
            let color_role = format!("image:{view}");
            let target = depth_request::Target {
                item_id: req.item_id,
                role: role.clone(),
            };
            let state = match accepted_colors.get(&color_role) {
                Some(color) => {
                    let (_, lineage) =
                        depth_request::binding(project, draft, &target, &color_role, color)?;
                    draft
                        .depth_candidates
                        .readiness(root, &draft.id, &target, &lineage)
                }
                None => State {
                    waiting_for_color: true,
                    ..State::default()
                },
            };
            roles.push(Row { role, state });
        }
        let sheet_input = retained_items(draft)
            .iter()
            .find(|item| item.id == Some(req.item_id) && item.route == Route::SharedProp)
            .map(|item| {
                let read = |role: &str| {
                    roles
                        .iter()
                        .find(|row| row.role == role)
                        .map_or_else(State::default, |row| row.state)
                };
                let color = read("image:front");
                // Side and other masters are never eligible. A depth-enabled
                // prop must have a verified depth Front and its exact color Front.
                if item_depth(draft, item) {
                    SheetInput {
                        front: SheetFront::Depth,
                        state: read("depth:front"),
                        color,
                    }
                } else {
                    SheetInput {
                        front: SheetFront::Color,
                        state: color,
                        color,
                    }
                }
            });
        masters.push(Master {
            item_id: req.item_id,
            name: req.name,
            roles,
            sheet_input,
        });
    }
    Ok(masters)
}

pub(crate) fn require_geometry(root: &Path, project: &str, draft: &Draft) -> R<()> {
    for master in check_draft(root, project, draft)? {
        for Row { role, state } in master.roles {
            let why = if state.pending == Pending::Unverified {
                "pending candidate failed verification; restore its saved file before review"
            } else if state.pending == Pending::Review {
                "review the pending candidate"
            } else if state.waiting_for_color {
                "first accept the matching color view"
            } else {
                match state.accepted {
                    Accepted::Current => continue,
                    Accepted::Missing => "add and accept the required view",
                    Accepted::Earlier => "accept a view for the current inputs",
                    Accepted::Unverified => "the accepted view failed verification",
                }
            };
            return Err(format!("{} / {role}: {why}.", master.name));
        }
    }
    super::shared_sheet::require_geometry(root, project, draft)
}

#[cfg(test)]
pub(crate) use tests::{
    finish_shared_geometry, fixture as mixed_sheet_fixture, import_color as import_fixture_color,
    module_fixture, ready_geometry_fixture, textured_fixture, three_prop_sheet_fixture,
    three_prop_texture_fixture,
};

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn new_job(root: &Path, pid: &str, base: &Path, name: &str, items: Value) -> Draft {
        let created = create_with_local_source(
            root,
            pid,
            name.into(),
            "Disposable sheet source fixture".into(),
            Mode::PropSet,
            ImageMode::Manual,
            base,
        )
        .unwrap();
        let compose = set_stage(root, pid, &created, Stage::Composition).unwrap();
        let args = json!({"projectId":pid,"id":compose.id,
            "expectedRevision":revision(&compose,pid,b"workflow"),"items":items});
        submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
        let pending = open_drafts(root, pid)
            .unwrap()
            .into_iter()
            .find(|r| r.id == compose.id)
            .unwrap();
        let accepted = review(root, pid, &pending, Decision::Accept).unwrap();
        set_stage(root, pid, &accepted, Stage::Images).unwrap()
    }

    pub(crate) fn import_color(
        root: &Path,
        pid: &str,
        draft: &Draft,
        item: &str,
        role: &str,
        file: &Path,
        accept: bool,
    ) -> Draft {
        let item_id = retained_items(draft)
            .iter()
            .find(|row| row.name == item)
            .unwrap()
            .id
            .unwrap();
        let (shown, _) = candidate::open(
            root,
            pid,
            draft,
            request::Target {
                item_id,
                role: role.into(),
            },
        )
        .unwrap();
        let result = candidate::import(root, pid, draft, &shown, file).unwrap();
        if !accept {
            return result.draft;
        }
        let key = result.card.latest.unwrap().key;
        candidate::review_pending(root, pid, &result.draft, &shown, &key, Decision::Accept)
            .unwrap()
            .0
    }

    pub(crate) fn fixture(temp: &Path) -> (projects::Project, Draft, Draft, PathBuf, PathBuf) {
        mixed_fixture(temp, false, true)
    }

    pub(crate) fn three_prop_sheet_fixture(
        temp: &Path,
    ) -> (projects::Project, Draft, Draft, PathBuf, PathBuf) {
        mixed_fixture(temp, true, true)
    }

    pub(crate) fn three_prop_texture_fixture(
        temp: &Path,
    ) -> (projects::Project, Draft, Draft, PathBuf, PathBuf) {
        mixed_fixture(temp, true, false)
    }

    fn mixed_fixture(
        temp: &Path,
        third_prop: bool,
        ash_side: bool,
    ) -> (projects::Project, Draft, Draft, PathBuf, PathBuf) {
        let project = projects::Library::at(temp.join("app"))
            .create("Shared inputs QA")
            .unwrap();
        let (root, pid) = (&project.root, project.info.id.as_str());
        let color = temp.join("sort-before.png");
        RgbaImage::from_pixel(32, 32, Rgba([50, 20, 20, 255]))
            .save(&color)
            .unwrap();
        let mut items = json!([
            {"name":"Zinc Lantern","route":"shared-prop","views":["front","side"],"depthEnabled":true},
            {"name":"Ash Barrel","route":"shared-prop","views":if ash_side {vec!["front","side"]} else {vec!["front"]},"depthEnabled":false},
            {"name":"Stone wall","route":"module","viewType":"wall"},
            {"name":"Fern","route":"foliage"}
        ]);
        if third_prop {
            items.as_array_mut().unwrap().push(json!({
                "name":"Omitted Still","route":"shared-prop","views":["front"],"depthEnabled":false
            }));
        }
        let mixed = new_job(root, pid, &color, "Shared masters", items);
        let unrelated = new_job(
            root,
            pid,
            &color,
            "No shared props",
            json!([
                {"name":"Fern","route":"foliage"}
            ]),
        );
        let mixed = import_color(
            root,
            pid,
            &mixed,
            "Zinc Lantern",
            "image:front",
            &color,
            true,
        );
        let mixed = import_color(root, pid, &mixed, "Ash Barrel", "image:front", &color, true);
        let mixed = import_color(root, pid, &mixed, "Stone wall", "image:front", &color, true);
        let mixed = if third_prop {
            import_color(
                root,
                pid,
                &mixed,
                "Omitted Still",
                "image:front",
                &color,
                true,
            )
        } else {
            mixed
        };
        let item_id = retained_items(&mixed)[0].id.unwrap();
        let target = depth_request::Target {
            item_id,
            role: "depth:front".into(),
        };
        let shown = depth_request::prepare(root, pid, &mixed, target).unwrap();
        let depth = temp.join("verified-depth.png");
        let mut pixels = RgbaImage::from_pixel(32, 32, Rgba([0, 1, 0, 255]));
        for y in 4..28 {
            for x in 4..28 {
                pixels.put_pixel(x, y, Rgba([x as u8 * 4, x as u8 * 4 + 1, x as u8 * 4, 255]));
            }
        }
        pixels.save(&depth).unwrap();
        let (mixed, shown, _) = depth_candidate::import(root, pid, &mixed, &shown, &depth).unwrap();
        let key = depth_candidate::open_review(root, pid, &mixed, &shown)
            .unwrap()
            .pending
            .unwrap()
            .unwrap()
            .key;
        let (mixed, _, _) =
            depth_candidate::review_pending(root, pid, &mixed, &shown, &key, Decision::Accept)
                .unwrap();
        (project, mixed, unrelated, color, depth)
    }

    #[test]
    fn shared_sheet_inputs_ignore_side_and_other_masters_and_never_fall_back() {
        let temp = tempfile::tempdir().unwrap();
        let (project, mixed, unrelated, _, depth) = fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        let baseline = fs::read(root.join(INDEX)).unwrap();
        let checked = check(root, pid, &mixed).unwrap();
        let sheet = |rows: Vec<Master>| {
            rows.into_iter()
                .filter_map(|m| m.sheet_input.map(|s| (m.name, s.front, s.state)))
                .collect::<Vec<_>>()
        };
        assert!(
            checked
                .iter()
                .flat_map(|m| &m.roles)
                .any(|row| !row.state.ready())
        );
        let sources = sheet(checked);
        assert_eq!(
            sources
                .iter()
                .map(|(n, f, s)| (n.as_str(), *f, s.ready()))
                .collect::<Vec<_>>(),
            [
                ("Zinc Lantern", SheetFront::Depth, true),
                ("Ash Barrel", SheetFront::Color, true)
            ]
        );
        assert!(sheet(check(root, pid, &unrelated).unwrap()).is_empty());
        let stored = root.join(
            &mixed
                .depth_candidates
                .backup_files(root, &mixed.id)
                .unwrap()[0]
                .0,
        );
        fs::write(&stored, b"tampered").unwrap();
        let broken = sheet(check(root, pid, &mixed).unwrap());
        assert_eq!(broken[0].1, SheetFront::Depth);
        assert_eq!(broken[0].2.accepted, Accepted::Unverified);
        assert!(broken[1].2.ready());
        fs::copy(depth, &stored).unwrap();
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), baseline);

        let next = temp.path().join("replacement.png");
        RgbaImage::from_pixel(32, 32, Rgba([40, 50, 20, 255]))
            .save(&next)
            .unwrap();
        let side_ready = import_color(root, pid, &mixed, "Zinc Lantern", "image:side", &next, true);
        let pending = import_color(
            root,
            pid,
            &side_ready,
            "Zinc Lantern",
            "image:front",
            &next,
            false,
        );
        assert!(
            sheet(check(root, pid, &pending).unwrap())
                .iter()
                .all(|(_, _, s)| s.ready())
        );
        let target = request::Target {
            item_id: retained_items(&pending)[0].id.unwrap(),
            role: "image:front".into(),
        };
        let (shown, card) = candidate::open(root, pid, &pending, target).unwrap();
        let latest = card.latest.unwrap().key;
        let changed =
            candidate::review_pending(root, pid, &pending, &shown, &latest, Decision::Accept)
                .unwrap()
                .0;
        let new_sources = sheet(check(root, pid, &changed).unwrap());
        assert_eq!(new_sources[0].1, SheetFront::Depth);
        assert_eq!(new_sources[0].2.accepted, Accepted::Earlier);
        assert!(new_sources[1].2.ready());
    }

    #[test]
    fn local_sheet_has_exact_mixed_pixels_and_mapping_and_is_pending_after_restore() {
        let temp = tempfile::tempdir().unwrap();
        let (project, mixed, unrelated, _, depth) = fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        let alt = temp.path().join("barrel-nonsquare.png");
        let mut pixels = RgbaImage::from_pixel(32, 16, Rgba([54, 18, 18, 200]));
        pixels.put_pixel(0, 0, Rgba([54, 18, 18, 0]));
        pixels.save(&alt).unwrap();
        let mixed = import_color(root, pid, &mixed, "Ash Barrel", "image:front", &alt, true);
        let baseline = fs::read(root.join(INDEX)).unwrap();
        let managed_depth = root.join(
            &mixed
                .depth_candidates
                .backup_files(root, &mixed.id)
                .unwrap()[0]
                .0,
        );
        fs::write(&managed_depth, b"tampered").unwrap();
        assert!(shared_sheet::build(root, pid, &mixed).is_err());
        assert!(shared_sheet::build(root, pid, &unrelated).is_err());
        assert!(!root.join(shared_sheet::STORE).exists());
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), baseline);
        fs::copy(depth, &managed_depth).unwrap();

        let (saved, view, created) = shared_sheet::build(root, pid, &mixed).unwrap();
        assert!(created);
        assert_eq!(view.pending.unwrap().inputs, 2);
        let mut same = saved.clone();
        same.shared_sheets = Default::default();
        assert_eq!(same, mixed);
        let old_index = fs::read(root.join(INDEX)).unwrap();
        assert!(shared_sheet::build(root, pid, &mixed).is_err());
        let (repeat, view, created) = shared_sheet::build(root, pid, &saved).unwrap();
        assert!(!created);
        assert_eq!(repeat, saved);
        assert_eq!(view.earlier, 0);
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), old_index);

        let files = saved
            .shared_sheets
            .backup_files(root, &saved.id, &saved.workflow_id)
            .unwrap();
        assert_eq!(files.len(), 2);
        let png_path = root.join(&files[0].0);
        let map_path = root.join(&files[1].0);
        let map_bytes = fs::read(&map_path).unwrap();
        let manifest: Value = serde_json::from_slice(&map_bytes).unwrap();
        let output = image::open(&png_path).unwrap().to_rgba8();
        assert_eq!(output.dimensions(), (2048, 2048));
        assert_eq!(output.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(manifest["outputHash"], files[0].1);
        assert_eq!(manifest["tiles"][0]["source"]["sourceRole"], "depth:front");
        assert_eq!(manifest["tiles"][1]["source"]["sourceRole"], "image:front");
        assert_eq!(
            manifest["tiles"][0]["rect"],
            json!({ "x":32, "y":544, "width":960, "height":960 })
        );
        assert_eq!(
            manifest["tiles"][1]["rect"],
            json!({ "x":1056, "y":784, "width":960, "height":480 })
        );
        assert_eq!(output.get_pixel(1056, 784).0, [238, 238, 238, 255]);
        assert_eq!(output.get_pixel(1400, 950).0, [94, 65, 65, 255]);
        assert_eq!(output.get_pixel(512, 1024).0, [64, 65, 64, 255]);
        assert_eq!(
            manifest["tiles"][1]["source"]["sourceHash"],
            format!("{:x}", Sha256::digest(fs::read(&alt).unwrap()))
        );

        let library = projects::Library::at(temp.path().join("app"));
        let restored = library
            .restore(&library.backup(&project, None).unwrap())
            .unwrap();
        let restored_draft = open_drafts(&restored.root, &restored.info.id)
            .unwrap()
            .into_iter()
            .find(|d| d.id == saved.id)
            .unwrap();
        assert_eq!(
            shared_sheet::open(&restored.root, &restored.info.id, &restored_draft)
                .unwrap()
                .pending
                .unwrap()
                .inputs,
            2
        );
        assert_eq!(
            fs::read(restored.root.join(&files[1].0)).unwrap(),
            map_bytes
        );

        fs::write(&map_path, b"tampered").unwrap();
        assert!(shared_sheet::build(root, pid, &saved).is_err());
        assert!(
            !shared_sheet::open(root, pid, &saved)
                .unwrap()
                .issues
                .is_empty()
        );
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), old_index);
        fs::write(&map_path, map_bytes).unwrap();

        let off = set_depth(root, pid, &saved, false).unwrap();
        let earlier = shared_sheet::open(root, pid, &off).unwrap();
        assert_eq!(earlier.earlier, 1);
        assert!(earlier.pending.is_none());
        let (after, view, created) = shared_sheet::build(root, pid, &off).unwrap();
        assert!(created);
        assert_eq!(view.earlier, 1);
        assert_eq!(
            after
                .shared_sheets
                .backup_files(root, &after.id, &after.workflow_id)
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            view.pending.unwrap().pixels.get_pixel(0, 0).0,
            [238, 238, 238, 255]
        );
    }

    #[test]
    fn rejected_sheet_can_retry_same_bytes_but_old_review_cannot_target_new_id() {
        let temp = tempfile::tempdir().unwrap();
        let (project, mixed, _, _, _) = fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        let (a, v, _) = shared_sheet::build(root, pid, &mixed).unwrap();
        let a_key = v.pending.unwrap().key;
        let old_files = a
            .shared_sheets
            .backup_files(root, &a.id, &a.workflow_id)
            .unwrap();
        let (rejected_a, v) =
            shared_sheet::review_pending(root, pid, &a, &a_key, Decision::Reject).unwrap();
        assert_eq!(v.rejected, 1);
        assert!(v.pending.is_none() && v.accepted.is_none());
        let (b, v, fresh) = shared_sheet::build(root, pid, &rejected_a).unwrap();
        assert!(fresh);
        let b_key = v.pending.unwrap().key;
        assert_ne!(b_key, a_key);
        let four = b
            .shared_sheets
            .backup_files(root, &b.id, &b.workflow_id)
            .unwrap();
        assert_eq!(four.len(), 4);
        assert_eq!(&four[..2], &old_files);
        assert_eq!(four[0].1, four[2].1);
        assert_eq!(four[1].1, four[3].1);
        assert!(!shared_sheet::build(root, pid, &b).unwrap().2);
        assert!(shared_sheet::review_pending(root, pid, &b, &a_key, Decision::Accept).is_err());
        assert!(shared_sheet::review_pending(root, pid, &a, &b_key, Decision::Accept).is_err());

        let map = root.join(&four[3].0);
        let png = root.join(&four[2].0);
        let before = fs::read(root.join(INDEX)).unwrap();
        for path in [&map, &png] {
            let bytes = fs::read(path).unwrap();
            fs::write(path, b"tampered").unwrap();
            assert!(shared_sheet::review_pending(root, pid, &b, &b_key, Decision::Accept).is_err());
            assert!(shared_sheet::review_pending(root, pid, &b, &b_key, Decision::Reject).is_err());
            assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
            fs::write(path, bytes).unwrap();
        }

        let (accepted, v) =
            shared_sheet::review_pending(root, pid, &b, &b_key, Decision::Accept).unwrap();
        assert_eq!(v.accepted.unwrap().key, b_key);
        assert_eq!(v.rejected, 1);
        let (c, v, fresh) = shared_sheet::build(root, pid, &accepted).unwrap();
        assert!(fresh);
        assert_eq!(v.accepted.unwrap().key, b_key);
        let c_key = v.pending.unwrap().key;
        let (rejected_c, v) =
            shared_sheet::review_pending(root, pid, &c, &c_key, Decision::Reject).unwrap();
        assert_eq!(v.accepted.unwrap().key, b_key);
        assert_eq!(v.rejected, 2);
        let records = serde_json::to_value(&rejected_c).unwrap()["sharedSheets"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(
            records
                .iter()
                .map(|r| r["status"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["rejected", "accepted", "rejected"]
        );
        assert!(records.iter().all(|r| r["review"]["reviewedBy"] == "human"
            && r["review"]["reviewedAtUnixMs"].as_u64().unwrap() > 0));

        let (replace, pending, _) = shared_sheet::build(root, pid, &rejected_c).unwrap();
        let d_key = pending.pending.unwrap().key;
        let (replace, swapped) =
            shared_sheet::review_pending(root, pid, &replace, &d_key, Decision::Accept).unwrap();
        assert_eq!(swapped.accepted.unwrap().key, d_key);
        assert_eq!(swapped.earlier, 1);
        let variant = temp.path().join("source-replacement.png");
        RgbaImage::from_pixel(32, 32, Rgba([15, 20, 70, 255]))
            .save(&variant)
            .unwrap();
        let side = import_color(
            root,
            pid,
            &replace,
            "Ash Barrel",
            "image:side",
            &variant,
            true,
        );
        let pending_color = import_color(
            root,
            pid,
            &side,
            "Ash Barrel",
            "image:front",
            &variant,
            false,
        );
        assert_eq!(
            shared_sheet::open(root, pid, &pending_color)
                .unwrap()
                .accepted
                .unwrap()
                .key,
            d_key
        );
        let library = projects::Library::at(temp.path().join("app"));
        let restored = library
            .restore(&library.backup(&project, None).unwrap())
            .unwrap();
        let restored_draft = open_drafts(&restored.root, &restored.info.id)
            .unwrap()
            .into_iter()
            .find(|d| d.id == accepted.id)
            .unwrap();
        let restored_view =
            shared_sheet::open(&restored.root, &restored.info.id, &restored_draft).unwrap();
        assert_eq!(restored_view.accepted.unwrap().key, d_key);
        assert_eq!((restored_view.earlier, restored_view.rejected), (1, 2));

        let (new_pending, v, _) = shared_sheet::build(root, pid, &pending_color).unwrap();
        let pending_key = v.pending.unwrap().key;
        let target = request::Target {
            item_id: retained_items(&new_pending)[1].id.unwrap(),
            role: "image:front".into(),
        };
        let (shown_color, card) = candidate::open(root, pid, &new_pending, target).unwrap();
        let changed = candidate::review_pending(
            root,
            pid,
            &new_pending,
            &shown_color,
            &card.latest.unwrap().key,
            Decision::Accept,
        )
        .unwrap()
        .0;
        let stale = shared_sheet::open(root, pid, &changed).unwrap();
        assert!(stale.pending.is_none() && stale.accepted.is_none());
        assert_eq!(stale.earlier, 3);
        assert!(
            shared_sheet::review_pending(root, pid, &changed, &pending_key, Decision::Accept)
                .is_err()
        );
    }

    pub(crate) fn ready_geometry_fixture(temp: &Path) -> (projects::Project, Draft, PathBuf) {
        let project = projects::Library::at(temp.join("app"))
            .create("Geometry gate QA")
            .unwrap();
        let (root, pid) = (&project.root, project.info.id.as_str());
        let color = temp.join("front.png");
        RgbaImage::from_pixel(32, 32, Rgba([60, 35, 18, 255]))
            .save(&color)
            .unwrap();
        let draft = new_job(
            root,
            pid,
            &color,
            "Ready geometry",
            json!([
                {"name":"Barrel","route":"shared-prop","views":["front"],"depthEnabled":true}
            ]),
        );
        let draft = import_color(root, pid, &draft, "Barrel", "image:front", &color, true);
        let target = depth_request::Target {
            item_id: retained_items(&draft)[0].id.unwrap(),
            role: "depth:front".into(),
        };
        let shown = depth_request::prepare(root, pid, &draft, target).unwrap();
        let depth = temp.join("depth.png");
        let mut pixels = RgbaImage::from_pixel(32, 32, Rgba([0, 0, 0, 255]));
        for y in 4..28 {
            for x in 4..28 {
                pixels.put_pixel(x, y, Rgba([x as u8 * 4, x as u8 * 4, x as u8 * 4, 255]));
            }
        }
        pixels.save(&depth).unwrap();
        let (draft, shown, _) = depth_candidate::import(root, pid, &draft, &shown, &depth).unwrap();
        let key = depth_candidate::open_review(root, pid, &draft, &shown)
            .unwrap()
            .pending
            .unwrap()
            .unwrap()
            .key;
        let (draft, _, _) =
            depth_candidate::review_pending(root, pid, &draft, &shown, &key, Decision::Accept)
                .unwrap();
        (project, draft, color)
    }

    fn approve_sheet(root: &Path, pid: &str, draft: &Draft) -> Draft {
        let (pending, view, _) = shared_sheet::build(root, pid, draft).unwrap();
        let key = view.pending.unwrap().key;
        shared_sheet::review_pending(root, pid, &pending, &key, Decision::Accept)
            .unwrap()
            .0
    }

    #[test]
    fn geometry_checks_exact_accepted_inputs_and_back_preserves_everything() {
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, _) = ready_geometry_fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        let refuse = |draft: &Draft, why: &str| {
            let before = fs::read(root.join(INDEX)).unwrap();
            let result = set_stage(root, pid, draft, Stage::Geometry);
            let error = result.unwrap_err();
            assert!(error.contains(why), "{error}");
            assert_eq!(before, fs::read(root.join(INDEX)).unwrap());
        };
        refuse(&draft, "Prepare and accept");
        let accepted = approve_sheet(root, pid, &draft);
        let (pending, view, _) = shared_sheet::build(root, pid, &accepted).unwrap();
        let key = view.pending.unwrap().key;
        refuse(&pending, "current pending shared prop sheet");
        assert!(set_stage(root, pid, &accepted, Stage::Geometry).is_err());
        let pending_map = pending
            .shared_sheets
            .backup_files(root, &pending.id, &pending.workflow_id)
            .unwrap()
            .into_iter()
            .last()
            .unwrap()
            .0;
        let map = root.join(pending_map);
        let bytes = fs::read(&map).unwrap();
        fs::write(&map, b"damaged").unwrap();
        refuse(&pending, "current pending shared prop sheet");
        fs::write(&map, bytes).unwrap();
        let (resolved, _) =
            shared_sheet::review_pending(root, pid, &pending, &key, Decision::Reject).unwrap();
        let active_map = root.join(
            resolved
                .shared_sheets
                .backup_files(root, &resolved.id, &resolved.workflow_id)
                .unwrap()[1]
                .0
                .clone(),
        );
        let bytes = fs::read(&active_map).unwrap();
        fs::write(&active_map, b"damaged").unwrap();
        refuse(&resolved, "accepted shared prop sheet failed verification");
        fs::write(&active_map, &bytes).unwrap();

        let replacement = temp.path().join("replacement.png");
        RgbaImage::from_pixel(32, 32, Rgba([12, 72, 92, 255]))
            .save(&replacement)
            .unwrap();
        let proposed = import_color(
            root,
            pid,
            &resolved,
            "Barrel",
            "image:front",
            &replacement,
            false,
        );
        refuse(&proposed, "review the pending candidate");
        let (shown, card) = candidate::open(
            root,
            pid,
            &proposed,
            request::Target {
                item_id: retained_items(&proposed)[0].id.unwrap(),
                role: "image:front".into(),
            },
        )
        .unwrap();
        let key = card.latest.unwrap().key;
        let (rejected, _) =
            candidate::review_pending(root, pid, &proposed, &shown, &key, Decision::Reject)
                .unwrap();
        let geometry = set_stage(root, pid, &rejected, Stage::Geometry).unwrap();
        let reopened = open_drafts(root, pid)
            .unwrap()
            .into_iter()
            .find(|r| r.id == geometry.id)
            .unwrap();
        assert_eq!(reopened, geometry);
        assert!(set_stage(root, pid, &reopened, Stage::Composition).is_err());
        fs::write(&active_map, b"damaged after entry").unwrap();
        let back = set_stage(root, pid, &reopened, Stage::Images).unwrap();
        assert_eq!(back, rejected);
        fs::write(&active_map, bytes).unwrap();

        let another = temp.path().join("another-front.png");
        RgbaImage::from_pixel(32, 32, Rgba([42, 75, 12, 255]))
            .save(&another)
            .unwrap();
        let changed = import_color(root, pid, &back, "Barrel", "image:front", &another, true);
        refuse(&changed, "depth:front");
    }

    pub(crate) fn finish_shared_geometry(
        root: &Path,
        pid: &str,
        mut draft: Draft,
        color: &Path,
    ) -> Draft {
        for master in check(root, pid, &draft).unwrap() {
            for row in master.roles.into_iter().filter(|row| !row.state.ready()) {
                assert!(!row.role.starts_with("depth:"));
                draft = import_color(root, pid, &draft, &master.name, &row.role, color, true);
            }
        }
        let accepted = approve_sheet(root, pid, &draft);
        set_stage(root, pid, &accepted, Stage::Geometry).unwrap()
    }

    #[test]
    fn geometry_photo_export_keeps_originals_and_reports_partial_or_empty_without_changing_the_job()
    {
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, _, color, depth) = fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        assert!(super::super::photo_export::export(root, pid, &draft).is_err());
        let geometry = finish_shared_geometry(root, pid, draft, &color);
        let baseline = fs::read(root.join(INDEX)).unwrap();
        let exported = super::super::photo_export::export(root, pid, &geometry).unwrap();
        assert!(exported.waiting.is_empty());
        let out = exported.directory.unwrap();
        let receipt: Value = projects::read_json(&out.join("photos.json")).unwrap();
        assert_eq!(receipt["status"], "ready");
        let files = receipt["files"].as_array().unwrap();
        assert_eq!(files.len(), exported.files);
        for f in files {
            let path = f["path"].as_str().unwrap();
            let bytes = fs::read(out.join(path)).unwrap();
            assert_eq!(f["bytes"], bytes.len());
            assert_eq!(f["sha256"], format!("{:x}", Sha256::digest(&bytes)));
        }
        let rows = receipt["entries"].as_array().unwrap();
        let sheets: Vec<_> = rows.iter().filter(|r| r["role"] == "sheet").collect();
        assert_eq!(sheets.len(), 2);
        assert_eq!(sheets[0]["path"], sheets[1]["path"]);
        assert_eq!(
            sheets[0]["path"],
            "depth-map/shared-props-geometry-sheet.png"
        );
        let shared_assets = geometry
            .shared_sheets
            .backup_files(root, &geometry.id, &geometry.workflow_id)
            .unwrap();
        assert_eq!(
            fs::read(out.join("sheet-map.json")).unwrap(),
            fs::read(root.join(&shared_assets[1].0)).unwrap()
        );
        assert_eq!(receipt["sheetMap"]["sha256"], shared_assets[1].1);
        let report = super::super::photo_export::read(
            root,
            pid,
            &geometry.id,
            revision(&geometry, pid, b"workflow"),
            &exported.id.unwrap().to_string(),
        )
        .unwrap();
        assert_eq!(
            report["receipt"]["sheetMapSha256"],
            receipt["sheetMap"]["sha256"]
        );
        assert_eq!(
            report["receipt"]["entries"].as_array().unwrap().len(),
            rows.len()
        );
        assert_eq!(
            fs::read(out.join(sheets[0]["path"].as_str().unwrap())).unwrap(),
            fs::read(root.join(&shared_assets[0].0)).unwrap()
        );
        let depths: Vec<_> = rows.iter().filter(|r| r["role"] == "depth:front").collect();
        assert_eq!(depths.len(), 1);
        assert_eq!(depths[0]["itemName"], "Zinc Lantern");
        assert_eq!(
            fs::read(out.join(depths[0]["path"].as_str().unwrap())).unwrap(),
            fs::read(depth).unwrap()
        );
        let module: Vec<_> = rows
            .iter()
            .filter(|r| r["itemName"] == "Stone wall" && r["role"] == "image:front")
            .collect();
        assert_eq!(module.len(), 2);
        assert_eq!(module[0]["path"], module[1]["path"]);
        let foliage: Vec<_> = rows.iter().filter(|r| r["itemName"] == "Fern").collect();
        assert_eq!(foliage.len(), 4);
        assert!(
            foliage
                .iter()
                .all(|r| r["purpose"] == "texturing-reference")
        );
        assert_eq!(
            fs::read(out.join(foliage[0]["path"].as_str().unwrap())).unwrap(),
            fs::read(color).unwrap()
        );

        let reopened = open_drafts(root, pid)
            .unwrap()
            .into_iter()
            .find(|r| r.id == geometry.id)
            .unwrap();
        assert_eq!(reopened, geometry);
        fs::write(root.join(&shared_assets[1].0), b"tampered map").unwrap();
        let report = super::super::photo_export::export(root, pid, &reopened).unwrap();
        assert_eq!(
            report.waiting.iter().filter(|r| r.role == "sheet").count(),
            2
        );
        let partial = report.directory.unwrap();
        assert_ne!(out, partial);
        assert!(out.join("sheet-map.json").is_file());
        assert!(!partial.join("sheet-map.json").exists());
        assert!(
            !partial
                .join("depth-map/shared-props-geometry-sheet.png")
                .exists()
        );
        let partial_receipt: Value = projects::read_json(&partial.join("photos.json")).unwrap();
        assert_eq!(partial_receipt["status"], "partial");
        let saved_partial = super::super::photo_export::latest(root, pid, &reopened, None)
            .unwrap()
            .unwrap();
        assert!(saved_partial.current);
        assert_eq!(saved_partial.directory.as_ref(), Some(&partial));

        let photos = geometry
            .color_candidates
            .backup_files(root, &geometry.id)
            .unwrap();
        for (path, _) in photos {
            fs::write(root.join(path), b"tampered color").unwrap();
        }
        let count = fs::read_dir(out.parent().unwrap()).unwrap().count();
        let empty = super::super::photo_export::export(root, pid, &reopened).unwrap();
        assert!(empty.directory.is_none());
        assert_eq!(empty.files, 0);
        assert!(!empty.waiting.is_empty());
        let saved = super::super::photo_export::latest(root, pid, &reopened, None)
            .unwrap()
            .unwrap();
        assert_eq!(saved.directory.as_ref(), Some(&partial));
        assert!(!saved.current);
        assert_eq!(count, fs::read_dir(out.parent().unwrap()).unwrap().count());
        assert_eq!(baseline, fs::read(root.join(INDEX)).unwrap());
    }

    #[test]
    fn registered_photo_exports_distinguish_intact_outdated_and_damaged_without_fallback() {
        use super::super::{photo_export, set_depth};
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, _) = ready_geometry_fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        let accepted = approve_sheet(root, pid, &draft);
        let geometry = set_stage(root, pid, &accepted, Stage::Geometry).unwrap();
        let first = photo_export::export(root, pid, &geometry).unwrap();
        let first_dir = first.directory.as_ref().unwrap();
        let anchor_path = root
            .join("asset-studio-photo-export-receipts")
            .join(format!("{}.json", geometry.id));
        // Emulate an index saved by the latest-only release before the next
        // publication; appending must preserve that exact trusted receipt.
        let index_v2: Value = projects::read_json(&anchor_path).unwrap();
        let anchor_before = serde_json::to_vec(&index_v2["exports"][0]).unwrap();
        fs::write(&anchor_path, &anchor_before).unwrap();
        let reopened = open_drafts(root, pid)
            .unwrap()
            .into_iter()
            .find(|r| r.id == geometry.id)
            .unwrap();
        assert_eq!(
            photo_export::latest(root, pid, &reopened, None).unwrap(),
            Some(first.clone())
        );
        assert!(photo_export::latest(root, "other-project", &reopened, first.id).is_err());
        assert!(photo_export::latest(root, pid, &reopened, Some(Uuid::new_v4())).is_err());
        fs::remove_file(&anchor_path).unwrap();
        assert!(
            photo_export::latest(root, pid, &reopened, None)
                .unwrap()
                .is_none()
        );
        assert!(first_dir.join("photos.json").is_file());
        fs::write(&anchor_path, &anchor_before).unwrap();

        let images = set_stage(root, pid, &reopened, Stage::Images).unwrap();
        let images = set_depth(root, pid, &images, false).unwrap();
        let new_front = temp.path().join("new.png");
        RgbaImage::from_pixel(32, 32, Rgba([163, 33, 155, 255]))
            .save(&new_front)
            .unwrap();
        let images = import_color(
            root,
            pid,
            &images,
            "Barrel",
            "image:front",
            &new_front,
            true,
        );
        let images = approve_sheet(root, pid, &images);
        let geometry = set_stage(root, pid, &images, Stage::Geometry).unwrap();
        let outdated = photo_export::latest(root, pid, &geometry, first.id)
            .unwrap()
            .unwrap();
        assert!(!outdated.current);
        assert_eq!(outdated.directory, first.directory);

        let second = photo_export::export(root, pid, &geometry).unwrap();
        assert!(photo_export::latest(root, pid, &geometry, first.id).is_err());
        let rev = revision(&geometry, pid, b"workflow");
        let first_id = first.id.unwrap().to_string();
        let second_id = second.id.unwrap().to_string();
        let historical = photo_export::read(root, pid, &geometry.id, rev, &first_id).unwrap();
        assert_eq!(historical["operationId"], first_id);
        assert_eq!(historical["receipt"]["verified"], true);
        assert_eq!(historical["latest"], false);
        assert_eq!(historical["current"], false);
        assert_eq!(historical["status"], "outdated");
        let current = photo_export::read(root, pid, &geometry.id, rev, &second_id).unwrap();
        assert_eq!(current["latest"], true);
        assert_eq!(current["current"], true);
        assert!(photo_export::read(root, pid, &geometry.id, rev, &Uuid::new_v4().to_string()).is_err());
        let old_member = first_dir.join("photos.json");
        let saved_old = fs::read(&old_member).unwrap();
        fs::write(&old_member, b"damaged history").unwrap();
        assert!(photo_export::read(root, pid, &geometry.id, rev, &first_id).is_err());
        assert_eq!(photo_export::read(root, pid, &geometry.id, rev, &second_id).unwrap(), current);
        assert_eq!(fs::read(&old_member).unwrap(), b"damaged history");
        fs::write(&old_member, &saved_old).unwrap();
        assert_eq!(
            photo_export::latest(root, pid, &geometry, second.id).unwrap(),
            Some(second.clone())
        );
        let second_dir = second.directory.as_ref().unwrap();
        let manifest = second_dir.join("photos.json");
        let archive = fs::read(&manifest).unwrap();
        fs::copy(first_dir.join("photos.json"), &manifest).unwrap();
        assert!(photo_export::latest(root, pid, &geometry, None).is_err());
        fs::write(&manifest, archive).unwrap();
        let extra = second_dir.join("colored/extra.png");
        fs::write(&extra, b"extra").unwrap();
        assert!(photo_export::latest(root, pid, &geometry, second.id).is_err());
        fs::remove_file(extra).unwrap();
        let member = fs::read_dir(second_dir.join("colored"))
            .unwrap()
            .map(|r| r.unwrap().path())
            .find(|p| p.file_name().unwrap() != "shared-props-geometry-sheet.png")
            .unwrap();
        let bytes = fs::read(&member).unwrap();
        fs::remove_file(&member).unwrap();
        assert!(photo_export::latest(root, pid, &geometry, second.id).is_err());
        let wrong: Vec<_> = bytes.iter().map(|b| !b).collect();
        fs::write(&member, wrong).unwrap();
        assert!(photo_export::latest(root, pid, &geometry, second.id).is_err());
        fs::write(&member, bytes).unwrap();

        let anchor_latest = fs::read(&anchor_path).unwrap();
        let mut foreign: Value = serde_json::from_slice(&anchor_latest).unwrap();
        foreign["exports"][1]["jobId"] = json!("asset-studio-job-another");
        fs::write(&anchor_path, serde_json::to_vec(&foreign).unwrap()).unwrap();
        assert!(photo_export::latest(root, pid, &geometry, None).is_err());
        fs::write(&anchor_path, &anchor_latest).unwrap();
        let copied = first_dir.join("photos.json");
        assert!(copied.is_file());
        assert_eq!(
            photo_export::latest(root, pid, &geometry, second.id).unwrap(),
            Some(second)
        );
    }

    pub(crate) fn module_fixture(temp: &Path) -> (projects::Project, Draft, PathBuf) {
        module_fixture_with_walls(temp, &["North wall"])
    }

    fn module_fixture_with_walls(
        temp: &Path,
        walls: &[&str],
    ) -> (projects::Project, Draft, PathBuf) {
        let project = projects::Library::at(temp.join("app"))
            .create("Module review QA")
            .unwrap();
        let (root, pid) = (&project.root, project.info.id.as_str());
        let color = temp.join("front.png");
        RgbaImage::from_pixel(32, 32, Rgba([100, 25, 30, 255]))
            .save(&color)
            .unwrap();
        let items: Vec<_> = walls.iter().map(|name| json!({
            "name":name,"route":"module","viewType":"wall","views":["front","side"],"depthEnabled":false
        })).collect();
        let mut image_stage = new_job(root, pid, &color, "Return one module", json!(items));
        for name in walls {
            for role in ["image:front", "image:side"] {
                image_stage = import_color(root, pid, &image_stage, name, role, &color, true);
            }
        }
        let geometry = set_stage(root, pid, &image_stage, Stage::Geometry).unwrap();
        let model = temp.join("Wall-textured.glb");
        fs::write(&model, textured_fixture(false)).unwrap();
        (project, geometry, model)
    }

    pub(crate) fn textured_fixture(external: bool) -> Vec<u8> {
        let mut bin = Vec::new();
        // One nondegenerate triangle and three UVs.
        for value in [
            0.0_f32, 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.,
        ] {
            bin.extend(value.to_le_bytes());
        }
        let mut image = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(2, 2, Rgba([120, 25, 65, 255])))
            .write_to(&mut image, image::ImageFormat::Png)
            .unwrap();
        let image = image.into_inner();
        bin.extend_from_slice(&image);
        let texture = if external {
            json!({"uri":"offline-texture.png"})
        } else {
            json!({"bufferView":2,"mimeType":"image/png"})
        };
        let payload = json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
            "nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"TEXCOORD_0":1},"material":0}]}],
            "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
            "textures":[{"source":0}],"images":[texture],
            "buffers":[{"byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36,"target":34962},
                {"buffer":0,"byteOffset":36,"byteLength":24,"target":34962},
                {"buffer":0,"byteOffset":60,"byteLength":image.len()}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                {"bufferView":1,"componentType":5126,"count":3,"type":"VEC2"}]
        });
        let mut chunk = serde_json::to_vec(&payload).unwrap();
        while chunk.len() % 4 != 0 {
            chunk.push(b' ');
        }
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend(((28 + chunk.len() + bin.len()) as u32).to_le_bytes());
        out.extend((chunk.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(chunk);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(bin);
        out
    }

    #[test]
    fn exact_textured_module_return_survives_backup_and_does_not_follow_old_side_binding() {
        use super::super::{module_return, photo_export};
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, model) = module_fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        assert!(
            module_return::rows(root, pid, &draft).unwrap()[0]
                .binding
                .is_none()
        );
        photo_export::export(root, pid, &draft).unwrap();
        let binding = module_return::rows(root, pid, &draft)
            .unwrap()
            .remove(0)
            .binding
            .unwrap();
        let external = temp.path().join("External.glb");
        fs::write(&external, textured_fixture(true)).unwrap();
        assert!(
            module_return::import(root, pid, &draft, &binding, &external)
                .unwrap_err()
                .contains("External GLB images")
        );
        let invalid = temp.path().join("Invalid.glb");
        fs::write(&invalid, b"not a GLB").unwrap();
        assert!(module_return::import(root, pid, &draft, &binding, &invalid).is_err());
        assert!(module_return::import(root, "other-project", &draft, &binding, &model).is_err());
        let (pending, added) = module_return::import(root, pid, &draft, &binding, &model).unwrap();
        assert!(added);
        assert_eq!(pending.stage, Stage::Geometry);
        let (same, added) = module_return::import(root, pid, &pending, &binding, &model).unwrap();
        assert!(!added);
        assert_eq!(same, pending);
        let before = open_drafts(root, pid).unwrap().remove(0);
        let rows = module_return::rows(root, pid, &before).unwrap();
        assert_eq!(rows[0].pending_name.as_deref(), Some("Wall-textured.glb"));
        assert!(rows[0].binding.is_none());
        let shown = rows[0].review.clone().unwrap();
        let unchanged = fs::read(root.join(INDEX)).unwrap();
        let preview = module_return::preview(root, pid, &before, &shown).unwrap();
        assert_eq!(preview.name, "North wall");
        assert_eq!(preview.model.images.len(), 1);
        assert_eq!(preview.model.bytes.as_slice(), fs::read(&model).unwrap());
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), unchanged);
        assert!(module_return::preview(root, "other-project", &before, &shown).is_err());
        let files = before
            .module_returns
            .backup_files(root, &before.id)
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            fs::read(root.join(&files[0].0)).unwrap(),
            fs::read(&model).unwrap()
        );
        let backup_home = temp.path().join("backups");
        fs::create_dir(&backup_home).unwrap();
        let backup = project.backup(&backup_home).unwrap();
        let restored = projects::Library::at(temp.path().join("restored"))
            .restore(&backup)
            .unwrap();
        let copy = open_drafts(&restored.root, &restored.info.id)
            .unwrap()
            .remove(0);
        assert_eq!(
            fs::read(restored.root.join(&files[0].0)).unwrap(),
            fs::read(&model).unwrap()
        );
        let history = module_return::rows(&restored.root, &restored.info.id, &copy).unwrap();
        assert_eq!(history[0].earlier, 0);
        assert!(history[0].binding.is_none());
        assert!(!restored.root.join("asset-studio-photo-exports").exists());
        let restored_preview = module_return::preview(
            &restored.root,
            &restored.info.id,
            &copy,
            history[0].review.as_ref().unwrap(),
        )
        .unwrap();
        assert_eq!(
            restored_preview.model.bytes.as_slice(),
            fs::read(&model).unwrap()
        );

        let images = set_stage(root, pid, &before, Stage::Images).unwrap();
        let side = temp.path().join("new-side.png");
        RgbaImage::from_pixel(32, 32, Rgba([55, 9, 15, 255]))
            .save(&side)
            .unwrap();
        let images = import_color(root, pid, &images, "North wall", "image:side", &side, true);
        let geometry = set_stage(root, pid, &images, Stage::Geometry).unwrap();
        assert!(module_return::import(root, pid, &before, &binding, &model).is_err());
        assert!(module_return::preview(root, pid, &geometry, &shown).is_err());
        let unchanged = fs::read(root.join(INDEX)).unwrap();
        for decision in [Decision::Accept, Decision::Reject] {
            assert!(module_return::review_pending(root, pid, &geometry, &shown, decision).is_err());
        }
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), unchanged);

        assert!(
            module_return::rows(root, pid, &geometry).unwrap()[0]
                .review
                .is_none()
        );
        assert!(module_return::import(root, pid, &geometry, &binding, &model).is_err());
        photo_export::export(root, pid, &geometry).unwrap();
        assert!(module_return::import(root, pid, &geometry, &binding, &model).is_err());
        let row = module_return::rows(root, pid, &geometry).unwrap().remove(0);
        assert_eq!(row.earlier, 1);
        let (new, added) =
            module_return::import(root, pid, &geometry, &row.binding.unwrap(), &model).unwrap();
        assert!(added);
        let copies = new.module_returns.backup_files(root, &new.id).unwrap();
        assert_eq!(copies.len(), 2);
        assert_ne!(copies[0].0, copies[1].0);
        assert_eq!(copies[0].1, copies[1].1);
        let current = module_return::rows(root, pid, &new).unwrap()[0]
            .review
            .clone()
            .unwrap();
        fs::write(root.join(&copies[1].0), b"changed").unwrap();
        assert!(module_return::rows(root, pid, &new).unwrap()[0].damaged);
        assert!(module_return::preview(root, pid, &new, &current).is_err());
        assert!(module_return::preview(root, pid, &new, &shown).is_err());
    }

    #[test]
    fn exact_module_review_preserves_history_and_needs_no_local_export_after_restore() {
        use super::super::{module_return as m, photo_export};
        let temp = tempfile::tempdir().unwrap();
        let (project, draft, model) = module_fixture(temp.path());
        let (root, pid) = (&project.root, project.info.id.as_str());
        photo_export::export(root, pid, &draft).unwrap();
        let row = |draft: &Draft| m::rows(root, pid, draft).unwrap().remove(0);
        let binding = row(&draft).binding.unwrap();
        let (pending, _) = m::import(root, pid, &draft, &binding, &model).unwrap();
        let first = row(&pending).review.unwrap();
        let local = |draft: &Draft| draft.module_returns.backup_files(root, &draft.id).unwrap();
        let backup_home = temp.path().join("backups");
        fs::create_dir(&backup_home).unwrap();
        let backup = project.backup(&backup_home).unwrap();
        let restored = projects::Library::at(temp.path().join("restored"))
            .restore(&backup)
            .unwrap();
        let rp = &restored.info.id;
        let copy = open_drafts(&restored.root, rp).unwrap().remove(0);
        assert!(m::review_pending(&restored.root, pid, &copy, &first, Decision::Accept).is_err());
        assert!(!restored.root.join("asset-studio-photo-exports").exists());
        let accepted_copy =
            m::review_pending(&restored.root, rp, &copy, &first, Decision::Accept).unwrap();
        assert_eq!(accepted_copy.stage, Stage::Geometry);
        let r = m::rows(&restored.root, rp, &accepted_copy)
            .unwrap()
            .remove(0);
        assert_eq!(r.accepted_name.as_deref(), Some("Wall-textured.glb"));
        assert!(r.review.is_none() && r.binding.is_none());
        assert_eq!(open_drafts(root, pid).unwrap()[0], pending);
        let accepted = m::review_pending(root, pid, &pending, &first, Decision::Accept).unwrap();
        assert!(!m::import(root, pid, &accepted, &binding, &model).unwrap().1);
        assert!(m::review_pending(root, pid, &pending, &first, Decision::Reject).is_err());
        assert!(m::review_pending(root, pid, &accepted, &first, Decision::Reject).is_err());
        assert_eq!(local(&accepted), local(&pending));

        // A second valid GLB with distinct bytes, but unchanged visible geometry.
        let original = textured_fixture(false);
        let length = u32::from_le_bytes(original[12..16].try_into().unwrap()) as usize;
        let mut bytes = original[..20 + length].to_vec();
        bytes.extend_from_slice(b"    ");
        bytes.extend_from_slice(&original[20 + length..]);
        let total = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&total.to_le_bytes());
        bytes[12..16].copy_from_slice(&((length + 4) as u32).to_le_bytes());
        let other = temp.path().join("Replacement.glb");
        fs::write(&other, &bytes).unwrap();
        let (next, added) = m::import(
            root,
            pid,
            &accepted,
            &row(&accepted).binding.unwrap(),
            &other,
        )
        .unwrap();
        assert!(added);
        let second = row(&next).review.unwrap();
        assert_ne!(first, second);
        let stored = root.join(&local(&next)[1].0);
        let index = fs::read(root.join(INDEX)).unwrap();
        bytes[20 + length] = b'\t';
        fs::write(&stored, &bytes).unwrap();
        for decision in [Decision::Accept, Decision::Reject] {
            assert!(m::review_pending(root, pid, &next, &second, decision).is_err());
            assert!(m::review_pending(root, pid, &next, &first, decision).is_err());
        }
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), index);
        fs::copy(&other, &stored).unwrap();
        let rejected = m::review_pending(root, pid, &next, &second, Decision::Reject).unwrap();
        assert_eq!(rejected.stage, Stage::Geometry);
        let reopened = open_drafts(root, pid).unwrap().remove(0);
        assert_eq!(reopened, rejected);
        let status = row(&reopened);
        assert_eq!(status.accepted_name.as_deref(), Some("Wall-textured.glb"));
        assert!(!status.accepted_damaged);
        assert_eq!(status.rejected, 1);
        assert!(status.review.is_none());
        assert_eq!(local(&next), local(&reopened));
        let (retry, added) =
            m::import(root, pid, &reopened, &status.binding.unwrap(), &other).unwrap();
        assert!(added);
        let third = row(&retry).review.unwrap();
        assert_ne!(third, second);
        assert!(m::review_pending(root, pid, &retry, &second, Decision::Accept).is_err());
        let replacement = m::review_pending(root, pid, &retry, &third, Decision::Accept).unwrap();
        let status = row(&replacement);
        assert_eq!(status.accepted_name.as_deref(), Some("Replacement.glb"));
        assert_eq!((status.earlier, status.rejected), (1, 1));
        assert_eq!(local(&replacement).len(), 3);

        let backup2 = project.backup(&backup_home).unwrap();
        let again = projects::Library::at(temp.path().join("restored-again"))
            .restore(&backup2)
            .unwrap();
        let restored_again = open_drafts(&again.root, &again.info.id).unwrap().remove(0);
        assert_eq!(restored_again.module_returns, replacement.module_returns);
        assert_eq!(
            restored_again
                .module_returns
                .backup_files(&again.root, &replacement.id)
                .unwrap(),
            local(&replacement)
        );
        let json = serde_json::to_value(&replacement.module_returns).unwrap();
        assert_eq!(json[0]["status"], "accepted");
        assert_eq!(json[1]["status"], "rejected");
        assert_eq!(json[2]["active"], true);
        for entry in json.as_array().unwrap() {
            assert_eq!(entry["review"]["reviewedBy"], "human");
            assert!(entry["review"]["reviewedAtUnixMs"].as_u64().unwrap() > 0);
        }
    }

    #[test]
    #[ignore = "Creates a two-module disposable fixture for native OS-drop testing"]
    fn manual_gpui_module_drop_fixture() {
        use super::super::{module_return, photo_export};
        let target = std::env::var("AETHER_MODULE_QA").unwrap();
        let (project, draft, model) =
            module_fixture_with_walls(Path::new(&target), &["North wall", "East wall"]);
        let (root, pid) = (&project.root, project.info.id.as_str());
        photo_export::export(root, pid, &draft).unwrap();
        let rows = module_return::rows(root, pid, &draft).unwrap();
        let north = rows
            .iter()
            .find(|r| r.name == "North wall")
            .unwrap()
            .binding
            .as_ref()
            .unwrap();
        let (saved, added) = module_return::import(root, pid, &draft, north, &model).unwrap();
        assert!(added);
        let rows = module_return::rows(root, pid, &saved).unwrap();
        assert!(
            rows.iter()
                .any(|r| r.name == "North wall" && r.review.is_some())
        );
        assert!(
            rows.iter()
                .any(|r| r.name == "East wall" && r.binding.is_some())
        );
        println!(
            "MODULE_FIXTURE={}\nMODULE_MODEL={}",
            root.display(),
            model.display()
        );
    }

    #[test]
    #[ignore = "Creates a disposable fixture for local GPUI testing"]
    fn manual_gpui_module_fixture() {
        let target = std::env::var("AETHER_MODULE_QA").unwrap();
        let (project, _, model) = module_fixture(Path::new(&target));
        println!(
            "MODULE_FIXTURE={}\nMODULE_MODEL={}",
            project.root.display(),
            model.display()
        );
    }

    #[test]
    #[ignore = "Creates a disposable fixture for local GPUI testing"]
    fn manual_gpui_geometry_fixture() {
        let target = std::env::var("AETHER_GEOMETRY_QA").unwrap();
        let (project, draft, _) = ready_geometry_fixture(Path::new(&target));
        approve_sheet(&project.root, &project.info.id, &draft);
        println!("GEOMETRY_FIXTURE={}", project.root.display());
    }

    #[test]
    #[ignore = "creates a disposable project for real GPUI QA, prints the local fixture path"]
    fn manual_gpui_shared_sheet_fixture() {
        let temp = tempfile::tempdir().unwrap();
        let (project, _, _, _, _) = fixture(temp.path());
        println!("SHARED_FIXTURE={}", project.root.display());
        let _ = temp.keep();
    }
}
