use gpui::{Context, Render, Task, Window, div, prelude::*};
use std::time::{Duration, Instant};

mod relief;

pub use relief::{cathedral, wordmark};

pub struct Waves {
    phase: f32,
    tick: Option<Task<()>>,
    frame: relief::WaveCache,
}
impl Waves {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            phase: 0.,
            tick: None,
            frame: Default::default(),
        };
        this.set_moving(true, cx);
        this
    }

    pub fn set_moving(&mut self, moving: bool, cx: &mut Context<Self>) {
        if self.tick.is_some() == moving {
            return;
        }
        // Dropping the task stops both periodic wakeups and repaints while paused.
        self.tick.take();
        if moving {
            let timer = cx.background_executor().clone();
            self.tick = Some(cx.spawn(async move |this, cx| {
                let mut last = Instant::now();
                loop {
                    timer.timer(Duration::from_millis(42)).await;
                    let now = Instant::now();
                    let elapsed = now.duration_since(last).as_secs_f32().min(0.1);
                    last = now;
                    if this
                        .update(cx, |waves, cx| {
                            waves.phase =
                                (waves.phase + elapsed * 0.35) % (2.0 * std::f32::consts::TAU);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }
}

impl Render for Waves {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .overflow_hidden()
            .child(relief::wave_canvas(self.phase, self.frame.clone()))
    }
}
