//! Required Images views, independent of candidate storage or provider state.
use super::*;
pub(crate) mod candidate;
pub(crate) mod depth_candidate;
pub(crate) mod depth_request;
pub(crate) mod foliage;
pub(crate) mod inbox_return;
mod model_inbox;
pub(crate) mod module_return;
mod normalize;
pub(crate) mod photo_export;
pub(crate) mod prompt_batch;
pub(crate) mod readiness;
pub(crate) mod request;
pub(crate) mod review_queue;
pub(crate) mod saved_prompt;
pub(crate) mod shared_sheet;

pub(super) fn prepare_unique_module_colors(
    root: &Path,
    project: &str,
    source: &Draft,
    projected: &mut Draft,
    original: Uuid,
    copy: Uuid,
    operation: Uuid,
) -> R<(Vec<module_unique::ImagePair>, Vec<module_unique::CopyFile>)> {
    let input_plan = request::verified_inputs(root, source)?;
    let item = retained_items(source)
        .iter()
        .find(|item| item.id == Some(original) && item.route == Route::Module)
        .ok_or("The original Module is not in the accepted catalog.")?;
    let mut images = Vec::new();
    let mut files = Vec::new();
    for view in &item.views {
        let role = color_role(item, *view);
        let old = request::render_with_plan(
            root,
            project,
            source,
            request::Target {
                item_id: original,
                role: role.clone(),
            },
            input_plan.as_deref(),
        )?;
        let new = request::render_with_plan(
            root,
            project,
            projected,
            request::Target {
                item_id: copy,
                role,
            },
            input_plan.as_deref(),
        )?;
        let (image, file) = projected
            .color_candidates
            .inherit_one_color(&source.id, &old, &new, operation)?;
        images.push(image);
        files.push(file);
    }
    if !images.iter().any(|image| image.role == "image:front") {
        return Err("Accept the original Module Front before making an instance unique.".into());
    }
    Ok((images, files))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepthSetting {
    Off,
    On,
    Mixed,
}

pub(crate) fn depth_setting(draft: &Draft) -> Option<DepthSetting> {
    let mut eligible = retained_items(draft)
        .iter()
        .filter(|item| item.route != Route::Foliage)
        .map(|item| item_depth(draft, item));
    let first = eligible.next()?;
    Some(if eligible.any(|enabled| enabled != first) {
        DepthSetting::Mixed
    } else if first {
        DepthSetting::On
    } else {
        DepthSetting::Off
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Requirement {
    pub item_id: Uuid,
    pub name: String,
    pub color_roles: Vec<String>,
    pub required_depth_roles: Vec<String>,
}

pub(crate) fn requirements(draft: &Draft) -> Vec<Requirement> {
    if draft.stage != Stage::Images || require_images_catalog(draft).is_err() {
        return Vec::new();
    }
    accepted_requirements(draft)
}

fn accepted_requirements(draft: &Draft) -> Vec<Requirement> {
    retained_items(draft)
        .iter()
        .filter_map(|item| {
            let color_roles = item
                .views
                .iter()
                .map(|view| color_role(item, *view))
                .collect();
            let required_depth_roles = if !item_depth(draft, item) {
                Vec::new()
            } else if item.route == Route::SharedProp {
                vec!["depth:front".into()]
            } else {
                item.views
                    .iter()
                    .map(|view| format!("depth:{}", view_name(*view)))
                    .collect()
            };
            Some(Requirement {
                item_id: item.id?,
                name: item.name.clone(),
                color_roles,
                required_depth_roles,
            })
        })
        .collect()
}

fn view_name(view: View) -> &'static str {
    match view {
        View::Front => "front",
        View::Back => "back",
        View::Side => "side",
        View::Top => "top",
    }
}

fn color_role(item: &Item, view: View) -> String {
    let prefix = if item.route == Route::Foliage {
        "foliage"
    } else {
        "image"
    };
    format!("{prefix}:{}", view_name(view))
}

/// This is the existing Images UI preference, not an MCP mutation.
pub(crate) fn set_depth(root: &Path, project: &str, expected: &Draft, enabled: bool) -> R<Draft> {
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let draft = book
        .drafts
        .iter_mut()
        .find(|row| *row == expected)
        .ok_or("The selected job changed. Reopen it before changing depth.")?;
    if draft.stage != Stage::Images {
        return Err("Open the Images stage before changing depth.".into());
    }
    require_images_catalog(draft)?;
    draft.verify_composition_inputs(root)?;
    if depth_setting(draft).is_none() {
        return Err("Foliage does not use depth maps.".into());
    }
    if draft.depth_enabled == Some(enabled) {
        return Ok(draft.clone());
    }
    draft.depth_enabled = Some(enabled);
    let saved = draft.clone();
    check_project(root, project)?;
    book.save(root)?;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_roles_and_depth_preference_survive_reopen_and_catalog_changes() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("View roles").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let source = temp.path().join("source.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([6, 8, 25, 255]))
            .save(&source)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Gate".into(),
            "Wall and props".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let sibling = create_with_local_source(
            root,
            pid,
            "Sibling".into(),
            "Unrelated".into(),
            Mode::Composite,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let read = |id: &str| {
            open_drafts(root, pid)
                .unwrap()
                .into_iter()
                .find(|r| r.id == id)
                .unwrap()
        };
        let put = |draft: &Draft, items: Value| {
            let args = json!({"projectId":pid,"id":draft.id,"expectedRevision":revision(draft, pid, b"workflow"),
                            "items":items});
            submit(root, pid, serde_json::from_value(args).unwrap()).unwrap();
            read(&draft.id)
        };
        let approved = set_stage(root, pid, &draft, Stage::Composition).unwrap();
        let pending = put(
            &approved,
            json!([
                {"name":"Wall","route":"module","viewType":"wall","depthEnabled":true},
                {"name":"Barrel","route":"shared-prop","views":["front","side"]},
                {"name":"Fern","route":"foliage"}
            ]),
        );
        let approved = review(root, pid, &pending, Decision::Accept).unwrap();
        assert!(requirements(&approved).is_empty());
        assert!(set_depth(root, pid, &approved, true).is_err());
        let images = set_stage(root, pid, &approved, Stage::Images).unwrap();
        assert!(depth_setting(&images) == Some(DepthSetting::Mixed));
        let initial = requirements(&images);
        assert_eq!(initial[0].color_roles, ["image:front", "image:side"]);
        assert_eq!(
            initial[0].required_depth_roles,
            ["depth:front", "depth:side"]
        );
        assert_eq!(initial[1].color_roles, ["image:front", "image:side"]);
        assert!(initial[1].required_depth_roles.is_empty());
        assert_eq!(
            initial[2].color_roles,
            [
                "foliage:front",
                "foliage:back",
                "foliage:side",
                "foliage:top"
            ]
        );
        let original = root.join(&images.source.as_ref().unwrap().members(&images.id)[0].0);
        let bytes = fs::read(&original).unwrap();
        let before = fs::read(root.join(INDEX)).unwrap();
        fs::write(&original, b"tampered").unwrap();
        assert!(
            set_depth(root, pid, &images, true)
                .unwrap_err()
                .contains("SHA-256")
        );
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), before);
        fs::write(original, bytes).unwrap();
        let enabled = set_depth(root, pid, &images, true).unwrap();
        let mut exact = images.clone();
        exact.depth_enabled = Some(true);
        assert_eq!(enabled, exact);
        assert!(
            set_depth(root, pid, &images, false)
                .unwrap_err()
                .contains("changed")
        );
        assert_eq!(read(&sibling.id), sibling);
        assert!(accepted_current(&enabled));
        let enabled_rows = requirements(&enabled);
        assert_eq!(enabled_rows[1].required_depth_roles, ["depth:front"]);
        assert!(enabled_rows[2].required_depth_roles.is_empty());
        let restored = library
            .restore(&library.backup(&project, None).unwrap())
            .unwrap();
        let backup = get(&restored.root, &restored.info.id, &enabled.id).unwrap();
        assert_eq!(backup["workflow"]["depthEnabled"], true);
        assert_eq!(backup["workflow"]["imageRequirements"], json!(enabled_rows));
        assert_eq!(backup["startsGeneration"], false);
        let disabled = set_depth(root, pid, &enabled, false).unwrap();
        assert!(
            requirements(&disabled)
                .iter()
                .all(|row| row.required_depth_roles.is_empty())
        );
        for (now, before) in requirements(&disabled).iter().zip(initial.iter()) {
            assert_eq!(now.item_id, before.item_id);
            assert_eq!(now.color_roles, before.color_roles);
        }
        let back = set_stage(root, pid, &disabled, Stage::Composition).unwrap();
        let addition = put(
            &back,
            json!([{"name":"Roof","route":"module","depthEnabled":true}]),
        );
        let confirmed = review(root, pid, &addition, Decision::Accept).unwrap();
        let final_stage = set_stage(root, pid, &confirmed, Stage::Images).unwrap();
        assert_eq!(requirements(&final_stage).len(), 4);
        assert!(
            requirements(&final_stage)
                .iter()
                .all(|row| row.required_depth_roles.is_empty())
        );
        assert!(
            get(root, pid, &final_stage.id).unwrap()["workflow"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["depthEnabled"] == false)
        );
        assert_eq!(read(&sibling.id), sibling);
        let foliage_job = create_with_local_source(
            root,
            pid,
            "Ferns".into(),
            "Only foliage".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let foliage_job = set_stage(root, pid, &foliage_job, Stage::Composition).unwrap();
        let foliage_job = put(&foliage_job, json!([{"name":"Fern","route":"foliage"}]));
        let foliage_job = review(root, pid, &foliage_job, Decision::Accept).unwrap();
        let foliage_job = set_stage(root, pid, &foliage_job, Stage::Images).unwrap();
        assert!(depth_setting(&foliage_job).is_none());
        assert!(set_depth(root, pid, &foliage_job, true).is_err());
    }
}
