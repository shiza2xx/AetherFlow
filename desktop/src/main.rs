#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
mod mesh;

use gpui::{
    App, Application, Bounds, Context, Div, FontWeight, PathBuilder, PathPromptOptions,
    SharedString, Window, WindowBounds, WindowOptions, canvas, div, point, prelude::*, px, rgb,
    size,
};
use mesh::{Camera, Mesh};
use std::{borrow::Cow, path::PathBuf, sync::Arc, time::Duration};

const BG: u32 = 0x090909;
const PANEL: u32 = 0x111111;
const LINE: u32 = 0x434343;
const WHITE: u32 = 0xececec;
const MUTED: u32 = 0xa5a5a5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Dashboard,
    Characters,
    Assets,
    References,
    Tasks,
    Unity,
    Settings,
    Review,
}
impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Studio Dashboard",
            Self::Characters => "Characters",
            Self::Assets => "Assets",
            Self::References => "References",
            Self::Tasks => "Tasks",
            Self::Unity => "Unity Activity",
            Self::Settings => "Settings",
            Self::Review => "Model Review",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Review,
    Codex,
    Tools,
}
struct Studio {
    page: Page,
    camera: Camera,
    tab: Tab,
    model: Arc<Mesh>,
    is_demo: bool,
    wire: bool,
    angle: f32,
    phase: usize,
    animate: bool,
    loading: Option<usize>,
    status: Option<String>,
}
impl Studio {
    fn new(
        model: Option<Mesh>,
        status: Option<String>,
        direct: Option<(Page, Tab)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_demo = model.is_none();
        let (page, tab) = direct.unwrap_or((
            if is_demo {
                Page::Dashboard
            } else {
                Page::Review
            },
            Tab::Review,
        ));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            loop {
                executor.timer(Duration::from_millis(100)).await;
                if entity
                    .update(cx, |studio, cx| {
                        let mut redraw = false;
                        if studio.page == Page::Dashboard && studio.animate {
                            studio.phase = studio.phase.wrapping_add(1);
                            redraw = true;
                        }
                        if let Some(frames) = studio.loading {
                            studio.loading = frames.checked_sub(1);
                            redraw = true;
                        }
                        if redraw {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            page,
            camera: Camera::Orbit,
            tab,
            model: Arc::new(model.unwrap_or_else(mesh::demo_arch)),
            is_demo,
            wire: false,
            angle: 0.35,
            phase: 0,
            animate: true,
            loading: if page == Page::Review && tab == Tab::Tools {
                Some(12)
            } else {
                None
            },
            status,
        }
    }
    fn pick(&mut self, cx: &mut Context<Self>) {
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open a local Wavefront OBJ".into()),
        });
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this,cx|{
            let path=match response.await {
                Ok(Ok(Some(paths)))=>paths.into_iter().next(),
                Ok(Ok(None))=>None,
                _=>{
                    let _=this.update(cx,|s,cx|{
                        s.status=Some("File picker unavailable. You can also pass an OBJ path when starting the app.".into());
                        cx.notify();
                    });
                    return;
                }
            };
            let Some(path)=path else{return;};
            let result=worker.spawn(async move{mesh::load_obj(&path)}).await;
            let _=this.update(cx,|s,cx|{
                match result{
                    Ok(model)=>{s.model=Arc::new(model);s.is_demo=false;s.page=Page::Review;s.camera=Camera::Orbit;s.status=None;}
                    Err(e)=>s.status=Some(e),
                }
                cx.notify();
            });
        }).detach();
    }
    fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if page != Page::Review {
            self.loading = None;
        }
        cx.notify();
    }
    fn side(&self, cx: &mut Context<Self>) -> Div {
        let mut out = div()
            .flex()
            .flex_col()
            .w(px(186.))
            .h_full()
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .bg(rgb(BG))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .text_size(px(25.))
                    .font_weight(FontWeight::BOLD)
                    .child("AetherFlow"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .pb_4()
                    .child("DESKTOP / PREVIEW"),
            );
        for (page, icon) in [
            (Page::Dashboard, "[⌂]"),
            (Page::Characters, "[◇]"),
            (Page::Assets, "[□]"),
            (Page::References, "[▤]"),
            (Page::Tasks, "[✓]"),
            (Page::Unity, "[↗]"),
        ] {
            let active = self.page == page || (page == Page::Assets && self.page == Page::Review);
            out = out.child(
                div()
                    .id(page.title())
                    .h(px(37.))
                    .px_2()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .bg(rgb(if active { WHITE } else { BG }))
                    .text_color(rgb(if active { BG } else { WHITE }))
                    .hover(|el| el.bg(rgb(if active { WHITE } else { 0x232323 })))
                    .child(format!(
                        "{icon} {}",
                        if page == Page::Dashboard {
                            "Dashboard"
                        } else {
                            page.title()
                        }
                    ))
                    .on_click(cx.listener(move |s, _, _, cx| s.navigate(page, cx))),
            );
        }
        out.child(div().flex_1())
            .child(button(
                "settings",
                "[⚙] Settings",
                self.page == Page::Settings,
                cx,
                |s, cx| s.navigate(Page::Settings, cx),
            ))
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .mt_3()
                    .pt_2()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .child("■ LOCAL PROTOTYPE"),
            )
    }
    fn dashboard(&self, cx: &mut Context<Self>) -> Div {
        let card = |n: &'static str,
                    sub: &'static str,
                    content: Div,
                    page: Page,
                    cx: &mut Context<Self>| {
            panel()
                .id(n)
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(0x858585)))
                .p_3()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(title(n))
                        .child(div().text_color(rgb(MUTED)).child("···")),
                )
                .child(content)
                .child(small(sub))
                .on_click(cx.listener(move |s, _, _, cx| s.navigate(page, cx)))
        };
        let demo = Arc::new(mesh::demo_arch());
        let banner = panel()
            .w_full()
            .h(px(124.))
            .flex_shrink_0()
            .p_3()
            .relative()
            .child(
                div()
                    .absolute()
                    .right_3()
                    .top_1()
                    .w(px(420.))
                    .overflow_hidden()
                    .text_size(px(9.))
                    .line_height(px(10.))
                    .children(ansi_castle(self.phase).into_iter().map(|line| {
                        div()
                            .whitespace_nowrap()
                            .text_color(rgb(0x7d7d7d))
                            .child(line)
                    })),
            )
            .child(
                div()
                    .text_size(px(30.))
                    .font_weight(FontWeight::BOLD)
                    .child("Studio Dashboard"),
            )
            .child(small("LOCAL WORKSPACE / BUILD 0.1.0"))
            .child(div().mt_2().child(button(
                "dashboard-import",
                "[+] Import OBJ",
                false,
                cx,
                |s, cx| s.pick(cx),
            )));
        let row_1 = div()
            .flex()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(card(
                "Continue",
                "Ruined Gate  /  open 3D review",
                model_card(demo.clone(), 0.55),
                Page::Review,
                cx,
            ))
            .child(card(
                "Characters",
                "A separate production section",
                tile(
                    "[01]  CHARACTER WORKSPACE",
                    &["References", "Geometry", "Rig / materials"],
                ),
                Page::Characters,
                cx,
            ))
            .child(card(
                "Assets",
                "Local models and modular sets",
                model_card(demo, -0.6),
                Page::Assets,
                cx,
            ));
        let row_2 = div()
            .flex()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(card(
                "Tasks",
                "Prototype checklist",
                tile(
                    "[✓]  Native shell",
                    &["[✓]  Scene preview", "[ ]  Workspace migration"],
                ),
                Page::Tasks,
                cx,
            ))
            .child(card(
                "References",
                "Concepts and source views",
                tile(
                    "[▤]  ARCH STUDY",
                    &["Front  /  Side  /  Back", "Modular stonework"],
                ),
                Page::References,
                cx,
            ))
            .child(card(
                "Unity Activity",
                "Reports are not connected in this build",
                tile(
                    "[↗]  UNITY REPORTS",
                    &["No live connection", "Existing reports unchanged"],
                ),
                Page::Unity,
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .child(banner)
            .child(row_1)
            .child(row_2)
    }
    fn section(&self, cx: &mut Context<Self>) -> Div {
        let d = panel()
            .p_5()
            .size_full()
            .gap_3()
            .child(title(self.page.title()));
        match self.page {
            Page::Settings => d
                .child(small(
                    "ANSI animation can be paused. No settings from the old installation are used.",
                ))
                .child(button(
                    "toggle-motion",
                    if self.animate {
                        "ANSI: on"
                    } else {
                        "ANSI: paused"
                    },
                    false,
                    cx,
                    |s, cx| {
                        s.animate = !s.animate;
                        cx.notify();
                    },
                )),
            Page::Assets => d
                .child(small(
                    "The early viewer opens local OBJ geometry. It does not import old projects.",
                ))
                .child(button(
                    "local-model",
                    "[+] Import OBJ",
                    false,
                    cx,
                    |s, cx| s.pick(cx),
                ))
                .child(button(
                    "open-review",
                    "[>] Open 3D review",
                    true,
                    cx,
                    |s, cx| s.navigate(Page::Review, cx),
                )),
            _ => d.child(small(
                "Reserved for migration from AetherFlow 1.x. No workspace data is modified.",
            )),
        }
    }
    fn review(&self, cx: &mut Context<Self>) -> Div {
        let scene = panel()
            .p_3()
            .w_full()
            .gap_2()
            .child(title("Scene"))
            .child(div().text_size(px(12.)).child(if self.is_demo {
                "▾  Ruined Gate"
            } else {
                "▾  Imported mesh"
            }))
            .children(self.is_demo.then(|| small("   Stone / arch / pillars")))
            .child(small(format!("{} triangles", self.model.tris.len())));
        let inner = div()
            .flex()
            .flex_col()
            .w(px(158.))
            .flex_shrink_0()
            .gap_2()
            .child(scene)
            .child(
                panel()
                    .p_3()
                    .gap_2()
                    .child(title("Versions"))
                    .child(small("Not connected")),
            );
        let mut controls = div().flex().flex_wrap().gap_1();
        for camera in [Camera::Front, Camera::Side, Camera::Back, Camera::Orbit] {
            controls = controls.child(button(
                camera.label(),
                camera.label(),
                self.camera == camera,
                cx,
                move |s, cx| {
                    s.camera = camera;
                    cx.notify();
                },
            ));
        }
        controls = controls
            .child(button("orbit-left", "←", false, cx, |s, cx| {
                s.camera = Camera::Orbit;
                s.angle -= 0.26;
                cx.notify();
            }))
            .child(button("orbit-right", "→", false, cx, |s, cx| {
                s.camera = Camera::Orbit;
                s.angle += 0.26;
                cx.notify();
            }))
            .child(button(
                "wire",
                if self.wire { "Wire" } else { "Clay" },
                false,
                cx,
                |s, cx| {
                    s.wire = !s.wire;
                    cx.notify();
                },
            ));
        let viewer = panel()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .p_2()
            .gap_2()
            .child(controls)
            .child(
                div()
                    .id("live-viewport")
                    .flex_1()
                    .min_h_0()
                    .bg(rgb(0x171717))
                    .overflow_hidden()
                    .child(viewport(
                        self.model.clone(),
                        self.camera,
                        self.angle,
                        self.wire,
                        true,
                    )),
            );
        let mut tabs = div().flex().gap_1();
        for (tab, label) in [
            (Tab::Review, "Review"),
            (Tab::Codex, "Codex"),
            (Tab::Tools, "Tools"),
        ] {
            tabs = tabs.child(button(label, label, self.tab == tab, cx, move |s, cx| {
                s.tab = tab;
                s.loading = if tab == Tab::Tools { Some(12) } else { None };
                cx.notify();
            }));
        }
        let dock=panel().w(px(239.)).flex_shrink_0().p_2().gap_3().child(tabs)
            .child(match (self.tab,self.loading) {
                (Tab::Tools,Some(tick))=>div().id("ansi-loading").p_2().pt_6().text_size(px(12.))
                    .child(div().text_color(rgb(0xc3c3c3)).child(ansi_loader(12-tick)))
                    .child(div().mt_3().text_color(rgb(MUTED)).child("Loading preview…")).into_any_element(),
                (Tab::Tools,None)=>div().flex().flex_col().gap_2().p_2().child(title("Tools"))
                    .child(small("Local preview only. MCP is not connected.")).into_any_element(),
                (Tab::Codex,_)=>div().p_2().child(small("Codex integration is not connected in this build.")).into_any_element(),
                _=>div().flex().flex_col().gap_2().p_2().child(title("Read-only review"))
                    .child(small("Use Front, Side and Back for orthographic views. Switch to Wire to inspect triangles.")).into_any_element(),
            });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("Model Review"),
                            )
                            .child(small(self.model.name.clone())),
                    )
                    .child(button(
                        "review-import",
                        "[+] Import OBJ",
                        false,
                        cx,
                        |s, cx| s.pick(cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_1()
                    .min_h_0()
                    .child(inner)
                    .child(viewer)
                    .child(dock),
            )
            .child(
                panel()
                    .h(px(31.))
                    .px_2()
                    .justify_center()
                    .child(small(if self.is_demo {
                        "DEMO GEOMETRY  /  no project loaded"
                    } else {
                        "LOCAL OBJ  /  geometry only, source unmodified"
                    })),
            )
    }
}
impl Render for Studio {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.page {
            Page::Dashboard => self.dashboard(cx),
            Page::Review => self.review(cx),
            _ => self.section(cx),
        };
        div()
            .flex()
            .size_full()
            .font_family("Obel Mono")
            .text_color(rgb(WHITE))
            .bg(rgb(BG))
            .child(self.side(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p_3()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .children(self.status.as_ref().map(|s| {
                        div()
                            .p_2()
                            .border_1()
                            .border_color(rgb(LINE))
                            .child(small(s.clone()))
                    }))
                    .child(div().flex_1().min_h_0().child(content)),
            )
    }
}

