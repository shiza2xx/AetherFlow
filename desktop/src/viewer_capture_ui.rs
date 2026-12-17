//! User-only capture and checked Open in the Character Model Review dock.
use crate::{
    LINE, MUTED, PANEL, Page, Studio, Tab, WHITE, button, glb,
    model_surface::{CaptureStamp, CapturedFrame, ModelSurface},
    viewer_capture::{self, Owner, Prepared, Source, SourceSeal},
    viewer_capture_request::{self as request, Binding, Claim, Offer},
};
use gpui::{
    BackgroundExecutor, Context, Div, Entity, EntityId, Subscription, Window, div, prelude::*, px,
    rgb,
};
use std::{path::PathBuf, sync::Arc, time::Instant};
use uuid::Uuid;

const VIEW_CHANGED: &str = "The viewport changed. Save the settled Material view again.";
const WAIT: &str = "Wait for the Material viewport to finish before saving.";

#[derive(Default)]
pub(crate) struct Ui {
    ticket: Option<Arc<()>>,
    running: bool,
    note: Option<String>,
    arm_action: Option<Arc<()>>,
    armed: Option<Armed>,
    request_note: Option<String>,
}

impl Ui {
    pub(crate) fn camera_change_blocked(&self) -> bool {
        self.running || self.arm_action.is_some() || self.armed.is_some()
    }
}

struct Armed {
    epoch: Arc<()>,
    _resize: Subscription,
    retire: RetireOffer,
    offer: Offer,
    source: Source,
    seal: SourceSeal,
    surface: EntityId,
    stamp: CaptureStamp,
    deadline: Instant,
    pending: Option<Uuid>,
}

// When the native scope goes away, retire only this exact still-unclaimed
// offer. An app crash or a busy peer can miss the best-effort retirement;
// neither case grants any live viewer authority or extends its expiry.
struct RetireOffer(Option<(BackgroundExecutor, PathBuf, Offer)>);

impl RetireOffer {
    fn new(worker: BackgroundExecutor, root: PathBuf, offer: Offer) -> Self {
        Self(Some((worker, root, offer)))
    }

    fn release(&mut self) {
        self.0 = None;
    }
}

impl Drop for RetireOffer {
    fn drop(&mut self) {
        if let Some((worker, root, offer)) = self.0.take()
            && offer.still_fresh()
        {
            worker
                .spawn(async move {
                    let _ = request::disarm(&root, &offer, None);
                })
                .detach();
        }
    }
}

pub(crate) struct Probe {
    offer: Offer,
    root: PathBuf,
    seal: SourceSeal,
    deadline: Instant,
}

pub(crate) struct ProbeResult {
    offer: Uuid,
    pending: Result<Option<Uuid>, String>,
}

impl Probe {
    pub(crate) fn run(self) -> ProbeResult {
        let result = if Instant::now() >= self.deadline {
            Err(request::CHANGED.into())
        } else {
            self.seal
                .recheck()
                .and_then(|()| request::pending(&self.root, &self.offer))
        };
        ProbeResult {
            offer: self.offer.id,
            pending: result,
        }
    }
}

struct FrameJob {
    source: Source,
    seal: SourceSeal,
    surface: EntityId,
    frame: CapturedFrame,
    model: Arc<glb::Scene>,
    intent: Option<(Offer, Uuid, Instant, RetireOffer)>,
}

struct Ready {
    prepared: Prepared,
    claim: Option<(Claim, Instant)>,
}

impl Ui {
    pub(crate) fn retire(&mut self) {
        self.ticket = None;
        self.note = None;
        self.arm_action = None;
        self.armed = None;
        self.request_note = None;
    }

    fn begin(&mut self, note: &str) -> Arc<()> {
        let ticket = Arc::new(());
        self.ticket = Some(ticket.clone());
        self.running = true;
        self.note = Some(note.into());
        ticket
    }

    fn matches(&self, ticket: &Arc<()>) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, ticket))
    }

    fn finish(&mut self, ticket: &Arc<()>) -> bool {
        self.running = false;
        if self.matches(ticket) {
            self.ticket = None;
            self.note = None;
            true
        } else {
            false
        }
    }
}

