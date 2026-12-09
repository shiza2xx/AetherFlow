use super::*;
use crate::{LINE, asset_studio_jobs::BriefEdit, notebook_ui::Editor};
use gpui::{Entity, Subscription, rgb};

pub(super) struct Form {
    expected: Draft,
    fields: [Entity<Editor>; 4],
    _subscriptions: Vec<Subscription>,
    error: Option<String>,
    focus_pending: bool,
}

impl Studio {
    pub(crate) fn sync_studio_brief(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(form) = self.asset_studio_ui.brief.as_mut() else {
            return;
        };
        // Account for the persistent shell sidebar and the saved jobs column.
        let width = (window.viewport_size().width - px(540.)).clamp(px(240.), px(620.));
        for field in &form.fields {
            if field.read(cx).width != width {
                field.update(cx, |editor, _| editor.width = width);
            }
        }
        if std::mem::take(&mut form.focus_pending) {
            let focus = form.fields[0].read(cx).focus.clone();
            window.defer(cx, move |window, _| window.focus(&focus));
        }
    }

    pub(super) fn open_studio_brief(&mut self, cx: &mut Context<Self>) {
        if self.import_busy || self.asset_studio_ui.picker.is_some() || self.chat.busy() {
            return;
        }
        let Some(expected) = self.asset_studio_ui.selected.clone() else {
            return;
        };
        let fields = [
            (expected.target.clone(), 32 * 1024, true),
            (expected.inclusions.join("\n"), 550 * 1024, true),
            (expected.exclusions.join("\n"), 550 * 1024, true),
            (expected.dimensions.clone(), 4 * 1024, false),
        ]
        .map(|(text, limit, multiline)| {
            cx.new(|cx| Editor::plain_field(text, limit, multiline, cx))
        });
        let subscriptions = fields
            .iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        self.entry = None;
        self.asset_studio_ui.pasted_for = None;
        self.asset_studio_ui.crop_drag = None;
        self.asset_studio_ui.error = None;
        self.asset_studio_ui.brief = Some(Form {
            expected,
            fields,
            _subscriptions: subscriptions,
            error: None,
            focus_pending: true,
        });
        cx.notify();
    }

    fn save_studio_brief(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(form)) = (&self.project, &mut self.asset_studio_ui.brief) else {
            return;
        };
        if self.import_busy
            || self.page != Page::Assets
            || self.asset_studio_ui.selected.as_ref() != Some(&form.expected)
            || form
                .fields
                .iter()
                .any(|field| field.read(cx).is_composing())
        {
            return;
        }
        let (root, pid) = (project.root.clone(), project.info.id.clone());
        let scope = (root.clone(), pid.clone(), form.expected.clone());
        let [target, include, exclude, dimensions] = form
            .fields
            .each_ref()
            .map(|field| field.read(cx).text.to_string());
        let expected = form.expected.clone();
        let edit = BriefEdit {
            target,
            include,
            exclude,
            dimensions,
        };
        self.import_busy = true;
        form.error = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { asset_studio_jobs::save_brief(&root, &pid, &expected, edit) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.page == Page::Assets
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui
                        .brief
                        .as_ref()
                        .is_some_and(|form| form.expected == scope.2)
                {
                    match result {
                        Ok(saved) => {
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            s.asset_studio_ui.brief = None;
                        }
                        Err(error) => {
                            if let Some(form) = s.asset_studio_ui.brief.as_mut() {
                                form.error = Some(error);
                                form.focus_pending = true;
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_brief_form(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let specs = [
            ("studio-brief-target", "What to create (required)", 85.),
            ("studio-brief-include", "Include · one per line", 110.),
            ("studio-brief-exclude", "Exclude · one per line", 110.),
            ("studio-brief-dimensions", "Dimensions (optional)", 40.),
        ];
        let mut layout = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(form.expected.name.clone()))
            .child(small("01  SOURCE · EDIT BRIEF"));
        if self.import_busy {
            return layout.child(small("Saving brief…"));
        }
        for ((id, label, height), editor) in specs.into_iter().zip(&form.fields) {
            let e = editor.read(cx);
            let focus = e.focus.clone();
            layout = layout.child(small(label)).child(
                div()
                    .id(id)
                    .w_full()
                    .max_w(px(650.))
                    .h(px(height))
                    .px_2()
                    .border_1()
                    .border_color(rgb(LINE))
                    .overflow_y_scroll()
                    .track_scroll(&e.scroll)
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                        window.focus(&focus)
                    })
                    .child(editor.clone()),
            );
        }
        layout = layout.children(form.error.as_ref().map(|err| small(err.clone())));
        layout.child(
            div()
                .flex()
                .gap_2()
                .child(button(
                    "studio-brief-save",
                    "Save brief",
                    true,
                    cx,
                    |s, cx| {
                        s.save_studio_brief(cx);
                    },
                ))
                .child(button(
                    "studio-brief-cancel",
                    "Cancel",
                    false,
                    cx,
                    |s, cx| {
                        if !s.import_busy {
                            s.asset_studio_ui.brief = None;
                            cx.notify();
                        }
                    },
                )),
        )
    }

    pub(super) fn saved_studio_brief(draft: &Draft) -> Div {
        let mut body = div().flex().flex_col().gap_1();
        for (label, lines) in [
            ("Include", &draft.inclusions),
            ("Exclude", &draft.exclusions),
        ] {
            if !lines.is_empty() {
                body = body.child(small(label));
                for line in lines {
                    body = body.child(div().child(line.clone()));
                }
            }
        }
        if !draft.dimensions.is_empty() {
            body = body
                .child(small("Dimensions"))
                .child(div().child(draft.dimensions.clone()));
        }
        body
    }
}
