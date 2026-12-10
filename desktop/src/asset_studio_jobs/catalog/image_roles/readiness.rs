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

pub(crate) struct Master {
    pub name: String,
    pub roles: Vec<Row>,
}

pub(crate) fn check(root: &Path, project: &str, expected: &Draft) -> R<Vec<Master>> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    if draft.stage != Stage::Images {
        return Err("Open the Images stage before checking its required views.".into());
    }
    require_images_catalog(draft)?;
    let plan = request::verified_inputs(root, draft)?;
    let mut masters = Vec::new();
    for req in requirements(draft) {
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
        masters.push(Master {
            name: req.name,
            roles,
        });
    }
    check_project(root, project)?;
    if !Book::load(root)?.drafts.contains(expected) {
        return Err("The job changed during verification. Reopen it and check again.".into());
    }
    Ok(masters)
}
