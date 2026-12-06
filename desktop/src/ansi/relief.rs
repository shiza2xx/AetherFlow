use gpui::{
    Bounds, Div, Pixels, Window, canvas, div, fill, point, prelude::*, px, relative, rgb, size,
};
use std::sync::OnceLock;
use ttf_parser::{Face, OutlineBuilder, Tag};

const CELL_W: usize = 5;
const CELL_H: usize = 7;

#[derive(Clone, Copy, Debug)]
struct Stroke {
    x1: u16,
    x2: u16,
    y: u16,
    ink: u8,
}

struct Field {
    width: usize,
    height: usize,
    strokes: Vec<Stroke>,
}
impl Field {
    fn from_ink(width: usize, height: usize, ink: &[u8]) -> Self {
        assert_eq!(ink.len(), width * height);
        assert!(width <= u16::MAX as usize && height <= u16::MAX as usize);
        let mut strokes = Vec::new();
        for (y, row) in ink.chunks_exact(width).enumerate() {
            let mut start = 0;
            while start < width {
                let v = row[start];
                let mut end = start + 1;
                while end < width && row[end] == v {
                    end += 1;
                }
                if v != 0 {
                    strokes.push(Stroke {
                        x1: start as u16,
                        x2: end as u16,
                        y: y as u16,
                        ink: v,
                    });
                }
                start = end;
            }
        }
        Self {
            width,
            height,
            strokes,
        }
    }
}
fn hex(s: &str) -> u8 {
    u8::from_str_radix(s, 16).expect("hex character fixture")
}
fn lines(s: &str) -> impl Iterator<Item = &str> {
    s.lines().filter(|l| !l.is_empty() && !l.starts_with('#'))
}
fn glyph_atlas() -> Vec<[u8; CELL_H]> {
    let mut atlas = vec![[0; CELL_H]];
    for line in lines(include_str!("../../assets/cathedral.glyphs")) {
        let s = line
            .split_ascii_whitespace()
            .next()
            .expect("glyph stroke row");
        assert_eq!(s.len(), CELL_H * 2);
        let mask = std::array::from_fn(|i| hex(&s[2 * i..2 * i + 2]));
        assert!(mask.iter().all(|v| *v < (1 << CELL_W)));
        atlas.push(mask);
    }
    atlas
}

fn cathedral_fields() -> Vec<Field> {
    let atlas = glyph_atlas();
    let mut scene = lines(include_str!("../../assets/cathedral.ansi-grid"));
    let mut fields = Vec::new();
    while let Some(header) = scene.next() {
        let (cols, rows) = header
            .strip_prefix('@')
            .and_then(|s| s.split_once('x'))
            .expect("grid size header");
        let (cols, rows) = (
            cols.parse::<usize>().unwrap(),
            rows.parse::<usize>().unwrap(),
        );
        assert!((1..=250).contains(&cols) && (1..=50).contains(&rows));
        let width = cols * CELL_W;
        let height = rows * CELL_H;
        let mut ink = vec![0; width * height];
        for row in 0..rows {
            let data = scene.next().expect("glyph row");
            assert_eq!(data.len(), cols * 10);
            for col in 0..cols {
                for pass in 0..2 {
                    let i = col * 10 + pass * 5;
                    let glyph = usize::from_str_radix(&data[i..i + 3], 16).expect("glyph index");
                    let grade = hex(&data[i + 3..i + 5]);
                    assert!(glyph < atlas.len() && grade <= 29);
                    if glyph == 0 {
                        assert_eq!(grade, 0);
                        continue;
                    }
                    assert!(pass == 1 || grade > 0);
                    let shade = if grade == 0 {
                        0
                    } else {
                        (17 + 8 * grade as u16).min(248) as u8
                    };
                    for (gy, &mask) in atlas[glyph].iter().enumerate() {
                        for gx in 0..CELL_W {
                            if mask & (1 << (CELL_W - gx - 1)) != 0 {
                                ink[(row * CELL_H + gy) * width + col * CELL_W + gx] = shade;
                            }
                        }
                    }
                }
            }
        }
        fields.push(Field::from_ink(width, height, &ink));
    }
    assert!(
        fields
            .windows(2)
            .all(|p| p[0].width < p[1].width && p[0].height < p[1].height)
    );
    fields
}

