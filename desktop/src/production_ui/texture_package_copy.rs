//! Explicit Stage 9 chooser and foreground admission for one checked copy.
use super::*;
use crate::production::{TextureCopyDestination, TextureCopyTarget};
use std::ffi::OsStr;

#[derive(Default)]
pub(super) struct State {
    action: Option<Arc<()>>,
    note: Option<String>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.action.is_some()
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.note.as_deref()
    }

    fn finish(&mut self, note: impl Into<String>) {
        self.action = None;
        self.note = Some(note.into());
    }
}

impl Studio {
    fn forget_checked_texture_package(&mut self, index: u8) {
        if let Some(row) = self
            .production_ui
            .group_package_status
            .as_mut()
            .and_then(|packages| packages.as_mut().ok())
            .and_then(|rows| rows.get_mut(usize::from(index)))
        {
            *row = Err("Check the selected group's saved package again.".into());
        }
    }

    pub(super) fn texture_package_copy_button(
        &self,
        target: TextureCopyTarget,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        (!self.production_ui.group_package_copy.busy()).then(|| {
            button(
                "texture-group-save-copy",
                "Save group package copy…",
                false,
                cx,
                move |s, cx| s.begin_texture_package_copy(target.clone(), cx),
            )
        })
    }

    fn texture_copy_scope_matches(&self, target: &TextureCopyTarget) -> bool {
        let ui = &self.production_ui;
        if ui.view_prompt_draft.is_some()
            || ui.group_package_busy
            || self.active_view_prompt_scope().as_ref() != Some(&target.scope)
        {
            return false;
        }
        let Some(run) = ui.route.group_run() else {
            return false;
        };
        let selected = ui.group.min(run.groups.len().saturating_sub(1));
        if run.manifest.sha256 != target.partition || selected != usize::from(target.index) {
            return false;
        }
        ui.group_package_status
            .as_ref()
            .and_then(|rows| rows.as_ref().ok())
            .and_then(|rows| rows.get(selected))
            .and_then(|package| package.as_ref().ok())
            .is_some_and(|package| package.lineage == target.lineage)
    }

    fn still_admitting_texture_copy(
        &mut self,
        token: &Arc<()>,
        target: &TextureCopyTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        let copy = &self.production_ui.group_package_copy;
        if copy.action.as_ref().is_none_or(|a| !Arc::ptr_eq(a, token)) {
            return false;
        }
        if !self.texture_copy_scope_matches(target) {
            self.production_ui.group_package_copy = State::default();
            cx.notify();
            return false;
        }
        true
    }

    fn begin_texture_package_copy(&mut self, target: TextureCopyTarget, cx: &mut Context<Self>) {
        if self.production_ui.group_package_copy.busy() || !self.texture_copy_scope_matches(&target)
        {
            return;
        }
        let token = Arc::new(());
        self.production_ui.group_package_copy = State {
            action: Some(token.clone()),
            note: Some("Checking the exact saved package…".into()),
        };
        let work = target.clone();
        let proof = cx.background_executor().spawn(async move { work.verify() });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let proof = proof.await;
            let Ok(Some((verified, response))) = weak.update(cx, |s, cx| {
                if !s.still_admitting_texture_copy(&token, &target, cx) {
                    return None;
                }
                let verified = match proof {
                    Ok(verified) => verified,
                    Err(error) => {
                        s.forget_checked_texture_package(target.index);
                        s.production_ui.group_package_copy.finish(error);
                        cx.notify();
                        return None;
                    }
                };
                s.production_ui.group_package_copy.note =
                    Some("Choose a folder for this copy.".into());
                let response = cx.prompt_for_paths(PathPromptOptions {
                    directories: true,
                    files: false,
                    multiple: false,
                    prompt: Some("Save verified group package copy".into()),
                });
                cx.notify();
                Some((verified, response))
            }) else {
                return;
            };

            let response = response.await;
            let Ok(Some(staging)) = weak.update(cx, |s, cx| {
                if !s.still_admitting_texture_copy(&token, &target, cx) {
                    return None;
                }
                let destination = match response {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        TextureCopyDestination::choose(&target.scope.root, &paths.remove(0))
                    }
                    Ok(Ok(None)) => Err("Folder choice cancelled. Nothing was saved.".into()),
                    _ => Err("Choose one destination folder. Nothing was saved.".into()),
                };
                match destination {
                    Ok(destination) => {
                        s.production_ui.group_package_copy.note =
                            Some("Saving a checked copy…".into());
                        cx.notify();
                        Some(
                            cx.background_executor()
                                .spawn(async move { verified.stage(destination) }),
                        )
                    }
                    Err(error) => {
                        s.production_ui.group_package_copy.finish(error);
                        cx.notify();
                        None
                    }
                }
            }) else {
                return;
            };

            let staged = staging.await;
            let _ = weak.update(cx, |s, cx| {
                if !s.still_admitting_texture_copy(&token, &target, cx) {
                    return; // Drop the private staged copy; no external folder is published.
                }
                let note = match staged.and_then(|ready| ready.publish()) {
                    Ok(folder) => format!(
                        "Saved {} in your chosen folder. Stage unchanged.",
                        folder
                            .file_name()
                            .and_then(OsStr::to_str)
                            .unwrap_or("the verified copy"),
                    ),
                    Err(error) => {
                        if TextureCopyTarget::source_changed(&error) {
                            s.forget_checked_texture_package(target.index);
                        }
                        error
                    }
                };
                s.production_ui.group_package_copy.finish(note);
                cx.notify();
            });
        })
        .detach();
    }
}
