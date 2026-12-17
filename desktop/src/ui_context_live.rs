use crate::{Page, Studio, Tab, projects};
use gpui::{AnyElement, Context, IntoElement, Styled, Task, canvas, px};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

mod transport;
pub(crate) use transport::{Capability, scope_tag};

const SESSION: Duration = Duration::from_secs(30 * 60);

struct Live {
    project: String,
    instance: Uuid,
    endpoint: transport::Endpoint,
    _receiver: Task<()>,
    pending: Option<transport::NativeQuery>,
}

#[derive(Default)]
pub(crate) struct State(Option<Live>);
impl State {
    pub(crate) fn enabled(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.endpoint.current_capability().is_some())
    }
    pub(crate) fn stop(&mut self) {
        self.0.take();
    }
}

fn screen(page: Page) -> &'static str {
    match page {
        Page::Dashboard => "Dashboard",
        Page::Projects => "Projects",
        Page::Characters | Page::Production => "Characters",
        Page::Assets => "Assets",
        Page::References => "Gallery",
        Page::Notebook => "Notebook",
        Page::Tasks => "Planner",
        Page::Unity => "Unity Activity",
        Page::Settings => "Settings",
        Page::Workbench => "3D Workbench",
        Page::Review => "Model Review",
    }
}

impl Studio {
    pub(crate) fn temporary_ui_context_config(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        self.live_ui_context.stop();
        let active = self.project.as_ref().ok_or("Open a managed project first.")?;
        let (root, info) = projects::inspect_project(&active.root)?;
        if self.catalog_root.as_ref() != Some(&root) || info.id != active.info.id {
            return Err("The exact project window changed. Reopen Projects.".into());
        }
        let base = crate::project_mcp::command_config(&root)?;
        let (endpoint, rx) = transport::Endpoint::start(info.id.clone(), scope_tag(&root,&info.id), SESSION)
            .map_err(str::to_string)?;
        let cap = endpoint.current_capability().ok_or(transport::NOT_LIVE)?;
        let (port, proof) = cap.values();
        let instance = Uuid::new_v4();
        let task = cx.spawn(async move |entity, cx| {
            while let Ok(request) = rx.recv().await {
                let updated = entity.update(cx, |studio, cx| {
                    let Some(state) = studio.live_ui_context.0.as_mut() else { return; };
                    if state.instance != instance || state.project != request.requested_project
                        || Instant::now() >= request.expires || state.pending.is_some() {
                        return;
                    }
                    state.pending = Some(request);
                    cx.notify();
                });
                if updated.is_err() { break; }
            }
        });
        self.live_ui_context.0 = Some(Live {
            project: info.id,
            instance,
            endpoint,
            _receiver: task,
            pending: None,
        });
        // The temporary session never writes a proof to project/book or logs.
        Ok(format!("{base}\nenv = {{ AETHERFLOW_UI_CONTEXT_PORT = \"{port}\", AETHERFLOW_UI_CONTEXT_PROOF = \"{proof}\" }}"))
    }

    pub(crate) fn live_ui_paint(&mut self) -> Option<AnyElement> {
        let state = self.live_ui_context.0.as_mut()?;
        let query = state.pending.take()?;
        let project_id = state.project.clone();
        let instance = state.instance;
        if !self.project.as_ref().is_some_and(|p| {
            p.info.id == project_id && self.catalog_root.as_ref() == Some(&p.root)
        }) || Instant::now() >= query.expires
        {
            query.reply(None);
            return None;
        }
        let exposed_character = matches!(self.page, Page::Characters | Page::Production | Page::Review)
            && self.in_character_scope();
        let character = exposed_character.then(|| self.catalog.selected().unwrap());
        let asset = (matches!(self.page, Page::Assets | Page::Review) && self.in_asset_scope())
            .then(|| self.assets.selected().unwrap());
        let mut context = json!({
            "projectId":project_id, "workspaceInstanceId":instance,
            "screen":screen(self.page),"uiLive":true,"scope":"exact-native-window",
            "mode":match self.page {
                Page::Production=>"production", Page::Workbench=>"model-workbench",
                Page::Review=>"model-review",_=>"screen",
            },
            "characterId":character.map(|c|c.id.clone()),"assetId":asset.map(|a|a.id.clone()),
            "viewer":null, "viewerStatus":"not-verified",
        });
        if self.page == Page::Production && exposed_character {
            context["production"] = self.production_ui.live_steps(self.workspace.as_deref());
        }
        if self.page == Page::Assets {
            context["assetStudio"] = self.asset_studio_ui.live_context();
        }
        let review = (self.page == Page::Review && self.tab == Tab::Review
            && exposed_character && !self.asset_comparison.active()
            && !self.import_busy && self.glb.is_some())
            .then(|| self.slot.zip(self.surface.clone())).flatten()
            .and_then(|(slot, surface)| self.review_state.get(slot).map(|rev| {
                (slot, surface, rev.id().to_owned())
            }));
        let motion = self.capture_page_settled.clone();
        Some(canvas(
            |_,_,_| (),
            move |_,(),window,cx| {
                // App reads are tied to the exact GPUI canvas render pass.
                if let Some((slot, surface, revision)) = review {
                    if motion.get() {
                        if let Some(frame) = surface.read(cx).capture_frame(window) {
                            let (w,h) = frame.size();
                            context["viewer"]=json!({
                                "slot":slot.label(),"revisionSha256":revision,
                                "width":w,"height":h,"yaw":frame.view().yaw,"pitch":frame.view().pitch
                            });
                            context["viewerStatus"]=json!("presented");
                        }
                    }
                }
                query.reply(Some(context));
            }
        ).absolute().top_0().left_0().w(px(1.)).h(px(1.)).into_any_element())
    }
}

pub(crate) fn request(cap: Option<Capability>, root: &std::path::Path, project: &str) -> Result<Value, String> {
    cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.request(project, scope_tag(root,project)))
        .map_err(str::to_owned)
}

pub(crate) fn capability_from_subprocess_env() -> Option<Capability> {
    let port=std::env::var("AETHERFLOW_UI_CONTEXT_PORT").ok()?.parse().ok()?;
    let proof=std::env::var("AETHERFLOW_UI_CONTEXT_PROOF").ok()?;
    Capability::from_settings(port,&proof)
}
