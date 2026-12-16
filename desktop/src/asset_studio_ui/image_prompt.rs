use super::*;
use crate::{LINE, notebook_ui::Editor};
use asset_studio_jobs::catalog::image_roles::{depth_request as depth_backend, saved_prompt};
use gpui::{Entity, Subscription, rgb};

pub(super) struct Form {
    field: Entity<Editor>,
    _subscription: Subscription,
    focus_pending: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum Shown {
    Color(image_request::Preview),
    Depth(depth_request::Preview),
}

impl Shown {
    fn state(&self) -> &saved_prompt::State {
        match self {
            Self::Color(p) => &p.saved_prompt,
            Self::Depth(p) => &p.saved_prompt,
        }
    }

    fn caption(&self) -> (&str, &str, bool) {
        match self {
            Self::Color(p) => (&p.master_name, &p.target.role, false),
            Self::Depth(p) => (&p.item_name, &p.target.role, true),
        }
    }
}

enum Outcome {
    Saved(Box<(Draft, Shown)>),
    Copy(String),
}

impl Studio {
    fn studio_color_prompt_dirty(&self, cx: &Context<Self>) -> bool {
        let ui = &self.asset_studio_ui;
        let Some((form, preview)) = ui
            .image_prompt_editor
            .as_ref()
            .zip(ui.image_request_preview.as_ref())
        else {
            return false;
        };
        let editor = form.field.read(cx);
        editor.is_composing()
            || editor.text.trim() != preview.saved_prompt.current.as_deref().unwrap_or_default()
    }

    pub(crate) fn can_leave_studio_color_prompt(&mut self, cx: &mut Context<Self>) -> bool {
        if self.page == Page::Assets && self.studio_color_prompt_dirty(cx) {
            self.status = Some(
                "Unsaved color prompt. Save it, or copy your text before choosing Discard changes."
                    .into(),
            );
            cx.notify();
            return false;
        }
        true
    }

    fn shown_prompt(&self) -> Option<Shown> {
        match (
            &self.asset_studio_ui.image_request_preview,
            &self.asset_studio_ui.depth_request_preview,
        ) {
            (Some(p), None) => Some(Shown::Color(p.clone())),
            (None, Some(p)) => Some(Shown::Depth(p.clone())),
            _ => None,
        }
    }

    pub(crate) fn sync_studio_image_prompt(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.import_busy {
            return;
        }
        let Some(form) = self.asset_studio_ui.image_prompt_editor.as_mut() else {
            return;
        };
        let width = (window.viewport_size().width - px(540.)).clamp(px(240.), px(620.));
        if form.field.read(cx).width != width {
            form.field.update(cx, |editor, _| editor.width = width);
        }
        if std::mem::take(&mut form.focus_pending) {
            let focus = form.field.read(cx).focus.clone();
            window.defer(cx, move |window, _| window.focus(&focus));
        }
    }

    pub(super) fn open_studio_image_prompt(&mut self, cx: &mut Context<Self>) {
        if self.import_busy
            || self.asset_studio_ui.picker.is_some()
            || self.chat.busy()
            || self.page != Page::Assets
        {
            return;
        }
        let Some(preview) = self.shown_prompt() else {
            return;
        };
        let text = preview.state().current.clone().unwrap_or_default();
        let field = cx.new(|cx| Editor::plain_field(text, saved_prompt::MAX_BYTES, true, cx));
        let subscription = cx.observe(&field, |_, _, cx| cx.notify());
        self.asset_studio_ui.image_prompt_editor = Some(Form {
            field,
            _subscription: subscription,
            focus_pending: true,
        });
        self.status = None;
        cx.notify();
    }

