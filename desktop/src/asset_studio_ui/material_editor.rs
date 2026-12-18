//! A live-only, verified material editing offer. The native button is the
//! sole entry point that can start the local interactive Blender process.
use super::*;
use crate::{
    asset_studio_jobs::catalog::image_roles::shared_sheet::{
        MaterialEditorOffer, MaterialEditorRequest, verify_material_editor_offer,
    },
    production::EditorOpen,
};

pub(super) struct Panel {
    session: Arc<()>,
    request: MaterialEditorRequest,
    root: PathBuf,
    offer: Option<MaterialEditorOffer>,
    note: String,
}

impl Studio {
    fn matches_material_editor(&self, panel: &Panel) -> bool {
        let Some(project) = self.project.as_ref() else { return false; };
        let Some(draft) = self.asset_studio_ui.selected.as_ref() else { return false; };
        let source = &panel.request.source;
        self.page == Page::Assets && self.asset_studio_ui.open
            && self.catalog_root.as_ref() == Some(&project.root)
            && self.scope_matches(&project.root, &project.info.id, draft)
            && project.root == panel.root && project.info.id == source.project_id
            && draft.id == source.asset_job_id
            && draft.stage == Stage::Geometry
            && draft.exact_view_revision(&project.info.id) == source.expected_revision
            && self.entry.is_none() && self.drag.is_none() && !self.archive_ui.open
            && self.asset_studio_ui.picker.is_none() && self.asset_studio_ui.archive_panel.is_none()
            && self.asset_studio_ui.new_job.is_none()
    }

    pub(crate) fn clear_stale_material_editor(&mut self) {
        if self.asset_studio_ui.material_editor.as_ref().is_some_and(|panel| !self.matches_material_editor(panel)) {
            self.asset_studio_ui.material_editor = None;
        }
    }

    pub(crate) fn open_remote_material_editor(
        &mut self,
        request: MaterialEditorRequest,
        cx: &mut Context<Self>,
    ) -> Option<Arc<()>> {
        let (job, revision) = self.remote_module_geometry()?;
        let project=self.project.as_ref()?;
        if job!=request.source.asset_job_id || revision!=request.source.expected_revision
            || project.info.id!=request.source.project_id {
            return None;
        }
        let root=project.root.clone();
        let id=project.info.id.clone();
        let session=Arc::new(());
        let owner=session.clone();
        self.asset_studio_ui.material_editor=Some(Panel{
            session:session.clone(),request:request.clone(),root:root.clone(),offer:None,
            note:"Verifying the exact managed material copy…".into(),
        });
        cx.notify();
        let worker=cx.background_executor().spawn(async move {verify_material_editor_offer(&root,&id,request)});
        cx.spawn(async move |entity,cx|{
            let result=worker.await;
            let _=entity.update(cx, |s,cx|{
                if s.asset_studio_ui.material_editor.as_ref().is_none_or(|panel|
                    !Arc::ptr_eq(&panel.session,&owner) || !s.matches_material_editor(panel)) {
                    return;
                }
                let panel=s.asset_studio_ui.material_editor.as_mut().unwrap();
                match result {
                    Ok(offer)=>{
                        panel.note="Verified managed material copy. Click Open in Blender to launch it.".into();
                        panel.offer=Some(offer);
                    }
                    Err(error)=>panel.note=error,
                }
                cx.notify();
            });
        }).detach();
        Some(session)
    }

    fn confirm_material_editor(&mut self,cx:&mut Context<Self>){
        if self.asset_studio_ui.material_editor.as_ref().is_none_or(|panel|!self.matches_material_editor(panel)){
            return;
        }
        let panel=self.asset_studio_ui.material_editor.as_mut().unwrap();
        let Some(offer)=panel.offer.take() else {return;};
        let owner=panel.session.clone();
        panel.note="Rechecking the exact working BLEND and local Blender…".into();
        cx.notify();
        let worker=cx.background_executor().spawn(async move {offer.prepare_on_click()});
        cx.spawn(async move |entity,cx|{
            let result=worker.await;
            let _=entity.update(cx,|s,cx|{
                if s.asset_studio_ui.material_editor.as_ref().is_none_or(|panel|
                    !Arc::ptr_eq(&panel.session,&owner) || !s.matches_material_editor(panel)) {
                    return;
                }
                let result=result.and_then(|editor|{
                    #[cfg(test)]
                    if let Some(capture)=&s.asset_studio_ui.module_workbench_editor_capture {
                        return editor.capture().map(|request|{
                            capture.lock().expect("material editor capture lock").push(request);
                            EditorOpen::Started
                        });
                    }
                    editor.launch()
                });
                let Some(panel)=s.asset_studio_ui.material_editor.as_mut() else {return;};
                panel.note=match result{
                    Ok(EditorOpen::Started)=>"Blender started for the exact material working copy.".into(),
                    Ok(EditorOpen::AlreadyRunning)=>"Blender is already open for this material copy.".into(),
                    Err(error)=>error,
                };
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_material_editor(&self,panel:&Panel,cx:&mut Context<Self>)->impl IntoElement{
        let mut body=div().id("studio-material-editor").w_full().flex().flex_col().gap_2()
            .child(title("Material Workbench"))
            .child(small(panel.note.clone()))
            .child(div().flex().child(button("studio-material-editor-close","Close",false,cx,|s,cx|{
                s.asset_studio_ui.material_editor=None;
                cx.notify();
            })));
        if let Some(offer)=panel.offer.as_ref() && self.matches_material_editor(panel) {
            let component=div().relative().flex()
                .child(button("studio-material-editor-open","Open in Blender",false,cx,|s,cx|s.confirm_material_editor(cx)))
                .children(self.live_ui_context.material_editor_paint(&panel.session,offer.operation_id));
            body=body.child(small(format!("Material: {}",offer.material)))
                .child(small(format!("Meshes: {}",offer.objects.join(", "))))
                .child(small("Only edit the intended packed texture in working.blend. This does not submit or approve an edit."))
                .child(component);
        }
        body
    }
}
