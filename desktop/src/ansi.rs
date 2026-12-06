use gpui::{Context, Render, Window, div, prelude::*};
use std::time::Duration;

mod relief;

pub use relief::{cathedral, wordmark};

pub struct Waves {
    phase: f32,
    moving: bool,
}
impl Waves {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                timer.timer(Duration::from_millis(85)).await;
                if this
                    .update(cx, |waves, cx| {
                        if waves.moving {
                            waves.phase = (waves.phase + 0.089) % std::f32::consts::TAU;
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
            phase: 0.,
            moving: true,
        }
    }
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.moving = !self.moving;
        cx.notify();
    }
}

impl Render for Waves {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .overflow_hidden()
            .child(relief::wave_canvas(self.phase))
    }
}
