use gpui::{Context, Div, Render, Window, div, prelude::*, px, rgb};
use std::time::Duration;

const LOGO: [[&str; 7]; 10] = [
    [
        "01110", "11011", "11011", "11111", "11011", "11011", "11011",
    ], // A
    [
        "00000", "00000", "01110", "11011", "11110", "11000", "01111",
    ], // e
    [
        "01100", "01100", "11111", "01100", "01100", "01100", "00111",
    ], // t
    [
        "11000", "11000", "11110", "11011", "11011", "11011", "11011",
    ], // h
    [
        "00000", "00000", "01110", "11011", "11110", "11000", "01111",
    ], // e
    [
        "00000", "00000", "11011", "11110", "11000", "11000", "11000",
    ], // r
    [
        "11111", "11000", "11000", "11110", "11000", "11000", "11000",
    ], // F
    [
        "01100", "01100", "01100", "01100", "01100", "01100", "00111",
    ], // l
    [
        "00000", "00000", "01110", "11011", "11011", "11011", "01110",
    ], // o
    [
        "00000", "00000", "11011", "11011", "11111", "11111", "01010",
    ], // w
];

pub fn wordmark() -> Div {
    div()
        .flex()
        .flex_col()
        .font_family("Obel Mono")
        .text_size(px(4.5))
        .line_height(px(4.5))
        .text_color(rgb(0xdcdcdc))
        .mb_1()
        .children(
            wordmark_lines()
                .into_iter()
                .map(|line| div().whitespace_nowrap().child(line)),
        )
}

fn wordmark_lines() -> Vec<String> {
    (0..4)
        .map(|row| {
            let mut line = String::new();
            for letter in LOGO {
                for col in 0..5 {
                    let upper = letter[row * 2].as_bytes()[col] == b'1';
                    let lower = letter
                        .get(row * 2 + 1)
                        .is_some_and(|s| s.as_bytes()[col] == b'1');
                    line.push(match (upper, lower) {
                        (true, true) => '█',
                        (true, false) => '▀',
                        (false, true) => '▄',
                        _ => ' ',
                    });
                }
                line.push(' ');
            }
            line
        })
        .collect()
}

const CATHEDRAL_COLS: usize = 102;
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
fn pointed(x: f32, y: f32, center: f32, apex: f32, spring: f32, span: f32) -> f32 {
    let y = ((y - apex) / (spring - apex)).clamp(0., 1.);
    let edge = span * (1. - (1. - y).powf(1.7));
    (x - center).abs() - edge
}

fn cathedral_value(x: f32, y: f32) -> f32 {
    // Frontal Gothic façade: the tall portal and rosette carry the silhouette.
    let center = 63.;
    let dx = (x - center).abs();
    let mut v: f32 = 0.;
    let arch = pointed(x, y, center, 0.2, 12.0, 12.);
    if y >= 0.2 && arch.abs() < 0.45 {
        v = v.max(0.65);
    }
    if y >= 1.2 && pointed(x, y, center, 1.3, 12.9, 10.4).abs() < 0.48 {
        v = v.max(0.53);
    }
    if y >= 2.8 && pointed(x, y, center, 2.7, 13.3, 8.7).abs() < 0.45 {
        v = v.max(0.45);
    }
    if y >= 1.0 && arch > 0.15 && arch < 2.8 {
        v = v.max(0.13 + 0.08 * ((y * 2.7).sin() + 1.));
    }
    if dx <= 16. && dx >= 12.4 && y > 3.9 {
        let stone =
            ((x.floor() as i32 * 7 + (y * 0.85).floor() as i32 * 11).rem_euclid(19) as f32) / 19.;
        let bays = (dx * 2.).fract();
        v = v.max(0.12 + stone * 0.17 + if bays < 0.24 { 0.12 } else { 0. });
        if y > 11.8 && (dx - 13.25).abs() < 0.48 {
            v = v.max(0.58);
        }
    }
    for (column, peak, width) in [
        (31., 10., 4.7),
        (40., 7.2, 5.1),
        (47., 3.4, 2.4),
        (79., 2.8, 2.1),
        (84., 5.7, 2.7),
        (90., 9., 3.2),
    ] {
        let local = (x - column).abs();
        let top = peak + local * 1.65;
        if local < width && y >= top {
            let stripe = (local * 1.65).fract();
            let lit = if (y - top) < 0.57 {
                0.44
            } else if stripe < 0.24 {
                0.39
            } else {
                0.19
            };
            v = v.max(lit);
            let cut = pointed(x, y, column, peak + 4.4, peak + 7.0, width * 0.49);
            if y >= peak + 4.4 && cut < 0.0 {
                v *= 0.26;
            }
            if local > width - 0.42 {
                v = v.max(0.37);
            }
        }
    }
    // Rose window with petal tracery and narrow lancets under it.
    if dx < 5.4 {
        let dy = y - 8.5;
        let r = (dx * dx + dy * dy).sqrt();
        let theta = dy.atan2(x - center);
        if (r - 3.38).abs() < 0.49 || (r - 2.60).abs() < 0.38 {
            v = v.max(0.58);
        }
        if r < 2.75 && ((theta * 6.).sin().abs() < 0.21 || r < 0.75) {
            v = v.max(0.58);
        }
    }
    for c in [58.8, 63., 67.2] {
        let lancet = pointed(x, y, c, 12.8, 16.3, 1.45);
        if y >= 12.8 && lancet.abs() < 0.48 {
            v = v.max(0.54);
        }
    }
    if y > 20.7 && y < 22.6 && x > 27. && x < 94. {
        v = v.max(if (y - 21.4).abs() < 0.32 { 0.53 } else { 0.14 });
    }
    // Airy dotted spill, not a second block-shaped tower.
    let spread = (((x - 64.) / 44.).powi(2) + ((y - 14.) / 14.).powi(2)).sqrt();
    if v < 0.05 && spread < 1. && ((x as usize * 7 + y as usize * 17) % 19) < 3 {
        v = (1. - spread) * 0.20 + 0.025;
    }
    v
}

fn cathedral_lines() -> Vec<String> {
    (0..16)
        .map(|row| {
            (0..CATHEDRAL_COLS)
                .map(|col| {
                    let x = col as f32;
                    let y = row as f32 * 1.44;
                    let v = (cathedral_value(x - 0.26, y)
                        + cathedral_value(x + 0.26, y)
                        + cathedral_value(x, y + 0.42))
                        / 3.;
                    let fade = ((CATHEDRAL_COLS as f32 - x) / 12.).clamp(0., 1.);
                    glyph((v + dither(col, row) * v * 0.15) * fade)
                })
                .collect()
        })
        .collect()
}

pub fn cathedral() -> Div {
    div()
        .absolute()
        .right_3()
        .top_2()
        .w(px(525.))
        .overflow_hidden()
        .font_family("Obel Mono")
        .text_size(px(8.5))
        .line_height(px(7.5))
        .text_color(rgb(0x9b9b9b))
        .children(
            cathedral_lines()
                .into_iter()
                .map(|line| div().whitespace_nowrap().child(line)),
        )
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
    fn wordmark_uses_fixed_cells() {
        let rows = wordmark_lines();
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.chars().count() == 60));
    }
    #[test]
    fn wave_moves_and_cathedral_stays_in_a_grid() {
        assert_ne!(wave_line(3, 180, 0.), wave_line(3, 180, 1.));
        assert!(
            cathedral_lines()
                .iter()
                .all(|r| r.chars().count() == CATHEDRAL_COLS)
        );
    }
}
