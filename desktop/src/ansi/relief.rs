use gpui::{Div, HighlightStyle, SharedString, StyledText, div, prelude::*, px, rgb};
use std::{ops::Range, sync::OnceLock};
use ttf_parser::{Face, OutlineBuilder, Tag};

const ARCH_W: usize = 180;
const ARCH_H: usize = 32;
const SIGN_W: usize = 86;
const SIGN_H: usize = 15;

#[derive(Clone)]
struct Row {
    text: SharedString,
    shades: Vec<(Range<usize>, HighlightStyle)>,
}
impl Row {
    fn new() -> Self {
        Self {
            text: SharedString::default(),
            shades: vec![],
        }
    }
}

fn character(luma: f32, x: usize, y: usize, grain: f32) -> (char, u8) {
    // Separate ink coverage from foreground intensity. Using only half-blocks
    // produces the old flat CLI silhouette even on a finer grid.
    let noise = super::dither(x, y) * grain;
    let v = (luma + noise).clamp(0., 1.);
    let ch = match v {
        ..0.034 => ' ',
        0.034..0.073 => {
            if (x + y) % 3 == 0 {
                '.'
            } else {
                '·'
            }
        }
        0.073..0.119 => {
            if (x + 2 * y) % 3 == 0 {
                ':'
            } else {
                '.'
            }
        }
        0.119..0.19 => {
            if (x + y) % 4 == 0 {
                '+'
            } else {
                '░'
            }
        }
        0.19..0.30 => {
            if (x + 2 * y) % 6 == 0 {
                '│'
            } else {
                '▒'
            }
        }
        0.30..0.48 => '▓',
        _ => '█',
    };
    (ch, ((v * 11.).round() as u8).min(11))
}

fn raster(width: usize, height: usize, grain: f32, sample: impl Fn(f32, f32) -> f32) -> Vec<Row> {
    (0..height)
        .map(|y| {
            let mut row = Row::new();
            let mut line = String::new();
            let mut run: Option<(usize, u8)> = None;
            let add_run = |row: &mut Row, range: Range<usize>, tier: u8| {
                let gray = 56 + 17 * tier as u32;
                row.shades.push((
                    range,
                    HighlightStyle {
                        color: Some(rgb(gray * 0x010101).into()),
                        ..Default::default()
                    },
                ));
            };
            for x in 0..width {
                // Ordered subpixel sampling stops the thin ribs and the font
                // outlines from disappearing just because they cross cell edges.
                let v = [(0.23, 0.22), (0.76, 0.28), (0.27, 0.72), (0.72, 0.77)]
                    .into_iter()
                    .map(|(dx, dy)| sample(x as f32 + dx, y as f32 + dy))
                    .sum::<f32>()
                    * 0.25;
                let (ch, tier) = character(v, x, y, grain * v.sqrt());
                let i = line.len();
                match run {
                    Some((start, old)) if old != tier => {
                        add_run(&mut row, start..i, old);
                        run = Some((i, tier));
                    }
                    None => run = Some((i, tier)),
                    _ => {}
                }
                line.push(ch);
            }
            if let Some((start, tier)) = run {
                add_run(&mut row, start..line.len(), tier);
            }
            row.text = line.into();
            row
        })
        .collect()
}

fn rows_element(rows: &'static [Row], font: f32, line: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .font_family("Obel Mono")
        .text_size(px(font))
        .line_height(px(line))
        .children(rows.iter().enumerate().map(|(i, row)| {
            div()
                .id(i)
                .whitespace_nowrap()
                .child(StyledText::new(row.text.clone()).with_highlights(row.shades.clone()))
        }))
}

#[derive(Clone, Copy)]
struct Surface {
    z: f32,
    stone: f32,
    thickness: f32,
}

