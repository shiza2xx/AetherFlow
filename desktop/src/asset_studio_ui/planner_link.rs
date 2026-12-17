use super::*;
use crate::asset_studio_jobs::planner_link::{self, Opened, Scope};

/// Prepared off-thread, after opening the exact Book link and owned source.
pub(crate) struct LinkedView {
    job: Opened,
    crop: Option<crop::Prepared>,
}

impl LinkedView {
    pub(crate) fn read(scope: &Scope, expected_id: &str) -> Result<Self, String> {
        let job = planner_link::open(scope, expected_id)?;
        let crop = if job.draft.stage == Stage::Source {
            crop::Prepared::load(&scope.root, &job.draft)?
        } else {
            None
        };
        job.recheck(scope)?;
        Ok(Self { job, crop })
    }
}

impl Studio {
    pub(crate) fn install_planner_asset_job(
        &mut self,
        scope: &Scope,
        view: LinkedView,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.page != Page::Tasks
            || self.import_busy
            || self.chat.busy()
            || self.project.as_ref().is_none_or(|project| {
                project.root != scope.root || project.info.id != scope.project
            })
        {
            return Err(planner_link::OPEN_CHANGED.into());
        }
        view.job.recheck(scope)?;
        self.clear_planner_asset_job();
        self.clear_workbench_task_draft();
        // Unlike ordinary open_assets(), this route must not activate a
        // preselected finished Asset or resume a different Asset Studio job.
        self.page = Page::Assets;
        self.entry = None;
        self.status = None;
        self.asset_workflow_open = false;
        self.asset_studio_ui = Ui {
            open: true,
            rows: view.job.rows,
            selected: Some(view.job.draft),
            crop_view: view.crop.map(|crop| crop::View::new(crop, cx)),
            ..Ui::default()
        };
        self.reload_linked_studio_geometry(cx);
        self.reload_studio_assembly(cx);
        cx.notify();
        Ok(())
    }
}
