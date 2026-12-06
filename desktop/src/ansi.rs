use gpui::{Context, Render, Window, div, prelude::*, px, rgb};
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
            .w_full()
            .h(px(54.))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(0x090909))
            .border_t_1()
            .border_color(rgb(0x242424))
            .child(relief::wave_canvas(self.phase))
    }
}
