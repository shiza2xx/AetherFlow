use super::*;
use asset_studio_jobs::catalog::image_roles::shared_sheet as backend;
use backend::{GuideDecision, GuideReviewTarget};

pub(super) struct Panel {
    project: String,
    root: PathBuf,
    draft: Draft,
    rows: Vec<GuideReviewTarget>,
    shown: Option<(GuideReviewTarget, Arc<RenderImage>)>,
}

enum Action {
    List,
    Preview(GuideReviewTarget),
    Decide(GuideReviewTarget, GuideDecision),
}

impl Studio {
    fn open_studio_guides(&mut self, action: Action, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (&self.project, self.asset_studio_ui.selected.clone())
        else { return };
        if draft.stage != Stage::Geometry || self.import_busy || self.chat.busy() {
            return;
        }
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        if let Action::Decide(ref key, _) = action {
            let displayed = self.asset_studio_ui.guide_review.as_ref()
                .filter(|p| p.root == root && p.project == pid && p.draft == draft)
                .and_then(|p| p.shown.as_ref())
                .is_some_and(|(shown, _)| shown.decision.is_none()
                    && shown.operation_id == key.operation_id && shown.receipt_sha256 == key.receipt_sha256);
            if !displayed { return; }
        }
        self.import_busy = true;
        self.status = None;
        cx.notify();
        let data = (root.clone(), pid.clone(), draft.clone());
        let work = cx.background_executor().spawn(async move {
            let (root, pid, draft) = data;
            let shown = match action {
                Action::List => None,
                Action::Preview(key) => {
                    let result: backend::GuidePreview = backend::preview_guide(&root, &pid, &draft, key.operation_id, &key.receipt_sha256)?;
                    let mut pixels = result.png;
                    for pixel in pixels.pixels_mut() { pixel.0.swap(0, 2); }
                    Some((result.target, Arc::new(RenderImage::new([image::Frame::new(pixels)]))))
                }
                Action::Decide(key, decision) => {
                    backend::decide_guide(&root, &pid, &draft, key.operation_id, &key.receipt_sha256, decision)?;
                    None
                }
            };
            let rows = backend::guide_review_targets(&root, &pid, &draft)?;
            Ok::<Panel, String>(Panel { root, project: pid, draft, rows, shown })
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.asset_studio_ui.selected.as_ref() == Some(&draft)
                    && s.project.as_ref().is_some_and(|p| p.info.id == pid && p.root == root)
                {
                    match result {
                        Ok(panel) => s.asset_studio_ui.guide_review = Some(panel),
                        Err(error) => {
                            if let Some(panel) = s.asset_studio_ui.guide_review.as_mut() {
                                panel.shown = None;
                            }
                            s.status = Some(format!("{} {error}",s.language.text(
                                "Could not verify this guide.", "Не получилось проверить эту направляющую.")));
                        }
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_guide_review(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mut out = div().flex().flex_col().gap_1().child(div().flex().gap_2().child(button(
            "studio-geometry-guides", t("Review saved guides", "Проверить направляющие"), false,
            cx, |s, cx| s.open_studio_guides(Action::List, cx),
        )));
        let Some(panel) = self.asset_studio_ui.guide_review.as_ref().filter(|p|
            &p.draft == draft && self.project.as_ref().is_some_and(|r| r.info.id == p.project && r.root == p.root))
        else { return out };
        if panel.rows.is_empty() {
            return out.child(small(t("No guides have been generated for this job yet.",
                "Для этой задачи пока не построено ни одной направляющей.")));
        }
        out = out.child(small(t("Open a saved guide to check its source before approving it.",
            "Открой сохранённую направляющую, чтобы проверить её перед принятием.")));
        for row in &panel.rows {
            let key = row.clone();
            let kind = match row.label.as_str() {
                "Module" => t("Module", "Модуль"),
                "Separated prop" => t("Separated prop", "Отдельный объект"),
                _ => t("Shared model", "Общая модель"),
            };
            let decision = match row.decision {
                None => t("Waiting", "На проверке"),
                Some(GuideDecision::Accept) => t("Accepted", "Принята"),
                Some(GuideDecision::Reject) => t("Rejected", "Отклонена"),
            };
            let tag = row.operation_id.to_string();
            let label = match &row.item_name {
                Some(name) => format!("{name} · {kind} · {decision} · {}", &tag[..8]),
                None => format!("{kind} · {decision} · {}", &tag[..8]),
            };
            out = out.child(div().flex().gap_2().items_center()
                .child(div().min_w_0().flex_1().child(small(label)))
                .child(button(SharedString::from(format!("studio-guide-open-{tag}")), t("Open", "Открыть"), false,
                    cx, move |s, cx| s.open_studio_guides(Action::Preview(key.clone()), cx))));
        }
        if let Some((shown, preview)) = &panel.shown {
            let subject = shown.item_name.as_deref().unwrap_or(t("Shared model", "Общая модель"));
            let tag = shown.operation_id.to_string();
            out = out.child(small(format!("{}: {subject} · {}", t("Preview", "Просмотр"), &tag[..8])));
            out = out.child(img(preview.clone()).w(px(272.)).h(px(272.)).object_fit(gpui::ObjectFit::Contain));
            if shown.decision.is_none() {
                let accept = shown.clone();
                let reject = shown.clone();
                out = out.child(div().flex().gap_2()
                    .child(button("studio-guide-accept", t("Accept guide", "Принять направляющую"), true,
                        cx, move |s, cx| s.open_studio_guides(Action::Decide(accept.clone(), GuideDecision::Accept), cx)))
                    .child(button("studio-guide-reject", t("Reject guide", "Отклонить направляющую"), false,
                        cx, move |s, cx| s.open_studio_guides(Action::Decide(reject.clone(), GuideDecision::Reject), cx))));
            }
        }
        out
    }
}
