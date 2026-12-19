//! Local, deterministic implementation of the accepted view common-canvas transform.
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) type Result<T> = std::result::Result<T, String>;
pub(super) const MAX_VIEWS: usize = 6;
const MAX_BATCH_PIXELS: u64 = 32_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub(super) fn fits(self, width: u32, height: u32) -> bool {
        self.width > 0 && self.height > 0
            && self.x.checked_add(self.width).is_some_and(|x| x <= width)
            && self.y.checked_add(self.height).is_some_and(|y| y <= height)
    }
}

pub(super) type Landmarks = BTreeMap<String, [f64; 2]>;

pub(super) fn layout(
    width: u32,
    height: u32,
    padding: u32,
    bounds: &[Rect],
) -> Result<Vec<Rect>> {
    if bounds.is_empty() || bounds.len() > MAX_VIEWS
        || !(128..=4096).contains(&width) || !(128..=4096).contains(&height)
        || bounds.iter().any(|r| !r.fits(8192, 8192))
        || width as u64 * height as u64 * bounds.len() as u64 > MAX_BATCH_PIXELS
        || padding.saturating_mul(2) >= width.min(height)
    {
        return Err("View normalization canvas, padding or bounds are outside the allowed limits.".into());
    }
    let inner_w = (width - 2 * padding) as u64;
    let inner_h = (height - 2 * padding) as u64;
    // Keep identical silhouette heights while fitting every cropped aspect.
    let target_h = bounds.iter().fold(inner_h, |h, r| {
        h.min(inner_w * r.height as u64 / r.width as u64)
    });
    if target_h < 1 {
        return Err("The selected view bounds cannot fit the common canvas.".into());
    }
    Ok(bounds.iter().map(|r| {
        let denom = r.height as u64;
        let target_w = ((target_h * r.width as u64 * 2 + denom) / (denom * 2)).max(1) as u32;
        let target_h = target_h as u32;
        Rect { x: (width - target_w) / 2, y: (height - target_h) / 2, width: target_w, height: target_h }
    }).collect())
}

pub(super) fn raster(
    source: &RgbaImage,
    bounds: Rect,
    width: u32,
    height: u32,
    destination: Rect,
) -> Result<RgbaImage> {
    if !(128..=4096).contains(&width) || !(128..=4096).contains(&height)
        || !bounds.fits(8192, 8192) || !bounds.fits(source.width(), source.height())
        || !destination.fits(width, height)
    {
        return Err("A normalization rectangle is outside its image.".into());
    }
    let mut image = RgbaImage::new(width, height);
    // Match the source-coordinate floor sampling used by the original app,
    // preserving color and alpha without filtering or blending.
    for y in 0..destination.height {
        let sy = bounds.y + y * bounds.height / destination.height;
        for x in 0..destination.width {
            let sx = bounds.x + x * bounds.width / destination.width;
            image.put_pixel(destination.x + x, destination.y + y, *source.get_pixel(sx, sy));
        }
    }
    Ok(image)
}

pub(super) fn validate_landmarks(landmarks: &Landmarks, width: u32, height: u32) -> Result<()> {
    if landmarks.len() > 32 || landmarks.iter().any(|(name, point)| {
        name.is_empty() || name.len() > 48 || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            || !(0.0..width as f64).contains(&point[0])
            || !(0.0..height as f64).contains(&point[1])
    }) {
        return Err("Landmark names and positions must be valid in the original image.".into());
    }
    Ok(())
}

pub(super) fn warnings(views: &[(&str, Rect, &Landmarks)]) -> Vec<String> {
    let Some((_, first_bounds, first)) = views.first() else { return Vec::new(); };
    let mut warnings = Vec::new();
    for (role, bounds, landmarks) in views.iter().skip(1) {
        for (name, a) in first.iter() {
            if let Some(b) = landmarks.get(name) {
                let relative_a = (a[1] - first_bounds.y as f64) / first_bounds.height as f64;
                let relative_b = (b[1] - bounds.y as f64) / bounds.height as f64;
                if (relative_a - relative_b).abs() > 0.05 {
                    warnings.push(format!("{role}: landmark {name} differs by more than 5% of silhouette height."));
                }
            }
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn bounded_normalization_matches_shared_height_and_exact_pixel_sampling() {
        let front = Rect { x: 2, y: 1, width: 6, height: 4 };
        let side = Rect { x: 4, y: 3, width: 2, height: 6 };
        let placed = layout(128, 128, 16, &[front, side]).unwrap();
        assert_eq!(placed, [
            Rect { x: 16, y: 32, width: 96, height: 64 },
            Rect { x: 53, y: 32, width: 21, height: 64 },
        ]);
        let original = RgbaImage::from_fn(11, 12, |x, y| Rgba([x as u8, y as u8, 41, (x+y) as u8]));
        let output = raster(&original, front, 128, 128, placed[0]).unwrap();
        assert_eq!(*output.get_pixel(15, 32), Rgba([0; 4]));
        assert_eq!(*output.get_pixel(16, 32), *original.get_pixel(2, 1));
        assert_eq!(*output.get_pixel(111, 95), *original.get_pixel(7, 4));
        assert_eq!(*output.get_pixel(112, 95), Rgba([0; 4]));
        for y in 0..64 {
            for x in 0..96 {
                assert_eq!(output.get_pixel(16+x, 32+y), original.get_pixel(2+x/16, 1+y/16));
            }
        }
        assert!(layout(128, 128, 64, &[front]).is_err());
        assert!(layout(4096, 4096, 64, &[front, side]).is_err());
        assert!(layout(128, 128, 16, &[Rect { width: 8192, height: 1, x: 0, y: 0 }]).is_err());
    }

    #[test]
    fn normalization_landmarks_warn_on_visible_height_drift_only() {
        let a = Rect { x: 2, y: 10, width: 20, height: 20 };
        let b = Rect { x: 7, y: 20, width: 31, height: 40 };
        let front = Landmarks::from([("eye".into(), [4.0, 15.0]), ("base".into(), [9.0, 29.0])]);
        let side = Landmarks::from([("eye".into(), [11.0, 30.0]), ("base".into(), [9.0, 50.0])]);
        validate_landmarks(&front, 40, 60).unwrap();
        validate_landmarks(&side, 40, 60).unwrap();
        assert_eq!(warnings(&[("image:front", a, &front), ("image:side", b, &side)]),
            ["image:side: landmark base differs by more than 5% of silhouette height."]);
        assert!(validate_landmarks(&Landmarks::from([("eye".into(), [11.0, 60.0])]), 40, 60).is_err());
    }
}
