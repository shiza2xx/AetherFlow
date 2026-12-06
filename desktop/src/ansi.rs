use gpui::{Context, Render, Window, div, prelude::*, px, rgb};
use std::time::Duration;

mod relief;

pub use relief::{cathedral, wordmark};

fn dither(x: usize, y: usize) -> f32 {
    const RANK: [[f32; 4]; 4] = [
        [0., 8., 2., 10.],
        [12., 4., 14., 6.],
        [3., 11., 1., 9.],
        [15., 7., 13., 5.],
    ];
    (RANK[y % 4][x % 4] - 7.5) / 15.
}

fn glyph(v: f32) -> char {
    match v {
        ..0.07 => ' ',
        0.07..0.15 => '·',
        0.15..0.23 => '░',
        0.23..0.38 => '▒',
        0.38..0.58 => '▓',
        _ => '█',
    }
}

pub struct Waves {
    phase: f32,
    moving: bool,
}
impl Waves {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                timer.timer(Duration::from_millis(95)).await;
                if this
                    .update(cx, |waves, cx| {
                        if waves.moving {
                            waves.phase = (waves.phase + 0.105) % std::f32::consts::TAU;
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

fn wave_line(row: usize, cols: usize, phase: f32) -> String {
    (0..cols)
        .map(|col| {
            let x = col as f32 / (cols.max(1) as f32);
            let y = row as f32 / 6.;
            let x = std::f32::consts::TAU * x;
            let crest1 = 0.44 + 0.27 * (x * 1.77 - phase).sin() + 0.12 * (x * 0.82 + phase).sin();
            let crest2 = 0.62 + 0.19 * (x * 2.38 + phase).sin();
            let band1 = (1. - ((y - crest1).abs() / 0.37)).max(0.);
            let band2 = (1. - ((y - crest2).abs() / 0.27)).max(0.);
            let depth = (0.45 + 0.55 * y).min(1.);
            let edge = if y < 0.17 { 0.36 } else { 1. };
            let tone = (band1.powf(1.5) * 0.49 + band2.powf(1.4) * 0.20) * depth * edge;
            glyph(tone + dither(col, row) * tone * 0.24)
        })
        .collect()
}

impl Render for Waves {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let w = f32::from(window.viewport_size().width);
        let cols = ((w / 5.15).ceil() as usize).clamp(40, 1000);
        let phase = self.phase;
        div()
            .flex()
            .flex_col()
            .w_full()
            .h(px(54.))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(0x090909))
            .border_t_1()
            .border_color(rgb(0x242424))
            .font_family("Obel Mono")
            .text_size(px(8.5))
            .line_height(px(7.5))
            .children((0..7).map(move |y| {
                let g = 0x40 + (y as u32 * 7);
                div()
                    .whitespace_nowrap()
                    .text_color(rgb(g * 0x010101))
                    .child(wave_line(y, cols, phase))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave_moves() {
        assert_ne!(wave_line(3, 180, 0.), wave_line(3, 180, 1.));
    }
}
