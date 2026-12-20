//! Explicit native scope and confirmation for a single Assembly instance.
use super::*;
use asset_studio_jobs::{
    assembly::{self, delivery::desktop_latest},
    catalog::module_unique::{self, Preview},
};
use gpui::Stateful;
use std::sync::atomic::{AtomicU8, Ordering};
use uuid::Uuid;

const PAGE_SIZE: usize = 6;
const LIVE: u8 = 0;
const CLOSED: u8 = 1;
const ADMITTED: u8 = 2;

#[derive(Clone, PartialEq)]
struct Scope {
    root: PathBuf,
    project: String,
    draft: Draft,
}

struct Action {
    fence: Arc<AtomicU8>,
    caption: (&'static str, &'static str),
}

impl Drop for Action {
    fn drop(&mut self) {
        let _ = self
            .fence
            .compare_exchange(LIVE, CLOSED, Ordering::AcqRel, Ordering::Acquire);
    }
}

pub(super) struct Panel {
    scope: Scope,
    page: usize,
    preview: Option<Arc<Preview>>,
    action: Option<Action>,
    note: Option<String>,
}

impl Studio {
    fn unique_scope(&self) -> Option<Scope> {
        let (project, draft) = (
            self.project.as_ref()?,
            self.asset_studio_ui.selected.as_ref()?,
        );
        (self.assembly_matches(&project.root, &project.info.id, draft)
            && self.asset_studio_ui.archive_panel.is_none())
        .then(|| Scope {
            root: project.root.clone(),
            project: project.info.id.clone(),
            draft: draft.clone(),
        })
    }