impl Studio {
    fn capture_owner(&self) -> Option<Owner> {
        if self.page != Page::Review
            || self.tab != Tab::Review
            || self.archive_ui.open
            || self.entry.is_some()
            || self.import_busy
            || self.chat.busy()
            || !self.in_character_scope()
        {
            return None;
        }
        let project = self.project.as_ref()?;
        if self.catalog_root.as_ref()? != &project.root {
            return None;
        }
        Some(Owner {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: self.catalog.selected()?.id.clone(),
        })
    }

    fn capture_source(&self) -> Option<(Source, Entity<ModelSurface>, Arc<glb::Scene>)> {
        let owner = self.capture_owner()?;
        let slot = self.slot?;
        let revision = self.review_state.get(slot)?.clone();
        Some((
            Source {
                owner,
                slot,
                revision,
            },
            self.surface.clone()?,
            self.glb.clone()?,
        ))
    }

    pub(crate) fn sync_viewport_capture(&mut self, window: &Window, cx: &Context<Self>) {
        if self.capture_owner().is_none() {
            self.viewport_capture.retire();
            return;
        }
        if let Some(armed) = &self.viewport_capture.armed
            && !self.matches_arm(armed, window, cx)
        {
            self.viewport_capture.armed = None;
            self.viewport_capture.request_note = Some(request::CHANGED.into());
        }
    }

    fn matches_arm(&self, armed: &Armed, window: &Window, cx: &Context<Self>) -> bool {
        Instant::now() < armed.deadline
            && armed.offer.still_fresh()
            && self.capture_source().is_some_and(|(source, surface, _)| {
                source == armed.source
                    && surface.entity_id() == armed.surface
                    && surface
                        .read(cx)
                        .capture_frame(window)
                        .is_some_and(|f| f.stamp == armed.stamp)
            })
    }

    pub(crate) fn viewport_request_probe(&self) -> Option<Probe> {
        let armed = self.viewport_capture.armed.as_ref()?;
        Some(Probe {
            offer: armed.offer.clone(),
            root: armed.source.owner.root.clone(),
            seal: armed.seal.clone(),
            deadline: armed.deadline,
        })
    }

    pub(crate) fn apply_viewport_request_probe(
        &mut self,
        result: ProbeResult,
        cx: &mut Context<Self>,
    ) {
        let Some(armed) = self
            .viewport_capture
            .armed
            .as_mut()
            .filter(|a| a.offer.id == result.offer)
        else {
            return;
        };
        match result.pending {
            Ok(pending) if pending != armed.pending => {
                armed.pending = pending;
                cx.notify();
            }
            Ok(_) => (),
            Err(error) if error == request::BUSY => (),
            Err(_) => {
                self.viewport_capture.armed = None;
                self.viewport_capture.request_note = Some(request::CHANGED.into());
                cx.notify();
            }
        }
    }