fn scene_field(fields: &[Field], width: f32, height: f32) -> &Field {
    fields
        .iter()
        .rev()
        .find(|f| f.width as f32 <= width && f.height as f32 <= height)
        .unwrap_or(&fields[0])
}

fn paint_field(field: &Field, bounds: Bounds<Pixels>, window: &mut Window, right: bool, fit: bool) {
    let dpi = window.scale_factor().max(0.5);
    let origin_x = (f32::from(bounds.origin.x) * dpi).round();
    let origin_y = (f32::from(bounds.origin.y) * dpi).round();
    let width = (f32::from(bounds.size.width) * dpi).floor();
    let height = (f32::from(bounds.size.height) * dpi).floor();
    if width < 1. || height < 1. {
        return;
    }
    let scale = (width / field.width as f32).min(height / field.height as f32);
    let ratio = if fit || scale < 1. { scale } else { 1. };
    let x_offset = if right {
        (width - ratio * field.width as f32).round()
    } else {
        0.
    };
    let y_offset = ((height - ratio * field.height as f32) / 2.).floor();
    let x = |n: u16| (origin_x + x_offset + (n as f32 * ratio).round()) / dpi;
    let y = |n: u16| (origin_y + y_offset + (n as f32 * ratio).round()) / dpi;
    for stroke in &field.strokes {
        let (x1, x2, y1, y2) = (x(stroke.x1), x(stroke.x2), y(stroke.y), y(stroke.y + 1));
        if x1 >= x2 || y1 >= y2 {
            continue;
        }
        let gray = stroke.ink as u32 * 0x010101;
        window.paint_quad(fill(
            Bounds::new(point(px(x1), px(y1)), size(px(x2 - x1), px(y2 - y1))),
            rgb(gray),
        ));
    }
}

fn pixel_canvas(fields: &'static [Field], right: bool) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let dpi = window.scale_factor().max(0.5);
            let width = (f32::from(bounds.size.width) * dpi).floor();
            let height = (f32::from(bounds.size.height) * dpi).floor();
            paint_field(
                scene_field(fields, width, height),
                bounds,
                window,
                right,
                !right,
            );
        },
    )
    .size_full()
}

static ARCH: OnceLock<Vec<Field>> = OnceLock::new();
pub fn cathedral() -> Div {
    div()
        .absolute()
        .right_3()
        .top_0()
        .h_full()
        .w(relative(0.72))
        .overflow_hidden()
        .child(pixel_canvas(ARCH.get_or_init(cathedral_fields), true))
}

#[derive(Default)]
struct Outline {
    paths: Vec<Vec<[f32; 2]>>,
    path: Vec<[f32; 2]>,
    offset: f32,
}
impl Outline {
    fn finish(&mut self) {
        if self.path.len() >= 3 {
            self.paths.push(std::mem::take(&mut self.path));
        } else {
            self.path.clear();
        }
    }
    fn ink(&self, x: f32, y: f32) -> bool {
        let mut inside = false;
        for poly in &self.paths {
            let mut last = *poly.last().expect("nonempty outline");
            for &next in poly {
                if (last[1] > y) != (next[1] > y)
                    && x < (next[0] - last[0]) * (y - last[1]) / (next[1] - last[1]) + last[0]
                {
                    inside = !inside;
                }
                last = next;
            }
        }
        inside
    }
}
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish();
        self.path.push([x + self.offset, y]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.push([x + self.offset, y]);
    }
    fn quad_to(&mut self, x: f32, y: f32, end_x: f32, end_y: f32) {
        let Some(&[ax, ay]) = self.path.last() else {
            return;
        };
        for i in 1..=7 {
            let t = i as f32 / 7.;
            let u = 1. - t;
            self.path.push([
                u * u * ax + 2. * u * t * (x + self.offset) + t * t * (end_x + self.offset),
                u * u * ay + 2. * u * t * y + t * t * end_y,
            ]);
        }
    }
    fn curve_to(&mut self, x: f32, y: f32, cx: f32, cy: f32, end_x: f32, end_y: f32) {
        let Some(&[ax, ay]) = self.path.last() else {
            return;
        };
        for i in 1..=9 {
            let t = i as f32 / 9.;
            let u = 1. - t;
            self.path.push([
                u.powi(3) * ax
                    + 3. * u * u * t * (x + self.offset)
                    + 3. * u * t * t * (cx + self.offset)
                    + t.powi(3) * (end_x + self.offset),
                u.powi(3) * ay + 3. * u * u * t * y + 3. * u * t * t * cy + t.powi(3) * end_y,
            ]);
        }
    }
    fn close(&mut self) {
        self.finish();
    }
}
const SIGN_W: usize = 162;
const SIGN_H: usize = 42;
const MICRO_W: usize = 3;
const MICRO_H: usize = 6;