    fn unique_can_start(&self, draft: &Draft) -> bool {
        !self.import_busy
            && !self.chat.busy()
            && self.asset_studio_ui.picker.is_none()
            && self
                .asset_studio_ui
                .assembly
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|s| {
                    s.ready
                        && s.id == draft.id
                        && s.stage == Stage::Assembly
                        && s.placement_proposal.is_none()
                })
    }

    fn open_unique_instances(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.unique_scope() else {
            return;
        };
        if self.asset_studio_ui.assembly_unique.is_some()
            || !self.unique_can_start(&scope.draft)
            || module_unique::choices(&scope.draft).is_empty()
        {
            return;
        }
        self.asset_studio_ui.cancel_assembly_open();
        self.asset_studio_ui.module_preview = None;
        self.asset_studio_ui.assembly_unique = Some(Panel {
            scope,
            page: 0,
            preview: None,
            action: None,
            note: None,
        });
        cx.notify();
    }

    fn begin_unique_action(
        &mut self,
        caption: (&'static str, &'static str),
        cx: &mut Context<Self>,
    ) -> Option<(Scope, Arc<AtomicU8>)> {
        let scope = self.unique_scope()?;
        if !self.unique_can_start(&scope.draft) {
            return None;
        }
        let pane = self.asset_studio_ui.assembly_unique.as_mut()?;
        if pane.scope != scope || pane.action.is_some() {
            return None;
        }
        let fence = Arc::new(AtomicU8::new(LIVE));
        pane.action = Some(Action {
            caption,
            fence: fence.clone(),
        });
        pane.note = None;
        cx.notify();
        Some((scope, fence))
    }

    fn unique_action_matches(&self, scope: &Scope, fence: &Arc<AtomicU8>) -> bool {
        self.unique_scope().as_ref() == Some(scope)
            && self
                .asset_studio_ui
                .assembly_unique
                .as_ref()
                .is_some_and(|p| {
                    p.scope == *scope
                        && p.action
                            .as_ref()
                            .is_some_and(|a| Arc::ptr_eq(&a.fence, fence))
                })
    }

    fn pick_unique_instance(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(scope) = self.unique_scope() else {
            return;
        };
        let Some(selection) = module_unique::choices(&scope.draft)
            .into_iter()
            .find(|row| row.instance_id == id)
        else {
            return;
        };
        let Some((scope, fence)) =
            self.begin_unique_action(("Checking the exact original Module and this placement…", "Проверяю исходный модуль и выбранный экземпляр…"), cx)
        else {
            return;
        };
        self.asset_studio_ui
            .assembly_unique
            .as_mut()
            .unwrap()
            .preview = None;
        let read = scope.clone();
        let task = cx.background_executor().spawn(async move {
            module_unique::prepare(&read.root, &read.project, &read.draft, &selection)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if s.unique_action_matches(&scope, &fence) {
                    let pane = s.asset_studio_ui.assembly_unique.as_mut().unwrap();
                    pane.action = None;
                    match result {
                        Ok(prepared) => pane.preview = Some(Arc::new(prepared)),
                        Err(why) => pane.note = Some(why),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_unique_instance(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(prepared) = self
            .asset_studio_ui
            .assembly_unique
            .as_ref()
            .and_then(|p| p.preview.as_ref())
            .filter(|p| p.choice.instance_id == id)
            .cloned()
        else {
            return;
        };
        let Some(scope) = self.unique_scope() else {
            return;
        };
        if !prepared.shows(&scope.root, &scope.project, &scope.draft) {
            return;
        }
        let Some((scope, fence)) = self.begin_unique_action(
            ("Copying the exact originals and checking the new owner…", "Копирую исходные файлы и проверяю новый модуль…"),
            cx,
        ) else {
            return;
        };
        self.import_busy = true;
        self.asset_studio_ui.cancel_assembly_open();
        self.asset_studio_ui.module_preview = None;
        let worker = fence.clone();
        let live = scope.clone();
        let task = cx.background_executor().spawn(async move {
            let answer = module_unique::confirm(&prepared, || {
                worker
                    .compare_exchange(LIVE, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
                    .map(|_| ())
                    .map_err(|_| "Making the instance unique was cancelled before saving.".into())
            });
            let state = answer.as_ref().ok().map(|saved| {
                (
                    assembly::validate_shown(&live.root, &live.project, &saved.draft),
                    desktop_latest(&live.root, &live.project, &saved.draft),
                )
            });
            (answer, state)
        });
        cx.spawn(async move |entity,cx| {
            let (answer,state) = task.await;
            let _ = entity.update(cx, |s,cx| {
                s.import_busy = false;
                if s.unique_scope().as_ref() == Some(&scope) {
                    match answer {
                        Ok(saved) => {
                            s.asset_studio_ui.assembly_unique = None;
                            if let Some(row) = s.asset_studio_ui.rows.iter_mut().find(|row|row.id == saved.draft.id) {
                                *row = saved.draft.clone();
                            }
                            s.asset_studio_ui.selected = Some(saved.draft);
                            let (assembly, delivery) = state.expect("Assembly refreshed after the saved copy");
                            s.asset_studio_ui.assembly = Some(assembly);
                            s.asset_studio_ui.assembly_delivery = Some(delivery);
                            let item_id = saved.item_id.to_string();
                            let short_id = &item_id[item_id.len() - 8..];
                            s.status = Some(match s.language {
                                crate::locale::Language::En => format!("Instance now has its own Module (…{short_id}). Build a new scene or edit it in Geometry."),
                                crate::locale::Language::Ru => format!("У экземпляра теперь свой модуль (…{short_id}). Соберите новую сцену или отредактируйте его в «Геометрии»."),
                            });
                        }
                        Err(why) if s.unique_action_matches(&scope,&fence) => {
                            let pane = s.asset_studio_ui.assembly_unique.as_mut().unwrap();
                            pane.action = None;
                            pane.note = Some(why);
                        }
                        Err(_) => {}
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn studio_unique_instances(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let t = |en, ru| self.language.text(en, ru);
        let section = div().flex().flex_col().gap_2();
        let Some(panel) = &self.asset_studio_ui.assembly_unique else {
            if !self.unique_can_start(draft) || module_unique::choices(draft).is_empty() {
                return section;
            }
            return section.child(div().flex().child(button(
                "studio-assembly-unique",
                t("Make instance unique", "Сделать экземпляр уникальным"),
                false,
                cx,
                |s, cx| s.open_unique_instances(cx),
            )));
        };
        let mut body = div().id("studio-assembly-unique-panel").flex().flex_col().gap_2()
            .child(title(t("Make instance unique", "Сделать экземпляр уникальным")))
            .child(small(t("Give one placed instance its own Module. The other instances and their approved model stay unchanged.", "У выбранного экземпляра будет свой модуль. Остальные экземпляры и их одобренная модель не изменятся.")))
            .children(panel.note.as_ref().map(|note|small(note.clone())))
            .child(div().flex().child(button(
                "studio-assembly-unique-cancel", t("Close", "Закрыть"), false, cx,
                |s,cx| {
                    s.asset_studio_ui.assembly_unique = None;
                    cx.notify();
                }
            )));
        if let Some(action) = &panel.action {
            return section.child(body.child(small(t(action.caption.0, action.caption.1))));
        }
        if let Some(prepared) = &panel.preview {
            body = self.studio_unique_confirmation(body, prepared, cx);
            return section.child(body);
        }
        let rows = module_unique::choices(draft);
        let starts = panel.page * PAGE_SIZE;
        for row in rows.iter().skip(starts).take(PAGE_SIZE) {
            let id = row.instance_id;
            let text_id = id.to_string();
            let short_id = &text_id[text_id.len() - 8..];
            let [x, y, z] = row.position.map(|n| {
                if n.abs() < 10_000.0 && (n == 0.0 || n.abs() >= 0.001) {
                    format!("{n:.3}")
                } else {
                    format!("{n:.2e}")
                }
            });
            let detail = row.evidence.as_deref().map_or_else(
                || row.source_name.clone(),
                |text| {
                    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    format!("{one_line} · {}", row.source_name)
                },
            );
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().flex().child(button(
                        SharedString::from(format!("studio-assembly-unique-instance-{id}")),
                        SharedString::from(format!("XYZ {x}, {y}, {z} · …{short_id}")),
                        false,
                        cx,
                        move |s, cx| s.pick_unique_instance(id, cx),
                    )))
                    .child(small(detail).w_full().truncate()),
            );
        }
        if rows.len() > PAGE_SIZE {
            let count = rows.len().div_ceil(PAGE_SIZE);
            let mut pager = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(small(format!("{} {} / {count}", t("Instance page", "Страница экземпляров"), panel.page + 1)));
            for (id, label, target) in [
                (
                    "studio-assembly-unique-previous",
                    t("Previous", "Назад"),
                    panel.page.checked_sub(1),
                ),
                (
                    "studio-assembly-unique-next",
                    t("Next", "Далее"),
                    (panel.page + 1 < count).then_some(panel.page + 1),
                ),
            ] {
                if let Some(target) = target {
                    let same = panel.scope.clone();
                    pager = pager.child(button(id, label, false, cx, move |s, cx| {
                        if let Some(p) = &mut s.asset_studio_ui.assembly_unique
                            && p.scope == same
                            && p.action.is_none()
                            && p.preview.is_none()
                        {
                            p.page = target;
                            cx.notify();
                        }
                    }));
                }
            }
            body = body.child(pager);
        }
        section.child(body)
    }

    fn studio_unique_confirmation(
        &self,
        body: Stateful<Div>,
        prepared: &Preview,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = |en, ru| self.language.text(en, ru);
        let c = &prepared.choice;
        let id = c.instance_id;
        body.child(small(format!("{}: {id}", t("Exact instance", "Выбранный экземпляр"))))
            .child(small(format!("{}: {} · {}",t("Original module", "Исходный модуль"),c.source_name,c.source_item_id)))
            .child(small(format!("{}: {}",t("New independent Module", "Новый отдельный модуль"), c.copied_name)))
            .child(small(format!("XYZ {:?} · {} {:?} {} · {} {:?}",c.position,t("rotation","поворот"),c.rotation,t("rad","рад"),t("scale","масштаб"),c.scale)))
            .child(small(format!("{}: {}",t("Placement confidence", "Уверенность в размещении"), c.confidence)))
            .children(c.evidence.as_ref().map(|e|small(format!("{}: {e}", t("Placement evidence", "Подтверждение размещения")))))
            .child(small(format!("{}: {}",t("Other placements keeping the original module", "Остальные экземпляры на исходном модуле"),c.other_placements)))
            .child(small(t("Copy the unchanged approved images and model. Their approval is inherited, not reviewed again. Earlier scene and export files are kept. Build and review a new scene separately.", "Одобренные изображения и модель копируются без изменений и повторной проверки. Старые сцены и выгрузки сохранятся. Новую сцену нужно собрать и проверить отдельно.")))
            .child(div().flex().flex_wrap().gap_2()
                .child(button("studio-assembly-unique-confirm", t("Confirm unique copy", "Создать отдельный модуль"), true, cx,
                    move |s,cx|s.save_unique_instance(id,cx)))
                .child(button("studio-assembly-unique-pick-another",t("Choose another", "Выбрать другой"),false,cx,
                    |s,cx| {
                        if let Some(p) = &mut s.asset_studio_ui.assembly_unique && p.action.is_none() {
                            p.preview = None;
                            p.note = None;
                            cx.notify();
                        }
                    })))
    }
}