fn panel() -> Div {
    div()
        .flex()
        .flex_col()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
}
fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(17.))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}
fn small(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .child(text.into())
}
fn button<K: Into<gpui::ElementId>, L: Into<SharedString>>(
    id: K,
    label: L,
    selected: bool,
    cx: &mut Context<Studio>,
    callback: impl Fn(&mut Studio, &mut Context<Studio>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_1()
        .border_color(rgb(if selected { WHITE } else { LINE }))
        .text_size(px(12.))
        .bg(rgb(if selected { WHITE } else { PANEL }))
        .text_color(rgb(if selected { BG } else { WHITE }))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(if selected { 0xc6c6c6 } else { 0x272727 })))
        .child(label.into())
        .on_click(cx.listener(move |s, _, _, cx| callback(s, cx)))
}
fn tile(caption: &'static str, items: &[&str]) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .p_3()
        .gap_2()
        .flex()
        .flex_col()
        .justify_center()
        .bg(rgb(0x181818))
        .child(title(caption))
        .children(items.iter().map(|s| small((*s).to_string())))
}
fn model_card(model: Arc<Mesh>, angle: f32) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .bg(rgb(0x191919))
        .child(viewport(model, Camera::Orbit, angle, false, false))
}
fn viewport(
    model: Arc<Mesh>,
    camera: Camera,
    angle: f32,
    wire: bool,
    grid: bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w < 10. || h < 10. {
                return;
            }
            let pt = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            if grid {
                for i in -10..=10 {
                    let x = w * 0.5 + i as f32 * w / 8.;
                    let mut p = PathBuilder::stroke(px(1.));
                    p.move_to(pt(w * 0.5 + (x - w * 0.5) * 0.13, h * 0.77));
                    p.line_to(pt(x.clamp(1., w - 1.), h - 1.));
                    if let Ok(p) = p.build() {
                        window.paint_path(p, rgb(0x2a2a2a));
                    }
                }
                for i in 0..6 {
                    let y = h * (0.77 + 0.22 * (i as f32 / 5.).powi(2));
                    let mut p = PathBuilder::stroke(px(1.));
                    p.move_to(pt(1., y));
                    p.line_to(pt(w - 1., y));
                    if let Ok(p) = p.build() {
                        window.paint_path(p, rgb(0x2a2a2a));
                    }
                }
            }
            let scale = w.min(h) * 0.40;
            for face in mesh::project(&model, camera, angle) {
                let mut p = if wire {
                    PathBuilder::stroke(px(0.75))
                } else {
                    PathBuilder::fill()
                };
                let [a, b, c] = face
                    .xy
                    .map(|[x, y]| pt(w * 0.5 + x * scale, h * 0.5 - y * scale));
                p.move_to(a);
                p.line_to(b);
                p.line_to(c);
                p.close();
                if let Ok(p) = p.build() {
                    window.paint_path(p, rgb(if wire { 0x929292 } else { face.tone }));
                }
            }
        },
    )
    .size_full()
}

