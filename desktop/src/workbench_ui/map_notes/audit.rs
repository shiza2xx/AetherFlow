use super::*;
use std::path::PathBuf;

impl Studio {
    pub(super) fn texture_audit_controls(
        &self,
        v: &MapView,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (origin, _) = v.selection.managed.as_ref()?;
        if self.entry.is_some()
            || self.import_busy
            || self.chat.busy()
            || v.notes.writing
            || !self.can_copy_asset(origin)
        {
            return None;
        }
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child(button(
                "audit-working-copy-texture",
                "Audit saved texture edit",
                false,
                cx,
                |s, cx| {
                    if s.active_map_notes().is_some() && s.entry.is_none() {
                        s.show_path(PathAction::WorkbenchTextureCopyAudit, cx);
                    }
                },
            ));
        if let Some(report) = &v.notes.texture_copy_audit {
            row = row
                .child(button(
                    "copy-working-texture-audit",
                    "Copy audit report",
                    false,
                    cx,
                    |s, cx| s.copy_workbench_texture_audit(cx),
                ))
                .child(small(format!(
                    "{} changed pixels · {} object(s)",
                    report.changed_pixels, report.affected_objects
                )));
        }
        Some(row)
    }

    pub(crate) fn audit_workbench_texture_copy(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if v.notes.writing || v.notes.brush.path().is_some() {
            return;
        }
        let Some((origin, map)) = v.selection.managed.clone() else {
            return;
        };
        let selection = v.selection.clone();
        if !self.can_copy_asset(&origin) {
            self.status = Some("Audit needs the exact approved Current asset.".into());
            cx.notify();
            return;
        }
        if let Some(v) = &mut self.workbench_ui.map_view {
            v.notes.texture_copy_audit = None;
        }
        self.import_busy = true;
        self.status =
            Some("Auditing the saved BLEND and the exact selected packed texture…".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            crate::production::audit_asset_copy_texture(&origin, &map, &folder)
        });
        cx.spawn(async move |entity,cx| {
            let result = task.await;
            let _ = entity.update(cx, |s,cx| {
                s.import_busy = false;
                if let Some(v) = &mut s.workbench_ui.map_view
                    && Arc::ptr_eq(&v.selection,&selection) {
                    s.status = Some(match result {
                        Ok(report) => {
                            let line = format!("Texture audit passed: {} changed RGB pixel(s) on {} object(s). No Candidate created.",
                                report.changed_pixels,report.affected_objects);
                            v.notes.texture_copy_audit = Some(Arc::new(report));
                            line
                        }
                        Err(e) => format!("Texture audit refused: {e}"),
                    });
                } else {
                    s.status = Some("The texture audit view changed. Reopen the map to audit again.".into());
                }
                cx.notify();
            });
        }).detach();
    }

    fn copy_workbench_texture_audit(&mut self, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(v) = self.active_map_notes() else {
            return;
        };
        let (Some((origin, map)), Some(audit)) = (
            v.selection.managed.clone(),
            v.notes.texture_copy_audit.clone(),
        ) else {
            return;
        };
        if v.notes.writing || v.notes.brush.path().is_some() {
            return;
        }
        let selection = v.selection.clone();
        self.import_busy = true;
        self.status = Some("Rechecking the audited working-copy files…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { audit.checked_report(&origin, &map) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.workbench_ui
                    .map_view
                    .as_ref()
                    .is_none_or(|v| !Arc::ptr_eq(&v.selection, &selection))
                {
                    s.status = Some("Audit not copied: selected texture changed.".into());
                    cx.notify();
                    return;
                }
                s.status = Some(
                    match result.and_then(|t| s.map_delivery_check(&selection).map(|_| t)) {
                        Ok(text) => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            "Texture audit report copied. No Candidate created.".into()
                        }
                        Err(e) => format!("Audit report not copied: {e}"),
                    },
                );
                cx.notify();
            });
        })
        .detach();
    }
}
