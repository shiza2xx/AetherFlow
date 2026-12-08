//! Non-destructive texture brush coordinates and a pixel-center matte.
use crate::workbench_map_notes::ImagePoint;
use image::{Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

pub const MAX_POINTS: usize = 512;
pub const MAX_STROKES: usize = 128;
pub const MAX_MAP_POINTS: usize = 8192;
pub const MAX_PROJECT_POINTS: usize = 32768;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Paint,
    Erase,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pixel {
    pub x: u32,
    pub y: u32,
}
impl Pixel {
    pub fn from_pick(p: ImagePoint, (w, h): (u32, u32)) -> Self {
        Self {
            x: (f64::from(p.u) * f64::from(w)).floor() as u32,
            y: (f64::from(p.v) * f64::from(h)).floor() as u32,
        }
    }

    pub fn center(self, (w, h): (u32, u32)) -> ImagePoint {
        ImagePoint {
            u: (self.x as f32 + 0.5) / w as f32,
            v: (self.y as f32 + 0.5) / h as f32,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub mode: Mode,
    pub radius: u16,
    pub points: Vec<Pixel>,
}

impl Stroke {
    pub fn valid(&self, (w, h): (u32, u32)) -> bool {
        (1..=256).contains(&self.radius)
            && (1..=MAX_POINTS).contains(&self.points.len())
            && self.points.iter().all(|p| p.x < w && p.y < h)
    }
}

/// Each preview pixel samples the nearest original texel center. With the
/// original dimensions this is exact, with a thumbnail it samples the same
/// geometry rather than changing brush radius or thickening erased pixels.
fn matte(source: (u32, u32), output: (u32, u32), strokes: &[Stroke]) -> Result<Vec<u8>, String> {
    raster_matte(source, output, strokes, &mut 32_000_000)
}

pub(crate) fn original_mask(
    source: (u32, u32),
    strokes: &[Stroke],
    budget: &mut u64,
) -> Result<Vec<u8>, String> {
    raster_matte(source, source, strokes, budget)
}

fn raster_matte(
    source: (u32, u32),
    output: (u32, u32),
    strokes: &[Stroke],
    budget: &mut u64,
) -> Result<Vec<u8>, String> {
    let (w, h) = source;
    let (ow, oh) = output;
    if !(1..=8192).contains(&w)
        || !(1..=8192).contains(&h)
        || ow == 0
        || oh == 0
        || ow > w
        || oh > h
        || u64::from(ow) * u64::from(oh) > 32 * 1024 * 1024
        || strokes.len() > MAX_STROKES
        || strokes.iter().map(|s| s.points.len()).sum::<usize>() > MAX_MAP_POINTS
    {
        return Err("Texture markup exceeds the image or stroke limit.".into());
    }
    let mut mask = vec![0; (ow * oh) as usize];
    let (sx, sy) = (f64::from(ow) / f64::from(w), f64::from(oh) / f64::from(h));
    let samples = |n: u32, scale: f64| {
        (0..n)
            .map(|p| ((f64::from(p) + 0.5) / scale).floor())
            .collect::<Vec<_>>()
    };
    let xs = samples(ow, sx);
    let ys = samples(oh, sy);
    for s in strokes {
        if !s.valid(source) {
            return Err("A texture stroke is malformed.".into());
        }
        let r = f64::from(s.radius);
        let value = if s.mode == Mode::Paint { 1 } else { 0 };
        let draw = |a: Pixel, b: Pixel, mask: &mut [u8], budget: &mut u64| -> Result<(), String> {
            let (ax, ay) = (f64::from(a.x), f64::from(a.y));
            let (bx, by) = (f64::from(b.x), f64::from(b.y));
            let paired = |samples: &[f64], lo: f64, hi: f64| -> (usize, usize) {
                (
                    samples.partition_point(|p| *p < lo),
                    samples.partition_point(|p| *p <= hi),
                )
            };
            let (x0, x1) = paired(&xs, ax.min(bx) - r, ax.max(bx) + r);
            let (y0, y1) = paired(&ys, ay.min(by) - r, ay.max(by) + r);
            *budget = budget
                .checked_sub(((x1 - x0) * (y1 - y0)) as u64)
                .ok_or("Texture markup exceeds the rasterization work limit.")?;
            let (dx, dy) = (bx - ax, by - ay);
            let len = dx * dx + dy * dy;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (xs[x] - ax, ys[y] - ay);
                    let t = if len > 0. {
                        ((px * dx + py * dy) / len).clamp(0., 1.)
                    } else {
                        0.
                    };
                    let (ex, ey) = (px - t * dx, py - t * dy);
                    if ex * ex + ey * ey <= r * r {
                        mask[y * ow as usize + x] = value;
                    }
                }
            }
            Ok(())
        };
        if let [p] = s.points.as_slice() {
            draw(*p, *p, &mut mask, budget)?;
        } else {
            for pair in s.points.windows(2) {
                draw(pair[0], pair[1], &mut mask, budget)?;
            }
        }
    }
    Ok(mask)
}

/// BGRA color for GPUI, with zero alpha outside the painted matte.
pub fn overlay(
    source: (u32, u32),
    shown: (u32, u32),
    strokes: &[Stroke],
) -> Result<Option<RgbaImage>, String> {
    if strokes.is_empty() {
        return Ok(None);
    }
    let mask = matte(source, shown, strokes)?;
    if !mask.contains(&1) {
        return Ok(None);
    }
    let (w, h) = shown;
    Ok(Some(RgbaImage::from_fn(w, h, |x, y| {
        if mask[(y * w + x) as usize] == 1 {
            Rgba([28, 61, 255, 180])
        } else {
            Rgba([0, 0, 0, 0])
        }
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paint_erase_use_original_texel_centers_across_aspect_and_scales() {
        let brush = Stroke {
            mode: Mode::Paint,
            radius: 2,
            points: vec![Pixel { x: 2, y: 1 }, Pixel { x: 10, y: 1 }],
        };
        let erase = Stroke {
            mode: Mode::Erase,
            radius: 1,
            points: vec![Pixel { x: 4, y: 1 }],
        };
        let size = (16, 8);
        let full = matte(size, size, &[brush.clone(), erase.clone()]).unwrap();
        assert_eq!(full[16 + 2], 1);
        assert_eq!(full[16 + 4], 0);
        assert_eq!(full[3 * 16 + 4], 1);
        assert_eq!(full[5 * 16 + 4], 0);
        let half = matte(size, (8, 4), &[brush, erase]).unwrap();
        for y in 0..4 {
            for x in 0..8 {
                assert_eq!(half[y * 8 + x], full[(y * 2 + 1) * 16 + x * 2 + 1]);
            }
        }
        let invalid = Stroke {
            mode: Mode::Paint,
            radius: 1,
            points: vec![Pixel { x: 16, y: 0 }],
        };
        assert!(matte(size, size, &[invalid]).is_err());
    }
}
