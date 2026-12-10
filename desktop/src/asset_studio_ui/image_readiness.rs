use super::*;
use asset_studio_jobs::catalog::image_roles::readiness::{
    self, Accepted, Master, Pending, SheetFront, State,
};

pub(super) struct Snapshot {
    draft: Draft,
    result: Result<Vec<Master>, String>,
}

fn label(state: State) -> String {
    if state.waiting_for_color {
        return "Waiting for this view's accepted color".into();
    }
    let accepted = match (state.accepted, state.pending) {
        (Accepted::Missing, Pending::Review) => return "Pending review".into(),
        (Accepted::Missing, Pending::Unverified) => return "Pending file not verified".into(),
        (Accepted::Missing, _) => "Missing",
        (Accepted::Earlier, _) => "Earlier inputs",
        (Accepted::Unverified, _) => "Accepted file not verified",
        (Accepted::Current, _) => "Accepted",
    };
    let pending = match state.pending {
        Pending::None => "",
        Pending::Review => " + pending review",
        Pending::Unverified => " + pending file not verified",
    };
    format!("{accepted}{pending}")
}

impl Studio {
    fn check_studio_image_readiness(&mut self, shown: Draft, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let current = |s: &Self, root: &std::path::Path, pid: &str, shown: &Draft| {
            s.page == Page::Assets
                && s.asset_studio_ui.open
                && s.project
                    .as_ref()
                    .is_some_and(|p| p.root == root && p.info.id == pid)
                && s.asset_studio_ui.selected.as_ref() == Some(shown)
                && shown.stage == Stage::Images
                && s.asset_studio_ui.image_request_preview.is_none()
                && s.asset_studio_ui.depth_request_preview.is_none()
                && s.asset_studio_ui.image_prompt_editor.is_none()
                && s.asset_studio_ui.new_job.is_none()
        };
        if self.import_busy
            || self.chat.busy()
            || self.asset_studio_ui.picker.is_some()
            || !current(self, &root, &pid, &shown)
        {
            return;
        }
        let work = (root.clone(), pid.clone(), shown.clone());
        self.import_busy = true;
        self.asset_studio_ui.image_readiness = None;
        self.status = Some("Verifying required image roles…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { readiness::check(&work.0, &work.1, &work.2) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = None;
                if current(s, &root, &pid, &shown) {
                    s.asset_studio_ui.image_readiness = Some(Snapshot {
                        draft: shown,
                        result,
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_image_readiness(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let shown = draft.clone();
        let mut section =
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().flex().items_center().gap_2().child(button(
                    "studio-image-readiness",
                    "Check image readiness",
                    false,
                    cx,
                    move |s, cx| s.check_studio_image_readiness(shown.clone(), cx),
                )));
        let Some(snapshot) = self
            .asset_studio_ui
            .image_readiness
            .as_ref()
            .filter(|s| &s.draft == draft)
        else {
            return section;
        };
        let rows = match &snapshot.result {
            Ok(rows) => rows,
            Err(error) => {
                return section.child(small(format!("Could not verify image readiness: {error}")));
            }
        };
        let count = rows
            .iter()
            .flat_map(|m| &m.roles)
            .filter(|r| r.state.ready())
            .count();
        let total: usize = rows.iter().map(|m| m.roles.len()).sum();
        section = section.child(small(format!(
            "Last check: {count}/{total} required image roles accepted. Shared sheets are separate."
        )));
        for m in rows {
            let summary = m
                .roles
                .iter()
                .map(|row| format!("{}: {}", row.role, label(row.state)))
                .collect::<Vec<_>>()
                .join(" · ");
            section = section.child(small(format!("{} · {summary}", m.name)));
        }
        let sources = rows
            .iter()
            .filter_map(|m| m.sheet_input.as_ref().map(|input| (m, input)))
            .collect::<Vec<_>>();
        if !sources.is_empty() {
            let ready = sources.iter().filter(|(_, row)| row.state.ready()).count();
            section = section
                .child(title("Shared prop sheet inputs"))
                .child(small(format!(
                    "{ready}/{} Front inputs ready. This does not build or approve a sheet.",
                    sources.len()
                )));
            for (master, input) in sources {
                let choice = match input.front {
                    SheetFront::Color => "Color Front",
                    SheetFront::Depth => "Depth Front",
                };
                let status = if input.state.waiting_for_color {
                    format!("Waiting for Color Front ({})", label(input.color))
                } else {
                    label(input.state)
                };
                section = section.child(small(format!("{} · {choice}: {status}", master.name)));
            }
        }
        section
    }
}