fn bounds(x: f32, y: f32, l: f32, t: f32, r: f32, b: f32) -> bool {
    x >= l && x <= r && y >= t && y <= b
}
fn portal(x: f32, y: f32, c: f32, a: f32, s: f32, w: f32) -> f32 {
    if y < a {
        return (x - c).abs() + 1.3 * (a - y);
    }
    (x - c).abs() - w * (1. - (1. - ((y - a) / (s - a)).clamp(0., 1.)).powf(1.65))
}
fn facade(x: f32, y: f32) -> Option<Surface> {
    let mut surface: Option<Surface> = None;
    let mut face = |z: f32, stone: f32, thickness: f32| {
        if surface.is_none_or(|f| z > f.z) {
            surface = Some(Surface {
                z,
                stone,
                thickness,
            });
        }
    };
    let c = 111.;
    let dx = (x - c).abs();

    // Ruined nave in the distance; the opening stays empty rather than
    // painting a brighter rectangle behind the recessed main window.
    let west = portal(x, y, 74., 20., 31., 6.0);
    if y >= 17. + 0.08 * (x - 70.).powi(2) && bounds(x, y, 58., 0., 91., 44.) && west > 0. {
        face(2.4, 0.40, 2.4);
    }
    let east = portal(x, y, 145., 11., 22., 5.4);
    if bounds(x, y, 131., 9., 153., 44.) && east > 0. {
        face(4.0, 0.44, 4.0);
    }
    if y > 11. && y < 42. && east.abs() < 0.90 {
        face(5.3, 0.58, 2.7);
    }
    if y > 20. && y < 43. && west.abs() < 1.2 {
        face(4.0, 0.52, 2.2);
    }

    // Main wall, set back from the voussoirs and buttresses.
    let main = portal(x, y, c, 2.4, 22., 15.2);
    let stone_course = (y / 2.5).fract();
    let side_limit = if y < 6.0 { 18.2 } else { 22.0 };
    if dx <= side_limit && y >= -3. && y < 44. && main > 0. {
        let flecks = 0.052 * ((x * 1.12 + y * 0.72).sin() * (x * 2.7 - y * 0.66).cos());
        let joint = if stone_course < 0.103 { 0.12 } else { 0.0 };
        face(7.7, 0.59 + flecks - joint, 6.0);
    }
    // Four staggered rings: light catches the edge of each rib and then falls
    // into the jamb. The inner opening is open all the way through.
    for (delta, z, k) in [
        (2.6, 8.0, 0.59),
        (1.6, 10.6, 0.82),
        (0.45, 12.7, 0.95),
        (-0.9, 10.2, 0.69),
        (-1.85, 7.2, 0.44),
        (-2.66, 4.7, 0.30),
    ] {
        let d = (main - delta).abs();
        if y >= 1.8 - delta * 0.45 && y < 42.6 && d < 0.60 {
            let joints = if y < 21. && ((y + x * 0.24) * 0.43).fract() < 0.085 {
                0.72
            } else {
                1.
            };
            face(z - d * 0.9, k * joints, 2.0);
        }
    }

    // Split cylindrical columns, ledges and caps. Each face has an actual
    // slope so top-left lighting and contact shadow are computed, not drawn.
    for (col, r, h, depth) in [
        (87.0, 1.3, 8., 9.2),
        (92.7, 1.8, 1., 11.1),
        (95.8, 1.2, -2., 12.8),
        (126.3, 1.45, -2., 12.3),
        (129.8, 1.9, -2., 10.4),
        (137.2, 1.6, 5.6, 9.3),
        (151.5, 1.1, 10.0, 7.3),
    ] {
        let d = (x - col).abs() / r;
        if d < 1. && y >= h && y < 44. {
            let rounded = (1. - d * d).sqrt();
            let joint = if ((y + col * 0.1) / 3.2).fract() < 0.1 {
                0.12
            } else {
                0.
            };
            face(depth + rounded * 1.6, 0.67 + rounded * 0.115 - joint, 3.8);
        }
        if d < 1.23 && y >= h - 0.8 && y < h + 0.65 {
            face(depth + 1.5, 0.74, 3.7);
        }
        if d < 1.4 && y > 40.7 && y < 43.8 {
            face(depth + 0.95, 0.60, 3.8);
        }
    }

    // Rose and forked tracery suspended in the black aperture.
    let ry = y - 14.5;
    let radius = (dx * dx + ry * ry).sqrt();
    let angle = ry.atan2(x - c);
    let petal = 3.55 + 0.82 * (angle * 6.).cos();
    if (radius - 5.45).abs() < 0.33
        || (radius - 4.77).abs() < 0.28
        || ((radius - petal).abs() < 0.30 && radius < 4.8)
        || radius < 0.60
    {
        face(7.9, 0.84, 0.82);
    }
    for (center, apex, spring, w) in [
        (103.9, 19.1, 25.9, 2.5),
        (111., 18.9, 25.7, 2.52),
        (118.1, 19.1, 25.9, 2.5),
    ] {
        let lance = portal(x, y, center, apex, spring, w);
        if y > apex - 0.23 && y < 42.2 && lance.abs() < 0.31 {
            face(6.7, 0.71, 0.84);
        }
    }
    if bounds(x, y, 86., 42.2, 137., 44.2) || bounds(x, y, 65., 43.6, 154., 45.0) {
        face(5.7, 0.47, 5.7);
    }
    surface
}

fn ray(x: f32, y: f32) -> Option<(Surface, f32, f32)> {
    // An angled orthographic ray through the façade. Walking front to back
    // resolves depth and occlusion at overlapping columns/openings.
    for i in (0..31).rev() {
        let z = i as f32 * 0.48;
        let sx = x + z * 0.39;
        let sy = y - z * 0.11;
        if let Some(s) = facade(sx, sy)
            && s.z >= z
            && s.z - s.thickness <= z
        {
            return Some((s, sx, sy));
        }
    }
    None
}