fn ansi_loader(phase: usize) -> String {
    (0..20)
        .map(|i| match (i + phase * 2) % 20 {
            0..=2 => '█',
            3..=4 => '▓',
            5..=6 => '▒',
            7..=8 => '░',
            _ => '·',
        })
        .collect()
}
fn ansi_castle(phase: usize) -> Vec<String> {
    (0_i32..10)
        .map(|y| {
            (0_i32..70)
                .map(|x| {
                    let shaft = |a, b, roof| {
                        x >= a && x <= b && y >= roof && ((y == roof && x % 3 != 0) || y > roof)
                    };
                    let central = (17..=53).contains(&x) && y >= 4;
                    let towers = shaft(12, 21, 2) || shaft(30, 40, 0) || shaft(50, 59, 2);
                    let vault = matches!(y, 6..=9) && (31 + (9 - y)..=39 - (9 - y)).contains(&x);
                    let windows = (x % 8 == 1 || x % 8 == 2) && (3..=7).contains(&y);
                    let pattern = (x * 13 + y * 37 + ((phase / 2) % 21) as i32) % 21;
                    if (central || towers) && !vault && !windows {
                        match pattern {
                            0..=3 => '▓',
                            4..=9 => '▒',
                            10..=16 => '░',
                            _ => '·',
                        }
                    } else if y == 9 && (5..65).contains(&x) {
                        if pattern > 14 { '+' } else { '·' }
                    } else if pattern == 0 && (8..64).contains(&x) {
                        '.'
                    } else {
                        ' '
                    }
                })
                .collect()
        })
        .collect()
}
fn main() {
    let mut args = std::env::args_os().skip(1);
    let mut page = None;
    let mut path = None;
    while let Some(arg) = args.next() {
        if arg == "--review" {
            page = Some((Page::Review, Tab::Review));
        } else if arg == "--tools" {
            page = Some((Page::Review, Tab::Tools));
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        }
    }
    let (model, status) = match path.as_deref().map(mesh::load_obj) {
        Some(Ok(model)) => (Some(model), None),
        Some(Err(e)) => (None, Some(e)),
        None => (None, None),
    };
    Application::new().run(move |cx: &mut App| {
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ObelMono-VF.ttf"
            )))])
            .expect("register Obel Mono");
        let bounds = Bounds::centered(None, size(px(1400.), px(860.)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("AetherFlow Desktop / Preview".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1040.), px(650.))),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| Studio::new(model, status, page, cx)),
        )
        .expect("open the native AetherFlow window");
        cx.activate(true);
    });
}