    fn use_studio_image_prompt(&mut self, copy: bool, cx: &mut Context<Self>) {
        if self.import_busy || self.chat.busy() || self.page != Page::Assets {
            return;
        }
        let (Some(project), Some(draft), Some(preview), Some(form)) = (
            &self.project,
            &self.asset_studio_ui.selected,
            self.shown_prompt(),
            &self.asset_studio_ui.image_prompt_editor,
        ) else {
            return;
        };
        let editor = form.field.read(cx);
        if editor.is_composing() {
            return;
        }
        let text = editor.text.to_string();
        let same_text = preview.state().current.as_deref() == Some(text.trim());
        if copy != same_text {
            return;
        }
        let field = form.field.clone();
        let shown = preview.clone();
        let expected = draft.clone();
        let scope_draft = expected.clone();
        let shown_snapshot = shown.clone();
        let scope = (project.root.clone(), project.info.id.clone());
        let (root, pid) = scope.clone();
        self.import_busy = true;
        self.status = None;
        cx.notify();
        let task =
            cx.background_executor().spawn(async move {
                match &shown {
                    Shown::Color(p) if copy => {
                        saved_prompt::for_copy(&root, &pid, &expected, p, &text).map(Outcome::Copy)
                    }
                    Shown::Depth(p) if copy => {
                        depth_backend::prompt_for_copy(&root, &pid, &expected, p, &text)
                            .map(Outcome::Copy)
                    }
                    Shown::Color(p) => saved_prompt::save(&root, &pid, &expected, p, &text).map(
                        |(draft, checked)| Outcome::Saved(Box::new((draft, Shown::Color(checked)))),
                    ),
                    Shown::Depth(p) => depth_backend::save_prompt(&root, &pid, &expected, p, &text)
                        .map(|(draft, checked)| {
                            Outcome::Saved(Box::new((draft, Shown::Depth(checked))))
                        }),
                }
            });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.page == Page::Assets
                    && s.asset_studio_ui.open
                    && s.project
                        .as_ref()
                        .is_some_and(|p| p.root == scope.0 && p.info.id == scope.1)
                    && s.asset_studio_ui.selected.as_ref() == Some(&scope_draft)
                    && s.shown_prompt().as_ref() == Some(&shown_snapshot)
                    && s.asset_studio_ui
                        .image_prompt_editor
                        .as_ref()
                        .is_some_and(|f| f.field == field)
                {
                    match result {
                        Ok(Outcome::Saved(pair)) => {
                            let (saved, checked) = *pair;
                            if let Some(row) =
                                s.asset_studio_ui.rows.iter_mut().find(|r| r.id == saved.id)
                            {
                                *row = saved.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved);
                            match checked {
                                Shown::Color(checked) => {
                                    s.asset_studio_ui.image_request_preview = Some(checked)
                                }
                                Shown::Depth(checked) => {
                                    s.asset_studio_ui.depth_request_preview = Some(checked)
                                }
                            }
                            s.status = Some("Image prompt saved locally.".into());
                        }
                        Ok(Outcome::Copy(text)) if field.read(cx).text.trim() == text => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            s.status = Some("Saved image prompt copied. Nothing sent.".into());
                        }
                        Ok(Outcome::Copy(_)) => {
                            s.status = Some("The editor changed. Nothing copied.".into())
                        }
                        Err(error) => s.status = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn studio_image_prompt_form(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let Some(preview) = self.shown_prompt() else {
            return div();
        };
        let (master, role, depth) = preview.caption();
        let mut layout = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Prompt for the image generator"))
            .child(small(format!("{} · {}", master, role)))
            .child(small(
                "Plain description only. The preparation request is separate.",
            ));
        if self.import_busy {
            return layout.child(small("Checking the input references…"));
        }
        let editor = form.field.read(cx);
        let focus = editor.focus.clone();
        let same = preview.state().current.as_deref() == Some(editor.text.trim());
        let discard = self.studio_color_prompt_dirty(cx);
        let prompt_status = if discard {
            "Unsaved changes"
        } else if same {
            "Saved"
        } else if !editor.text.trim().is_empty() {
            "Unsaved changes"
        } else if preview.state().stale {
            "Earlier prompt is out of date. Save a prompt for the current references."
        } else {
            "No saved prompt"
        };
        layout = layout.child(small(prompt_status)).child(
            div()
                .id("studio-color-prompt-editor")
                .w_full()
                .max_w(px(650.))
                .h(px(155.))
                .px_2()
                .border_1()
                .border_color(rgb(LINE))
                .overflow_y_scroll()
                .track_scroll(&editor.scroll)
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                    window.focus(&focus)
                })
                .child(form.field.clone()),
        );
        let mut actions = div().flex().flex_wrap().gap_2();
        if !same && editor.text.trim().encode_utf16().count() >= 24 {
            actions = actions.child(button(
                "studio-color-prompt-save",
                "Save prompt",
                true,
                cx,
                |s, cx| s.use_studio_image_prompt(false, cx),
            ));
        }
        if same {
            actions = actions.child(button(
                "studio-color-prompt-copy",
                if depth {
                    "Copy depth prompt"
                } else {
                    "Copy image prompt"
                },
                true,
                cx,
                |s, cx| s.use_studio_image_prompt(true, cx),
            ));
        }
        layout.child(actions.child(button(
            "studio-color-prompt-back",
            if discard {
                "Discard changes"
            } else {
                "Back to request"
            },
            false,
            cx,
            move |s, cx| {
                if s.import_busy || (!discard && !s.can_leave_studio_color_prompt(cx)) {
                    return;
                }
                s.asset_studio_ui.image_prompt_editor = None;
                s.status = None;
                if discard {
                    s.asset_studio_ui.image_request_preview = None;
                    s.refresh_studio_manual_images(cx);
                }
                cx.notify();
            },
        )))
    }
}