fn scene_luma(x: f32, row: f32) -> f32 {
    let y = row * 1.40;
    let mist = (((x - 96.) / 90.).powi(2) + ((y - 26.) / 34.).powi(2)).sqrt();
    let envelope = (1. - mist).max(0.);
    let col = x.floor() as i32;
    let line = row.floor() as i32;
    // A structured trail of small characters dissolves from the ruined bays
    // into the empty header. Retain the reference's fine dotted halo.
    let pattern = (col * 37 + line * 53 + (col * line).rem_euclid(19)).rem_euclid(49);
    let wave = 22. + 10. * (x * 0.045 + 0.3).sin();
    let trail = (1. - ((y - wave).abs() / 25.)).max(0.);
    let specks = if (col.rem_euclid(3) == 1 && line.rem_euclid(2) == 0 && pattern < 19)
        || (pattern < 2 && trail > 0.32)
    {
        envelope * trail * 0.36
    } else {
        0.
    };
    let Some((s, sx, sy)) = ray(x, y) else {
        return if x > 87. && x < 139. && y < 41. {
            specks * 0.21
        } else {
            specks
        };
    };
    let local = |x, y| facade(x, y).map_or(s.z - 1.6, |a| a.z);
    let gx = (local(sx + 0.42, sy) - local(sx - 0.42, sy)).clamp(-1.7, 1.7);
    let gy = (local(sx, sy + 0.42) - local(sx, sy - 0.42)).clamp(-1.6, 1.6);
    let normal = 1.0 / (1. + gx * gx + gy * gy).sqrt();
    let diffuse = (normal * (0.78 + gx * 0.36 + gy * 0.47)).clamp(0.05, 1.);
    let mut occ: f32 = 0.;
    for q in [0.8, 1.7, 3.0, 4.7] {
        occ = occ.max((local(sx - q * 0.70, sy - q) - s.z - q * 0.30).max(0.0));
    }
    let recess = ((s.z - 3.0) / 10.0).clamp(0.13, 1.0);
    let fade_l = ((x - 29.) / 35.).clamp(0., 1.);
    let fade_r = ((170. - x) / 23.).clamp(0., 1.);
    let tonal = (0.16 + 0.84 * diffuse) * s.stone * (0.42 + 0.58 * recess) / (1. + occ * 0.28);
    let texture = 0.90 + 0.10 * ((sx * 2.2 + sy * 1.57).sin() * (sy * 3.48).cos());
    (tonal * texture * fade_l * fade_r).clamp(0., 1.)
}

static ARCH: OnceLock<Vec<Row>> = OnceLock::new();
pub fn cathedral() -> Div {
    rows_element(
        ARCH.get_or_init(|| raster(ARCH_W, ARCH_H, 0.044, scene_luma)),
        5.08,
        4.0,
    )
    .absolute()
    .right_3()
    .top_1()
    .w(px(554.))
    .overflow_hidden()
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
fn wordmark_rows() -> Vec<Row> {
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
            xmin_max(&mut xmax, &mut ymin, &mut ymax, b, outlines.offset);
        }
        outlines.finish();
        outlines.offset += f32::from(font.glyph_hor_advance(id).unwrap_or(font.units_per_em()));
    }
    let scale_x = xmax / (SIGN_W as f32 - 2.7);
    let scale_y = (ymax - ymin) / (SIGN_H as f32 - 3.9);
    raster(SIGN_W, SIGN_H, 0.055, |x, y| {
        let ink = |x: f32, y: f32| outlines.ink((x - 0.4) * scale_x, ymax - (y - 1.1) * scale_y);
        if !ink(x, y) {
            for i in 1..=4 {
                let t = i as f32 * 0.23;
                if ink(x - t, y - t * 1.2) {
                    return 0.24 - t * 0.15;
                }
            }
            return 0.;
        }
        let bevel = !ink(x - 0.31, y - 0.40);
        let dark_edge = !ink(x + 0.32, y + 0.45);
        let key = 0.84 - 0.31 * y / SIGN_H as f32 + 0.08 * (x * 0.17 - y * 0.28).sin();
        let stone = 0.040 * (x * 1.96 + y * 2.39).sin();
        (key + stone + if bevel { 0.21 } else { 0. } - if dark_edge { 0.10 } else { 0. })
            .clamp(0., 1.)
    })
}
fn xmin_max(xmax: &mut f32, ymin: &mut f32, ymax: &mut f32, b: ttf_parser::Rect, offset: f32) {
    *xmax = xmax.max(f32::from(b.x_max) + offset);
    *ymin = ymin.min(f32::from(b.y_min));
    *ymax = ymax.max(f32::from(b.y_max));
}
static SIGN: OnceLock<Vec<Row>> = OnceLock::new();
pub fn wordmark() -> Div {
    rows_element(SIGN.get_or_init(wordmark_rows), 3.12, 2.55).mb_1()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arch_has_real_occlusion_and_highlights() {
        let open = scene_luma(108.2, 28.);
        let pier = scene_luma(91., 26.);
        assert!(pier > open + 0.12, "pier {pier}, empty opening {open}");
        let grid = raster(ARCH_W, ARCH_H, 0.044, scene_luma);
        assert!(grid.iter().all(|r| r.text.chars().count() == ARCH_W));
        assert!(grid.iter().any(|r| r.shades.len() > 14));
    }
    #[test]
    fn sign_rasterizes_original_font() {
        let r = wordmark_rows();
        assert_eq!(r.len(), SIGN_H);
        assert!(r.iter().all(|r| r.text.chars().count() == SIGN_W));
        assert!(r.iter().any(|r| r.text.contains('█')));
    }
}