    fn arm_viewport_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewport_capture.running
            || self.viewport_capture.arm_action.is_some()
            || self.viewport_capture.armed.is_some()
        {
            return;
        }
        let Some((source, surface, model)) = self.capture_source() else {
            return;
        };
        let Some(frame) = surface.read(cx).capture_frame(window) else {
            self.viewport_capture.request_note =
                Some("Wait for a settled Material view before arming.".into());
            cx.notify();
            return;
        };
        let seal = match source.clone().seal() {
            Ok(seal) => seal,
            Err(error) => {
                self.viewport_capture.request_note = Some(error);
                cx.notify();
                return;
            }
        };
        let action = Arc::new(());
        self.viewport_capture.arm_action = Some(action.clone());
        let resize_epoch = action.clone();
        let resize = cx.observe_window_bounds(window, move |s, _, cx| {
            let ui = &mut s.viewport_capture;
            let checking = ui
                .arm_action
                .as_ref()
                .is_some_and(|a| Arc::ptr_eq(a, &resize_epoch));
            let armed = ui
                .armed
                .as_ref()
                .is_some_and(|a| Arc::ptr_eq(&a.epoch, &resize_epoch));
            if checking || armed {
                ui.arm_action = None;
                ui.armed = None;
                ui.request_note = Some(request::CHANGED.into());
                cx.notify();
            }
        });
        self.viewport_capture.request_note = Some("Checking this exact frame…".into());
        let stamp = frame.stamp;
        let surface = surface.entity_id();
        let deadline = Instant::now() + request::TTL;
        let scope = Binding::of(&source);
        let root = source.owner.root.clone();
        let worker_seal = seal.clone();
        let worker = cx.background_executor().clone();
        let cleanup_worker = worker.clone();
        let task = worker.spawn(async move {
            worker_seal.verify(&model)?;
            let offer = request::arm(&root, scope)?;
            let retire = RetireOffer::new(cleanup_worker, root, offer.clone());
            worker_seal.recheck()?;
            Ok::<_, String>((offer, retire))
        });
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let _ = cx.update(|window, app| {
                let _ = entity.update(app, |s, cx| {
                    if !s
                        .viewport_capture
                        .arm_action
                        .as_ref()
                        .is_some_and(|a| Arc::ptr_eq(a, &action))
                    {
                        return;
                    }
                    s.viewport_capture.arm_action = None;
                    match result {
                        Err(error) => s.viewport_capture.request_note = Some(error),
                        Ok((offer, retire)) => {
                            let armed = Armed {
                                epoch: action,
                                _resize: resize,
                                retire,
                                offer,
                                source,
                                seal,
                                surface,
                                stamp,
                                deadline,
                                pending: None,
                            };
                            if s.matches_arm(&armed, window, cx) {
                                s.viewport_capture.armed = Some(armed);
                                s.viewport_capture.request_note = None;
                            } else {
                                s.viewport_capture.request_note = Some(request::CHANGED.into());
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn stop_viewport_request(&mut self, decline: bool, cx: &mut Context<Self>) {
        if self.viewport_capture.arm_action.is_some() || self.viewport_capture.running {
            return;
        }
        let Some(armed) = self.viewport_capture.armed.as_mut() else {
            return;
        };
        let request_id = if decline {
            let Some(id) = armed.pending else {
                return;
            };
            Some(id)
        } else {
            None
        };
        let root = armed.source.owner.root.clone();
        let offer = armed.offer.clone();
        armed.retire.release(); // The explicit action below owns this CAS.
        self.viewport_capture.armed = None;
        let action = Arc::new(());
        self.viewport_capture.arm_action = Some(action.clone());
        self.viewport_capture.request_note = Some("Closing the local request…".into());
        let task = cx
            .background_executor()
            .spawn(async move { request::disarm(&root, &offer, request_id) });
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s
                    .viewport_capture
                    .arm_action
                    .as_ref()
                    .is_some_and(|a| Arc::ptr_eq(a, &action))
                {
                    return;
                }
                s.viewport_capture.arm_action = None;
                s.viewport_capture.request_note = Some(match result {
                    Ok(()) if decline => "Request declined. No PNG was saved.".into(),
                    Ok(()) => "Request offer disarmed.".into(),
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn save_requested_viewport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewport_capture.running || self.viewport_capture.arm_action.is_some() {
            return;
        }
        let Some(armed) = self.viewport_capture.armed.as_ref() else {
            return;
        };
        let Some(id) = armed.pending else {
            return;
        };
        let armed = self.viewport_capture.armed.take().expect("checked above");
        if !self.matches_arm(&armed, window, cx) {
            self.viewport_capture.request_note = Some(request::CHANGED.into());
            cx.notify();
            return;
        }
        let Some((source, surface, model)) = self.capture_source() else {
            return;
        };
        let Some(frame) = surface.read(cx).capture_frame(window) else {
            return;
        };
        self.viewport_capture.request_note = None;
        self.run_frame_capture(
            FrameJob {
                source,
                seal: armed.seal,
                surface: surface.entity_id(),
                frame,
                model,
                intent: Some((armed.offer, id, armed.deadline, armed.retire)),
            },
            window,
            cx,
        );
    }

    fn save_viewport_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewport_capture.running {
            return;
        }
        let Some((source, surface, model)) = self.capture_source() else {
            return;
        };
        let Some(frame) = surface.read(cx).capture_frame(window) else {
            self.viewport_capture.note = Some(WAIT.into());
            cx.notify();
            return;
        };
        let source_seal = match source.clone().seal() {
            Ok(seal) => seal,
            Err(error) => {
                self.viewport_capture.note = Some(error);
                cx.notify();
                return;
            }
        };
        self.run_frame_capture(
            FrameJob {
                source,
                seal: source_seal,
                surface: surface.entity_id(),
                frame,
                model,
                intent: None,
            },
            window,
            cx,
        );
    }

    fn run_frame_capture(&mut self, job: FrameJob, window: &mut Window, cx: &mut Context<Self>) {
        let FrameJob {
            source,
            seal,
            surface: surface_id,
            frame,
            model,
            intent,
        } = job;
        let stamp = frame.stamp;
        let requested = intent.is_some();
        let root = source.owner.root.clone();
        let work_root = root.clone();
        let ticket = self.viewport_capture.begin(if requested {
            "Checking the requested frame…"
        } else {
            "Checking and saving the painted frame…"
        });
        let resize_ticket = ticket.clone();
        let changed = if requested {
            request::CHANGED
        } else {
            VIEW_CHANGED
        };
        let resize = cx.observe_window_bounds(window, move |s, _, cx| {
            if s.viewport_capture.matches(&resize_ticket) {
                s.viewport_capture.ticket = None;
                s.viewport_capture.note = Some(changed.into());
                cx.notify();
            }
        });
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let pixels = frame
                .image
                .as_bytes(0)
                .ok_or("The painted frame is unavailable.")?;
            if let Some((offer, request_id, deadline, mut retire)) = intent {
                if Instant::now() >= deadline {
                    return Err(request::CHANGED.into());
                }
                seal.recheck()?;
                let claim = request::claim(&work_root, &offer, request_id)?;
                retire.release(); // Only the exact claim may acknowledge this offer now.
                let prepared = seal.prepare_reserved(
                    &model,
                    pixels,
                    frame.size(),
                    frame.view(),
                    claim.capture_id,
                )?;
                if Instant::now() >= deadline {
                    return Err(request::CHANGED.into());
                }
                request::reserve(&work_root, &claim, prepared.proof())?;
                Ok::<_, String>(Ready {
                    prepared,
                    claim: Some((claim, deadline)),
                })
            } else {
                let prepared = seal.prepare(&model, pixels, frame.size(), frame.view())?;
                Ok(Ready {
                    prepared,
                    claim: None,
                })
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let _resize = resize;
            let prepared = task.await;
            let _ = cx.update(|window, app| {
                let _ = entity.update(app, |s, cx| {
                    if !s.viewport_capture.finish(&ticket) {
                        cx.notify();
                        return;
                    }
                    let exact_surface = s.capture_source().and_then(|(now, surface, _)| {
                        (now == source && surface.entity_id() == surface_id).then_some(surface)
                    });
                    let result = match exact_surface {
                        None if requested => Err(request::CHANGED.into()),
                        None => Err(viewer_capture::STALE.into()),
                        Some(surface)
                            if !surface
                                .read(cx)
                                .capture_frame(window)
                                .is_some_and(|f| f.stamp == stamp) =>
                        {
                            Err(changed.into())
                        }
                        Some(_) => prepared.and_then(|ready| match ready.claim {
                            Some((claim, deadline)) if Instant::now() < deadline => {
                                request::publish(&root, &claim, ready.prepared, deadline)
                            }
                            Some(_) => Err(request::CHANGED.into()),
                            None => ready.prepared.publish(),
                        }),
                    };
                    s.viewport_capture.note = Some(match result {
                        Ok((width, height)) if requested => {
                            format!("Requested PNG saved: {width} × {height} pixels.")
                        }
                        Ok((width, height)) => {
                            format!("Saved to this character: {width} × {height} pixels.")
                        }
                        Err(error) => error,
                    });
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn open_viewport_capture(&mut self, cx: &mut Context<Self>) {
        if self.viewport_capture.running {
            return;
        }
        let Some(owner) = self.capture_owner() else {
            return;
        };
        let ticket = self
            .viewport_capture
            .begin("Checking the latest saved viewport PNG…");
        let scope = owner.clone();
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { viewer_capture::latest(owner) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if !s.viewport_capture.finish(&ticket) || s.capture_owner().as_ref() != Some(&scope)
                {
                    cx.notify();
                    return;
                }
                s.viewport_capture.note = Some(match result.and_then(|r| r.path_for_dispatch()) {
                    Ok(path) => {
                        cx.open_with_system(&path);
                        "Opened this character’s saved viewport PNG.".into()
                    }
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn viewport_capture_controls(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.capture_owner()?;
        let has_source = self.capture_source().is_some();
        let material = self.look == crate::raster::Look::Material;
        let advise_material = has_source && !material && !self.viewport_capture.running;
        let material_hint = "Switch to Material to save this viewport.";
        let status = match (self.viewport_capture.note.as_deref(), advise_material) {
            (None | Some(WAIT | VIEW_CHANGED), true) => material_hint.into(),
            (Some(note), true) => format!("{note} {material_hint}"),
            (Some(note), false) => note.into(),
            (None, false) => "Saves only the settled Material viewport.".into(),
        };
        let mut controls = div().min_w_0().flex().flex_col().gap_1();
        if !self.viewport_capture.running {
            let mut buttons = div().flex().flex_wrap().gap_1();
            if has_source {
                let save = div()
                    .id(if material {
                        "review-capture-save"
                    } else {
                        "review-capture-save-unavailable"
                    })
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .border_1()
                    .border_color(rgb(if material { LINE } else { 0x303030 }))
                    .text_size(px(12.))
                    .bg(rgb(PANEL))
                    .text_color(rgb(if material { WHITE } else { 0x808080 }))
                    .child("Save viewport PNG");
                // As with other Review buttons, but the window is also part
                // of this gesture: pin its backing viewport across the worker.
                buttons = if material {
                    buttons.child(
                        save.cursor_pointer()
                            .hover(|d| d.bg(rgb(0x272727)))
                            .on_click(
                                cx.listener(|s, _, window, cx| s.save_viewport_capture(window, cx)),
                            ),
                    )
                } else {
                    buttons.child(save)
                };
            }
            controls = controls.child(buttons.child(button(
                "review-capture-open",
                "Open latest saved PNG",
                false,
                cx,
                |s, cx| s.open_viewport_capture(cx),
            )));
        }
        controls = controls.child(
            div()
                .id("review-capture-status")
                .min_w_0()
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .child(status),
        );
        if !self.viewport_capture.running && has_source {
            let mut request_row = div().flex().flex_wrap().gap_1();
            let armed = self.viewport_capture.armed.as_ref();
            if let Some(armed) = armed.filter(|_| material) {
                if armed.pending.is_some() {
                    request_row = request_row
                        .child(request_button(
                            "review-capture-request-save",
                            "Save requested PNG",
                            cx,
                            |s, window, cx| s.save_requested_viewport(window, cx),
                        ))
                        .child(button(
                            "review-capture-request-decline",
                            "Decline",
                            false,
                            cx,
                            |s, cx| s.stop_viewport_request(true, cx),
                        ));
                } else {
                    request_row = request_row.child(button(
                        "review-capture-disarm",
                        "Disarm request",
                        false,
                        cx,
                        |s, cx| s.stop_viewport_request(false, cx),
                    ));
                }
            } else if material && self.viewport_capture.arm_action.is_none() {
                request_row = request_row.child(request_button(
                    "review-capture-arm",
                    "Arm one local request",
                    cx,
                    |s, window, cx| s.arm_viewport_request(window, cx),
                ));
            }
            let request_status = armed
                .filter(|_| material)
                .map(|a| {
                    let scope = &a.offer.scope;
                    let role = scope.slot.as_str();
                    let revision = &scope.revision_sha256[..8];
                    if a.pending.is_some() {
                        format!("{} · {role} · {revision}", scope.character_id)
                    } else {
                        "Armed briefly. Requires your approval.".into()
                    }
                })
                .or_else(|| self.viewport_capture.request_note.clone());
            controls = controls
                .child(request_row)
                .children(request_status.map(|note| {
                    div()
                        .id("review-capture-request-status")
                        .min_w_0()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(note)
                }));
        }
        Some(controls)
    }
}

fn request_button(
    id: &'static str,
    label: &'static str,
    cx: &mut Context<Studio>,
    callback: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_1()
        .border_color(rgb(LINE))
        .text_size(px(12.))
        .bg(rgb(PANEL))
        .text_color(rgb(WHITE))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(0x272727)))
        .child(label)
        .on_click(cx.listener(move |s, _, window, cx| callback(s, window, cx)))
}
