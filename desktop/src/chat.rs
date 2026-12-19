use crate::{
    LINE, MUTED, Studio, Tab, button,
    chat_history::{History, Outcome, Scope},
    codex_bridge::{self as bridge, Backend, SessionEvent},
    glb, small, title,
    workspace::Slot,
};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, ScrollHandle, div, prelude::*, px, rgb,
};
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
    history: History,
    history_loaded: bool,
    history_error: Option<String>,
    scroll: ScrollHandle,
    generation: u64,
    reply: String,
    status: Option<String>,
    probe: bool,
    running: Option<Running>,
    continuation: Option<bridge::ReviewSession>,
    verified_test: Option<bridge::VerifiedTestBinding>,
}

enum Event {
    Stream(SessionEvent),
    Saving,
}

enum RunResult {
    Candidate(crate::workspace::Review, Arc<glb::Scene>),
    ReplyOnly(bridge::ReviewSession),
}

impl Chat {
    pub(crate) fn production_metadata_adapter(
        &self,
    ) -> Option<bridge::production_metadata::Adapter> {
        bridge::production_metadata::Adapter::selected(&self.backend)
    }

    pub fn new(backend: Backend, cx: &mut Context<Studio>) -> Self {
        Self {
            backend,
            focus: cx.focus_handle(),
            draft: String::new(),
            history: History::default(),
            history_loaded: false,
            history_error: None,
            scroll: ScrollHandle::new(),
            generation: 0,
            reply: String::new(),
            status: None,
            probe: false,
            running: None,
            continuation: None,
            verified_test: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn clear_context(&mut self) {
        self.draft.clear();
        self.continuation = None;
        self.verified_test = None;
        self.generation = self.generation.wrapping_add(1);
        self.probe = false;
        self.history = History::default();
        self.history_loaded = false;
        self.history_error = None;
        self.scroll = ScrollHandle::new();
        self.reply.clear();
        self.status = None;
    }
    fn can_continue_test(&self) -> bool {
        self.continuation.is_some() || self.verified_test.is_some()
    }

    fn set_draft(&mut self, text: &str) {
        self.draft = bridge::clean_text(text, 8192);
    }
}

impl Studio {
    fn chat_scope(&self) -> Result<Scope, String> {
        let project = self
            .catalog_root
            .as_deref()
            .ok_or("Open a project first.")?;
        let root = self
            .workspace
            .as_deref()
            .ok_or("Open a review workspace first.")?;
        Scope::new(project, root)
    }

    pub fn ensure_chat_history(&mut self) {
        if self.chat.history_loaded || self.chat.busy() {
            return;
        }
        // A fresh standalone review/card may not have a directory yet.
        if self.review_state.current.is_none()
            && self.workspace.as_ref().is_some_and(|p| !p.exists())
        {
            return;
        }
        self.reload_chat_history();
    }

    fn reload_chat_history(&mut self) {
        self.chat.history_loaded = true;
        self.chat.history_error = None;
        match self.chat_scope().and_then(|scope| scope.read()) {
            Ok(history) => {
                self.chat.history = history;
                self.chat.scroll.scroll_to_bottom();
            }
            Err(e) => {
                self.chat.history = History::default();
                self.chat.history_error = Some(e);
            }
        }
    }

    fn check_codex(&mut self, cx: &mut Context<Self>) {
        if self.chat.probe || self.chat.busy() {
            return;
        }
        self.chat.probe = true;
        self.chat.status = Some("Connecting without a model request…".into());
        cx.notify();
        let backend = self.chat.backend.clone();
        let generation = self.chat.generation;
        let task = cx
            .background_executor()
            .spawn(async move { bridge::probe(&backend) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |studio, cx| {
                if studio.chat.generation != generation {
                    return;
                }
                studio.chat.probe = false;
                studio.chat.status = Some(result.unwrap_or_else(|e| e));
                cx.notify();
            });
        })
        .detach();
    }

    fn check_saved_codex(&mut self, cx: &mut Context<Self>) {
        if self.chat.probe
            || self.chat.busy()
            || self.import_busy
            || self.slot != Some(Slot::Current)
        {
            return;
        }
        let (Some(root), Some(current)) =
            (self.workspace.clone(), self.review_state.current.clone())
        else {
            return;
        };
        if !bridge::has_saved_test_binding(&self.chat.backend, &root) {
            return;
        }
        let scope = match self.chat_scope() {
            Ok(scope) => scope,
            Err(e) => {
                self.chat.status = Some(e);
                cx.notify();
                return;
            }
        };
        self.chat.verified_test = None;
        self.chat.probe = true;
        self.chat.status = Some("Checking the saved test thread without sending a note…".into());
        let backend = self.chat.backend.clone();
        let generation = self.chat.generation;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            bridge::check_saved_test_binding(
                &backend,
                &scope,
                &root,
                &current,
                &AtomicBool::new(false),
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if s.chat.generation != generation {
                    return;
                }
                s.chat.probe = false;
                s.chat.status = Some(match result {
                    Ok(verified) => {
                        s.chat.verified_test = Some(verified);
                        "Saved test thread verified. No turn was sent.".into()
                    }
                    Err(e) => format!("Saved test thread refused: {e}"),
                });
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

    fn start_codex(&mut self, continue_test: bool, cx: &mut Context<Self>) {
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
        self.ensure_chat_history();
        if self.chat.history_error.is_some() {
            return;
        }
        if continue_test {
            let valid = self.chat_scope().is_ok_and(|scope| {
                if let Some(session) = self.chat.continuation.as_ref() {
                    session.matches(&self.chat.backend, &scope, &current)
                } else {
                    self.chat.verified_test.as_ref().is_some_and(|verified| {
                        verified.matches(&self.chat.backend, &scope, &current)
                    })
                }
            });
            if !valid {
                self.chat.continuation = None;
                self.chat.verified_test = None;
                self.chat.status = Some(
                    "The bound test session is no longer available. No request was sent.".into(),
                );
                cx.notify();
                return;
            }
        }
        let mut started = self.chat.history.clone();
        started.begin(note.clone(), self.chat.backend.offline());
        let storage = self.chat_scope().and_then(|scope| {
            let lease = scope.lease()?;
            scope.save(&self.chat.history, &started, &lease)?;
            Ok((scope, lease))
        });
        let (scope, lease) = match storage {
            Ok(pair) => pair,
            Err(e) => {
                self.chat.history_error = Some(e);
                cx.notify();
                return;
            }
        };
        let session = self.chat.continuation.take().filter(|_| continue_test);
        let verified = self
            .chat
            .verified_test
            .take()
            .filter(|_| continue_test && session.is_none());
        self.chat.history = started;
        self.chat.draft.clear();
        self.chat.scroll.scroll_to_bottom();
        self.chat.reply.clear();
        self.chat.status = Some(
            if continue_test {
                "Continuing the bound offline thread…"
            } else if self.chat.backend.offline() {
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
        let worker_scope = scope.clone();
        let generation = self.chat.generation;
        let worker_cancel = cancel.clone();
        let worker = cx.background_executor().spawn(async move {
            let event = |event| {
                let _ = send.send_blocking(Event::Stream(event));
            };
            let result = if let Some(verified) = verified {
                bridge::submit_saved_test(
                    &backend,
                    &worker_scope,
                    &root,
                    &scene.bytes,
                    &current,
                    &note,
                    verified,
                    worker_cancel.clone(),
                    event,
                )
            } else {
                bridge::submit(
                    &backend,
                    &worker_scope,
                    &root,
                    &scene.bytes,
                    &current,
                    &note,
                    session,
                    worker_cancel.clone(),
                    event,
                )
            }?;
            let job = match result {
                bridge::SubmitResult::Candidate(job) => job,
                bridge::SubmitResult::ContinuedAvailable(mut session) => {
                    let mut saving = saving
                        .lock()
                        .map_err(|_| "Cannot save test session binding.")?;
                    if worker_cancel.load(Ordering::Acquire) {
                        return Err("Cancelled. Current model unchanged.".into());
                    }
                    *saving = true;
                    session.persist_test_binding(&worker_cancel)?;
                    return Ok(RunResult::ReplyOnly(session));
                }
            };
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
                if worker_cancel.load(Ordering::Acquire) {
                    return Err("Cancelled. Current model unchanged.".into());
                }
                *saving = true;
            }
            let _ = send.send_blocking(Event::Saving);
            let (state, slot) = state.stage(&root, &candidate.name, &candidate.bytes)?;
            if slot != Slot::Candidate {
                return Err("Review workspace lost its current model.".into());
            }
            Ok::<_, String>(RunResult::Candidate(state, Arc::new(candidate)))
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = recv.recv().await {
                if this
                    .update(cx, |s, cx| {
                        if s.chat.generation != generation {
                            return;
                        }
                        match event {
                            Event::Stream(SessionEvent::Delta(text)) => {
                                s.chat.reply.push_str(&text)
                            }
                            Event::Stream(SessionEvent::FinalText(text)) => s.chat.reply = text,
                            Event::Saving => {
                                s.chat.status = Some("Saving the validated candidate…".into())
                            }
                        }
                        s.chat.scroll.scroll_to_bottom();
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = worker.await;
            let _ = this.update(cx, |s, cx| {
                if s.chat.generation != generation {
                    return;
                }
                s.chat.running = None;
                let outcome = match &result {
                    Ok(RunResult::Candidate(..)) => Outcome::CandidateReady,
                    Ok(RunResult::ReplyOnly(_)) if cancel.load(Ordering::Acquire) => {
                        Outcome::Cancelled
                    }
                    Ok(RunResult::ReplyOnly(_)) => Outcome::ReplyOnly,
                    Err(e) if e == "Cancelled. Current model unchanged." => Outcome::Cancelled,
                    Err(_) => Outcome::Failed,
                };
                let mut finished = s.chat.history.clone();
                finished.finish(&s.chat.reply, outcome);
                if let Err(e) = scope.save(&s.chat.history, &finished, &lease) {
                    s.chat.history_error = Some(e);
                }
                s.chat.history = finished;
                s.chat.reply.clear();
                s.chat.scroll.scroll_to_bottom();
                match result {
                    Ok(RunResult::Candidate(state, candidate)) => {
                        s.review_state = state;
                        s.show_revision(Slot::Candidate, candidate, cx);
                        s.tab = Tab::Codex;
                        s.chat.status = Some("Candidate ready. Current unchanged.".into());
                    }
                    Ok(RunResult::ReplyOnly(session)) if outcome == Outcome::ReplyOnly => {
                        s.chat.continuation = Some(session);
                        s.chat.status = Some(
                            "Test reply finished without candidate.glb. Current model unchanged."
                                .into(),
                        );
                    }
                    Ok(RunResult::ReplyOnly(_)) => {
                        s.chat.status = Some("Cancelled. Current model unchanged.".into())
                    }
                    Err(e) => s.chat.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn codex_panel(&self, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let mode = if self.chat.backend.offline() {
            t("OFFLINE TEST / no account or model calls", "ОФЛАЙН-ТЕСТ / без аккаунта и запросов к модели")
        } else {
            t("LOCAL CODEX / Send uses your CLI account", "ЛОКАЛЬНЫЙ CODEX / отправка через аккаунт в Codex CLI")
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
                        t("Describe one change to the Current GLB…", "Опиши одно изменение текущей GLB-модели…").into()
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
                            if s.chat.can_continue_test() {
                                s.chat.status = Some("Choose Continue test or New.".into());
                            } else if s.workspace.as_ref().is_some_and(|root| {
                                bridge::has_saved_test_binding(&s.chat.backend, root)
                            }) {
                                s.chat.status =
                                    Some("Check saved test thread or choose Run test.".into());
                            } else {
                                s.start_codex(false, cx);
                            }
                        } else if k.key == "enter" {
                            if s.chat.draft.len() < crate::chat_history::MAX_NOTE {
                                s.chat.draft.push('\n');
                            }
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
                    .flex_wrap()
                    .gap_1()
                    .child(button("chat-paste", t("Paste note", "Вставить запрос"), false, cx, |s, cx| {
                        if !s.chat.busy()
                            && let Some(t) = cx.read_from_clipboard().and_then(|i| i.text())
                        {
                            s.chat.set_draft(&t);
                            cx.notify();
                        }
                    }))
                    .child(if self.chat.busy() {
                        button("cancel-codex", t("Cancel", "Отменить"), false, cx, |s, cx| {
                            s.cancel_codex(cx)
                        })
                        .into_any_element()
                    } else {
                        button(
                            "start-codex",
                            if self.chat.can_continue_test() {
                                t("New", "Новый тест")
                            } else if self.chat.backend.offline() {
                                t("Run test", "Запустить тест")
                            } else {
                                t("Send", "Отправить")
                            },
                            true,
                            cx,
                            |s, cx| s.start_codex(false, cx),
                        )
                        .into_any_element()
                    })
                    .children(
                        (!self.chat.busy()
                            && self.slot == Some(Slot::Current)
                            && self.chat.can_continue_test())
                        .then(|| {
                            button(
                                "continue-codex-test",
                                t("Continue test", "Продолжить тест"),
                                false,
                                cx,
                                |s, cx| s.start_codex(true, cx),
                            )
                        }),
                    ),
            );
        div().flex().flex_col().gap_2().p_2().flex_1().min_h_0()
            .child(title(t("Codex review", "Правки с Codex")))
            .child(small(mode))
            .child(button("check-codex",t("Check connection", "Проверить подключение"),false,cx,|s,cx|s.check_codex(cx)))
            .children((self.slot == Some(Slot::Current) && self.workspace.as_ref().is_some_and(|root|
                 bridge::has_saved_test_binding(&self.chat.backend, root)))
                .then(|| button("check-saved-test-thread", t("Check saved test thread", "Проверить сохранённый тестовый чат"), false, cx,
                    |s, cx| s.check_saved_codex(cx))))
            .child(small(t("Saved here as plain text. Keep secrets out of notes. Old messages are not sent again.", "История хранится здесь обычным текстом. Не добавляй секреты: старые сообщения повторно не отправляются.")))
            .child(div().id("codex-transcript").flex().flex_col().gap_2().flex_1().min_h_0().overflow_y_scroll()
                .track_scroll(&self.chat.scroll)
                .children(self.chat.history.turns().iter().enumerate().map(|(i, turn)| {
                    let running = self.chat.busy() && i + 1 == self.chat.history.turns().len();
                    let reply = if running { &self.chat.reply } else { &turn.reply };
                    div().flex().flex_col().gap_1().flex_shrink_0().pb_2().border_b_1().border_color(rgb(LINE))
                        .child(small(t("YOU", "ТЫ")))
                        .child(div().text_size(px(12.)).child(turn.note.clone()))
                        .children((!reply.is_empty()).then(|| small(if turn.offline {t("TEST SERVER", "ТЕСТОВЫЙ СЕРВЕР")} else {"CODEX"})))
                        .children((!reply.is_empty()).then(|| div().text_size(px(12.)).text_color(rgb(MUTED)).child(reply.clone())))
                        .children((!running).then(|| small(turn.outcome.label())))
                }))
                .children(self.chat.history.turns().is_empty().then(||small(t("Codex receives a model copy; only you can accept a result.", "Codex получает копию модели. Результат можно принять только вручную.")))))
            .children(self.chat.history_error.as_ref().map(|error| {
                div().flex().flex_col().gap_1()
                    .child(small(error.clone()))
                    .child(button("reload-chat-history", t("Reload history", "Перечитать историю"), false, cx, |s, cx| {
                        if !s.chat.busy() {
                            s.reload_chat_history();
                            cx.notify();
                        }
                    }))
            }))
            .children(self.chat.status.as_ref().map(|message|small(message.clone())))
            .children(open_candidate.then(||button("chat-open-candidate",t("Review candidate", "Проверить предложенную версию"),false,cx,|s,cx|{
                if s.slot==Some(Slot::Candidate) {s.tab=Tab::Review;cx.notify();} else{s.select(Slot::Candidate,cx);}
            })))
            .children((self.chat.history_error.is_none() && (!open_candidate || self.chat.busy())).then_some(bottom))
    }
}