struct MicroGlyph(Vec<usize>);
fn fit_microglyph(
    sample: &[f32; MICRO_W * MICRO_H],
    atlas: &[MicroGlyph],
) -> [u8; MICRO_W * MICRO_H] {
    const STEP: f32 = 8.;
    let mut ink = [0; MICRO_W * MICRO_H];
    let mut best = None;
    let mut gain = 0.0;
    for g in atlas {
        let n = g.0.len() as f32;
        let dot = g.0.iter().map(|&i| sample[i]).sum::<f32>();
        let tone = ((dot / n / STEP).round().clamp(0., 30.)) * STEP;
        let score = 2. * tone * dot - tone * tone * n - 28. * n;
        if score > gain {
            gain = score;
            best = Some((g, tone as u8));
        }
    }
    let Some((g, a)) = best else {
        return ink;
    };
    for &i in &g.0 {
        ink[i] = a;
    }
    let mut accent = None;
    let mut delta = 95.;
    for g in atlas {
        let n = g.0.len() as f32;
        let mut sum = 0.;
        let mut current_error = 0.;
        let mut squares = 0.;
        for &i in &g.0 {
            sum += sample[i];
            squares += sample[i] * sample[i];
            current_error += (sample[i] - f32::from(ink[i])).powi(2);
        }
        let tone = ((sum / n / STEP).round().clamp(0., 30.)) * STEP;
        let score = current_error - (squares - 2. * tone * sum + tone * tone * n) - 21. * n;
        if score > delta {
            delta = score;
            accent = Some((g, tone as u8));
        }
    }
    if let Some((g, a)) = accent {
        for &i in &g.0 {
            ink[i] = a;
        }
    }
    ink
}

fn wordmark_field() -> Field {
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/ObelMono-VF.ttf"));
    let mut font = Face::parse(bytes, 0).expect("bundled Obel Mono");
    font.set_variation(Tag::from_bytes(b"wght"), 760.);
    let mut outlines = Outline::default();
    let mut xmax = 0.0_f32;
    let mut ymin = 0.0_f32;
    let mut ymax = 0.0_f32;
    for ch in "AetherFlow".chars() {
        let id = font.glyph_index(ch).expect("ASCII glyph in Obel Mono");
        if let Some(b) = font.outline_glyph(id, &mut outlines) {
            xmax = xmax.max(f32::from(b.x_max) + outlines.offset);
            ymin = ymin.min(f32::from(b.y_min));
            ymax = ymax.max(f32::from(b.y_max));
        }
        outlines.finish();
        outlines.offset += f32::from(font.glyph_hor_advance(id).unwrap_or(font.units_per_em()));
    }
    let sx = xmax / (SIGN_W as f32 - 5.);
    let sy = (ymax - ymin) / (SIGN_H as f32 - 10.);
    let original = |x: f32, y: f32| outlines.ink((x - 1.) * sx, ymax - (y - 3.) * sy);
    // Evaluate the outline once in physical units; render only snapped ink
    // strokes. No tiny-font interpolation or fractional shadows in the GPU.
    let mut target = vec![0.; SIGN_W * SIGN_H];
    for y in 0..SIGN_H {
        for x in 0..SIGN_W {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let edge = !original(fx - 1., fy - 1.);
            let right_edge = !original(fx + 1.1, fy + 1.4);
            let luminance = if original(fx, fy) {
                203. - (fy / SIGN_H as f32) * 62. + if edge { 48. } else { 0. }
                    - if right_edge { 22. } else { 0. }
            } else if original(fx - 1.6, fy - 1.6) {
                66.
            } else if original(fx - 2.8, fy - 2.8) {
                34.
            } else {
                0.
            };
            target[y * SIGN_W + x] = luminance;
        }
    }
    let model: Vec<MicroGlyph> = glyph_atlas()
        .into_iter()
        .filter_map(|mask| {
            let points: Vec<_> = (0..MICRO_W * MICRO_H)
                .filter(|i| {
                    let x = (i % MICRO_W) * CELL_W / MICRO_W;
                    let y = (i / MICRO_W) * CELL_H / MICRO_H;
                    mask[y] & (1 << (CELL_W - x - 1)) != 0
                })
                .collect();
            (!points.is_empty()).then_some(MicroGlyph(points))
        })
        .collect();
    let mut ink = vec![0; SIGN_W * SIGN_H];
    for cy in 0..SIGN_H / MICRO_H {
        for cx in 0..SIGN_W / MICRO_W {
            let offset =
                |i: usize| (cy * MICRO_H + i / MICRO_W) * SIGN_W + cx * MICRO_W + i % MICRO_W;
            let sample = std::array::from_fn(|i| target[offset(i)]);
            let tile = fit_microglyph(&sample, &model);
            for (i, tone) in tile.into_iter().enumerate() {
                ink[offset(i)] = tone;
            }
        }
    }
    Field::from_ink(SIGN_W, SIGN_H, &ink)
}

