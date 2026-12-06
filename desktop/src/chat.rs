use crate::{
    LINE, MUTED, Studio, Tab, button,
    codex_bridge::{self as bridge, Backend, SessionEvent},
    glb, small, title,
    workspace::Slot,
};
use gpui::{Context, Div, FocusHandle, KeyDownEvent, MouseButton, div, prelude::*, px, rgb};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

struct Running {
    cancelled: Arc<AtomicBool>,
    // Holding this lock only covers the transition into the short non-cancellable save.
    saving: Arc<Mutex<bool>>,
}

pub struct Chat {
    backend: Backend,
    focus: FocusHandle,
    draft: String,
    note: String,
    reply: String,
    status: Option<String>,
    probe: bool,
    running: Option<Running>,
}

enum Event {
    Stream(SessionEvent),
    Saving,
}

impl Chat {
    pub fn new(backend: Backend, cx: &mut Context<Studio>) -> Self {
        Self {
            backend,
            focus: cx.focus_handle(),
            draft: String::new(),
            note: String::new(),
            reply: String::new(),
            status: None,
            probe: false,
            running: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn clear_context(&mut self) {
        self.draft.clear();
        self.note.clear();
        self.reply.clear();
        self.status = None;
    }
    fn set_draft(&mut self, text: &str) {
        self.draft = bridge::clean_text(text, 8192);
    }
}

impl Studio {
    fn check_codex(&mut self, cx: &mut Context<Self>) {
        if self.chat.probe || self.chat.busy() {
            return;
        }
        self.chat.probe = true;
        self.chat.status = Some("Connecting without a model request…".into());
        cx.notify();
        let backend = self.chat.backend.clone();
        let task = cx
            .background_executor()
            .spawn(async move { bridge::probe(&backend) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |studio, cx| {
                studio.chat.probe = false;
                studio.chat.status = Some(result.unwrap_or_else(|e| e));
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_codex(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &self.chat.running else {
            return;
        };
        let Ok(saving) = run.saving.lock() else {
            return;
        };
        if *saving {
            return;
        }
        run.cancelled.store(true, Ordering::Release);
        self.chat.status = Some("Cancelling…".into());
        cx.notify();
    }

    fn start_codex(&mut self, cx: &mut Context<Self>) {
        if self.chat.busy() || self.chat.probe || self.import_busy {
            return;
        }
        let Some(scene) = self
            .glb
            .clone()
            .filter(|_| self.slot == Some(Slot::Current))
        else {
            self.chat.status = Some("Open the Current GLB before sending.".into());
            cx.notify();
            return;
        };
        if self.review_state.candidate.is_some() {
            self.chat.status = Some("Resolve the pending candidate first.".into());
            cx.notify();
            return;
        }
        let Some(root) = self.workspace.clone() else {
            return;
        };
        let Some(current) = self.review_state.current.clone() else {
            return;
        };
        let note = self.chat.draft.trim().to_owned();
        if note.is_empty() {
            self.chat.status = Some("Add a note first.".into());
            cx.notify();
            return;
        }
        self.chat.note = note.clone();
        self.chat.reply.clear();
        self.chat.status = Some(
            if self.chat.backend.offline() {
                "Running offline replay…"
            } else {
                "Starting local Codex…"
            }
            .into(),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let saving = Arc::new(Mutex::new(false));
        self.chat.running = Some(Running {
            cancelled: cancel.clone(),
            saving: saving.clone(),
        });
        let backend = self.chat.backend.clone();
        let state = self.review_state.clone();
        let (send, recv) = async_channel::bounded(32);
        cx.notify();
        let worker = cx.background_executor().spawn(async move {
            let job = bridge::submit(
                &backend,
                &root,
                &scene.bytes,
                &current,
                &note,
                cancel.clone(),
                |event| {
                    let _ = send.send_blocking(Event::Stream(event));
                },
            )?;
            let path = job.safe_candidate()?;
            let mut candidate = glb::load_reusing(&path, Some(&scene))
                .map_err(|e| format!("Returned GLB was not imported: {e}"))?;
            if current.verify_data(&candidate.bytes) {
                return Err("Codex returned an unchanged GLB; no candidate added.".into());
            }
            candidate.name = if backend.offline() {
                "Offline-Test-Candidate.glb"
            } else {
                "Codex-Candidate.glb"
            }
            .into();
            {
                let mut saving = saving.lock().map_err(|_| "Cannot finalize review job.")?;
                if cancel.load(Ordering::Acquire) {
                    return Err("Cancelled. Current model unchanged.".into());
                }
                *saving = true;
            }
            let _ = send.send_blocking(Event::Saving);
            let (state, slot) = state.stage(&root, &candidate.name, &candidate.bytes)?;
            if slot != Slot::Candidate {
                return Err("Review workspace lost its current model.".into());
            }
            Ok::<_, String>((state, Arc::new(candidate)))
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = recv.recv().await {
                if this
                    .update(cx, |s, cx| {
                        match event {
                            Event::Stream(SessionEvent::Delta(text)) => {
                                s.chat.reply.push_str(&text)
                            }
                            Event::Stream(SessionEvent::FinalText(text)) => s.chat.reply = text,
                            Event::Saving => {
                                s.chat.status = Some("Saving the validated candidate…".into())
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = worker.await;
            let _ = this.update(cx, |s, cx| {
                s.chat.running = None;
                match result {
                    Ok((state, candidate)) => {
                        s.review_state = state;
                        s.show_revision(Slot::Candidate, candidate, cx);
                        s.tab = Tab::Codex;
                        s.chat.status = Some("Candidate ready. Current unchanged.".into());
                        s.chat.draft.clear();
                    }
                    Err(e) => s.chat.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn codex_panel(&self, cx: &mut Context<Self>) -> Div {
        let mode = if self.chat.backend.offline() {
            "OFFLINE TEST / no account or model calls"
        } else {
            "LOCAL CODEX / Send uses your CLI account"
        };
        let open_candidate = self.review_state.candidate.is_some();
        let text = self.chat.draft.clone();
        let focused = self.chat.focus.clone();
        let bottom = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_shrink_0()
            .child(
                div()
                    .id("codex-composer")
                    .track_focus(&focused)
                    .border_1()
                    .border_color(rgb(LINE))
                    .p_2()
                    .min_h(px(48.))
                    .max_h(px(86.))
                    .overflow_y_scroll()
                    .text_size(px(12.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, _| w.focus(&s.chat.focus)),
                    )
                    .child(if text.is_empty() {
                        "Describe one change to the Current GLB…".into()
                    } else {
                        text
                    })
                    .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                        if s.chat.busy() {
                            return;
                        }
                        let k = &e.keystroke;
                        let ctrl = k.modifiers.control || k.modifiers.platform;
                        if ctrl && k.key == "v" {
                            if let Some(t) = cx.read_from_clipboard().and_then(|i| i.text()) {
                                s.chat.set_draft(&t);
                            }
                        } else if k.key == "enter" && !k.modifiers.shift {
                            s.start_codex(cx);
                        } else if k.key == "enter" {
                            s.chat.draft.push('\n');
                        } else if k.key == "backspace" {
                            s.chat.draft.pop();
                        } else if !ctrl && !k.modifiers.alt {
                            if let Some(ch) = &k.key_char {
                                if s.chat.draft.len() + ch.len() <= 8192 {
                                    s.chat.draft.push_str(ch);
                                }
                            } else if k.key == "space" && s.chat.draft.len() < 8192 {
                                s.chat.draft.push(' ');
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(button("chat-paste", "Paste note", false, cx, |s, cx| {
                        if !s.chat.busy()
                            && let Some(t) = cx.read_from_clipboard().and_then(|i| i.text())
                        {
                            s.chat.set_draft(&t);
                            cx.notify();
                        }
                    }))
                    .child(if self.chat.busy() {
                        button("cancel-codex", "Cancel", false, cx, |s, cx| {
                            s.cancel_codex(cx)
                        })
                        .into_any_element()
                    } else {
                        button(
                            "start-codex",
                            if self.chat.backend.offline() {
                                "Run test"
                            } else {
                                "Send"
                            },
                            true,
                            cx,
                            |s, cx| s.start_codex(cx),
                        )
                        .into_any_element()
                    }),
            );
        div().flex().flex_col().gap_2().p_2().flex_1().min_h_0()
            .child(title("Codex review"))
            .child(small(mode))
            .child(button("check-codex","Check connection",false,cx,|s,cx|s.check_codex(cx)))
            .child(div().id("codex-transcript").flex().flex_col().gap_2().flex_1().min_h_0().overflow_y_scroll()
                .children((!self.chat.note.is_empty()).then(||div().flex().flex_col().gap_1()
                    .child(small("YOU"))
                    .child(div().text_size(px(12.)).child(self.chat.note.clone()))))
                .children((!self.chat.reply.is_empty()).then(||div().flex().flex_col().gap_1()
                    .child(small(if self.chat.backend.offline(){"TEST SERVER"}else{"CODEX"}))
                    .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(self.chat.reply.clone()))))
                .children((self.chat.note.is_empty()).then(||small("One request per review job. Codex receives a copy; only you can accept a result."))))
            .children(self.chat.status.as_ref().map(|message|small(message.clone())))
            .children(open_candidate.then(||button("chat-open-candidate","Review candidate",false,cx,|s,cx|{
                if s.slot==Some(Slot::Candidate) {s.tab=Tab::Review;cx.notify();} else{s.select(Slot::Candidate,cx);}
            })))
            .children((!open_candidate||self.chat.busy()).then_some(bottom))
    }
}