static SIGN: OnceLock<Field> = OnceLock::new();
pub fn wordmark() -> Div {
    div()
        .w(px(SIGN_W as f32))
        .h(px(SIGN_H as f32))
        .flex_shrink_0()
        .mb_1()
        .child(pixel_canvas(
            std::slice::from_ref(SIGN.get_or_init(wordmark_field)),
            false,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cathedral_is_a_valid_dense_character_scene() {
        let fields = cathedral_fields();
        assert_eq!(
            fields
                .iter()
                .map(|f| (f.width, f.height))
                .collect::<Vec<_>>(),
            [(555, 119), (690, 147), (850, 182), (1005, 217)]
        );
        assert_eq!(scene_field(&fields, 800., 153.).width, 690);
        assert_eq!(scene_field(&fields, 1100., 196.).width, 850);
        for f in &fields {
            assert!(f.strokes.len() > 3200);
            let mut tones: Vec<_> = f.strokes.iter().map(|r| r.ink).collect();
            tones.sort_unstable();
            tones.dedup();
            assert!(tones.len() >= 20);
            assert!(f.strokes.iter().all(|s| s.x1 < s.x2
                && usize::from(s.x2) <= f.width
                && usize::from(s.y) < f.height));
        }
    }
    #[test]
    fn original_font_wordmark_produces_light_and_shadow() {
        let f = wordmark_field();
        assert_eq!((f.width, f.height), (162, 42));
        assert!(f.strokes.iter().any(|r| r.ink > 190));
        assert!(f.strokes.iter().any(|r| r.ink < 90));
    }
}

const WAVE_GLYPHS: [[u8; CELL_H]; 8] = [
    [
        0b00000, 0b00000, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000,
    ], // dot
    [
        0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
    ], // colon
    [
        0b00000, 0b00100, 0b00100, 0b01110, 0b00100, 0b00000, 0b00000,
    ], // plus
    [
        0b00010, 0b00010, 0b00010, 0b00100, 0b00100, 0b01000, 0b00000,
    ], // slash
    [
        0b00000, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110, 0b00000,
    ], // bracket
    [
        0b00000, 0b01010, 0b01010, 0b01010, 0b01010, 0b00100, 0b00000,
    ], // vee
    [
        0b01010, 0b01010, 0b01110, 0b01010, 0b01010, 0b01010, 0b00000,
    ], // h
    [
        0b00100, 0b01010, 0b01010, 0b01010, 0b01010, 0b00100, 0b00000,
    ], // o
];
const WAVE_EDGE: [[u8; CELL_H]; 3] = [
    [0, 0b00100, 0b00100, 0, 0, 0, 0],
    [0, 0b01000, 0b01000, 0b01000, 0, 0, 0],
    [0, 0, 0b00010, 0b00010, 0b00010, 0, 0],
];

fn wave_pixels(width: usize, height: usize, phase: f32) -> Field {
    let width = width.clamp(1, 7680);
    let height = height.clamp(1, 520);
    let mut ink = vec![0u8; width * height];
    for col in 0..width.div_ceil(CELL_W) {
        let x = (col * CELL_W) as f32 / width as f32;
        let t = x * std::f32::consts::TAU;
        let high = 0.59 + 0.18 * (t * 1.46 - phase).sin() + 0.12 * (t * 0.72 + phase).sin();
        let low = 0.79 + 0.15 * (t * 1.82 + phase + 0.4).sin();
        for row in 0..height.div_ceil(CELL_H) {
            let mut k =
                (col as u32).wrapping_mul(0x9E3779B9) ^ (row as u32).wrapping_mul(0x85EBCA6B);
            k = (k ^ (k >> 16)).wrapping_mul(0x7FEB352D);
            k ^= k >> 15;
            if height > 120 && (k >> 24) % 4 == 0 {
                continue;
            }
            let glyph = &WAVE_GLYPHS[(k % 8) as usize];
            let accent = &WAVE_EDGE[((k >> 8) % 3) as usize];
            for gy in 0..CELL_H {
                let py = row * CELL_H + gy;
                if py >= height {
                    break;
                }
                let y = (py as f32 + 0.5) / height as f32;
                let upper = ((1. - (y - high).abs() / 0.26).max(0.)).powf(1.7);
                let lower = ((1. - (y - low).abs() / 0.23).max(0.)).powf(1.6);
                let crest = ((1. - ((y - high + 0.06).abs() / 0.098)).max(0.)).powf(1.2);
                let light = (0.62 + 0.38 * (t * 0.9 - phase).cos().abs()).clamp(0., 1.);
                let haze = ((y - 0.19) / 0.74).clamp(0., 1.).powf(1.05);
                let body = (upper * 102. + lower * 69.) * light * haze;
                let edge = (body + crest * 68. * light * haze).min(157.);
                let shade = |v: f32| -> u8 {
                    if v < 9. {
                        0
                    } else {
                        (10. + (v / 7.).round() * 7.) as u8
                    }
                };
                let base = shade(body);
                let edge = shade(edge);
                for gx in 0..CELL_W {
                    let px = col * CELL_W + gx;
                    if px >= width {
                        break;
                    }
                    let b = 1 << (CELL_W - gx - 1);
                    ink[py * width + px] = if accent[gy] & b != 0 && crest > 0.10 {
                        edge
                    } else if glyph[gy] & b != 0 {
                        base
                    } else {
                        0
                    };
                }
            }
        }
    }
    Field::from_ink(width, height, &ink)
}

pub fn wave_canvas(phase: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width).floor().min(2560.) as usize;
            let h = f32::from(bounds.size.height).floor() as usize;
            if w == 0 || h == 0 {
                return;
            }
            let field = wave_pixels(w, h, phase);
            paint_field(&field, bounds, window, false, true);
        },
    )
    .size_full()
}

#[cfg(test)]
mod gradient_checks {
    use super::*;
    #[test]
    fn wave_moves_and_uses_subtle_two_tone_ink() {
        let a = wave_pixels(1100, 285, 0.);
        let b = wave_pixels(1100, 285, 1.3);
        assert!(a.strokes.len() > 1000);
        assert_ne!(
            a.strokes
                .iter()
                .map(|r| (r.x1, r.y, r.ink))
                .collect::<Vec<_>>(),
            b.strokes
                .iter()
                .map(|r| (r.x1, r.y, r.ink))
                .collect::<Vec<_>>()
        );
        assert!(a.strokes.iter().all(|r| r.ink <= 171));
        assert!(a.strokes.iter().any(|r| r.ink >= 100));
        assert!(a.strokes.iter().all(|r| r.y >= 45));
    }
}
