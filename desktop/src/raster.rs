//! Software viewport with triangle depth testing and a fixed studio light rig.
use crate::glb::{Alpha, Material, Scene, Tex, Vertex};
use glam::{Mat3, Vec2, Vec3, Vec4};
use gltf::texture::WrappingMode;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Material,
    Clay,
    Wire,
}

#[derive(Clone, Copy, PartialEq)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub pan: Vec2,
    pub look: Look,
    pub frame: Option<(Vec3, Vec3)>,
}

fn index(x: i32, n: i32, mode: WrappingMode) -> u32 {
    (match mode {
        WrappingMode::ClampToEdge => x.clamp(0, n - 1),
        WrappingMode::Repeat => x.rem_euclid(n),
        WrappingMode::MirroredRepeat => {
            let i = x.rem_euclid(n * 2);
            if i >= n { n * 2 - 1 - i } else { i }
        }
    }) as u32
}

fn decode_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let v = i as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    })
}

fn sample(scene: &Scene, tex: Tex, uv: Vec2, srgb: bool) -> Vec4 {
    let lut = decode_lut();
    let im = &scene.images[tex.image];
    let (w, h) = (im.width() as i32, im.height() as i32);
    let uv = uv.clamp(Vec2::splat(-1e6), Vec2::splat(1e6));
    let p = uv * Vec2::new(w as f32, h as f32) - Vec2::splat(0.5);
    let v = p.floor();
    let f = p - v;
    let x = v.x as i32;
    let y = v.y as i32;
    let x0 = index(x, w, tex.wrap[0]);
    let x1 = index(x + 1, w, tex.wrap[0]);
    let y0 = index(y, h, tex.wrap[1]);
    let y1 = index(y + 1, h, tex.wrap[1]);
    let get = |x, y| {
        let a = im.get_pixel(x, y).0;
        if srgb {
            Vec4::new(
                lut[a[0] as usize],
                lut[a[1] as usize],
                lut[a[2] as usize],
                a[3] as f32 / 255.,
            )
        } else {
            Vec4::from_array(a.map(|a| a as f32 / 255.))
        }
    };
    get(x0, y0)
        .lerp(get(x1, y0), f.x)
        .lerp(get(x0, y1).lerp(get(x1, y1), f.x), f.y)
}

fn encode(c: f32) -> u8 {
    static LUT: OnceLock<[u8; 4096]> = OnceLock::new();
    let lut = LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let x = i as f32 / 4095.;
            let srgb = if x <= 0.0031308 {
                12.92 * x
            } else {
                1.055 * x.powf(1. / 2.4) - 0.055
            };
            (srgb * 255. + 0.5) as u8
        })
    });
    lut[(c.clamp(0., 1.) * 4095. + 0.5) as usize]
}

#[derive(Clone, Copy)]
struct Projected {
    p: Vec2,
    z: f32,
    src: Vertex,
}

fn orient(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b - a).perp_dot(c - a)
}

struct Frame<'a> {
    scene: &'a Scene,
    light: Vec3,
    fill: Vec3,
    view: Vec3,
    color: image::RgbaImage,
    depth: Vec<f32>,
    width: usize,
    height: usize,
    look: Look,
}

impl Frame<'_> {
    fn triangle(&mut self, a: Projected, mut b: Projected, mut c: Projected, m: &Material) {
        let signed = orient(a.p, b.p, c.p);
        if signed.abs() < 0.0001 || (signed > 0. && !m.two_sided) {
            return;
        }
        let flip = signed > 0.;
        if !flip {
            std::mem::swap(&mut b, &mut c);
        }
        let inv = signed.abs().recip();
        let lower = a.p.min(b.p).min(c.p).floor().max(Vec2::ZERO);
        let upper =
            a.p.max(b.p)
                .max(c.p)
                .ceil()
                .min(Vec2::new(self.width as f32, self.height as f32));
        let p0 = Vec2::new(lower.x + 0.5, lower.y + 0.5);
        let (x0, y0, x1, y1) = (
            lower.x as usize,
            lower.y as usize,
            upper.x as usize,
            upper.y as usize,
        );
        let e0 = b.p - c.p;
        let e1 = c.p - a.p;
        let e2 = a.p - b.p;
        let row = Vec3::new(
            orient(b.p, c.p, p0),
            orient(c.p, a.p, p0),
            orient(a.p, b.p, p0),
        ) * inv;
        let dx = Vec3::new(e0.y, e1.y, e2.y) * inv;
        let dy = -Vec3::new(e0.x, e1.x, e2.x) * inv;
        let is_material = self.look == Look::Material;
        let blend = is_material && m.alpha == Alpha::Blend;
        let wire = self.look == Look::Wire;
        let edge = Vec3::new(e0.length(), e1.length(), e2.length()) * inv * 0.68;
        let geometric = (b.src.pos - a.src.pos)
            .cross(c.src.pos - a.src.pos)
            .normalize_or_zero()
            * if flip { 1. } else { -1. };
        let [v0, v1, v2] = [a.src, b.src, c.src];
        let du = v1.uv - v0.uv;
        let dv = v2.uv - v0.uv;
        let uv_det = du.perp_dot(dv);
        let fallback_tangent = if uv_det.abs() > 1e-10 {
            ((v1.pos - v0.pos) * dv.y - (v2.pos - v0.pos) * du.y).normalize_or_zero()
                * uv_det.signum()
        } else {
            Vec3::ZERO
        };
        // Top-left fill makes shared edges belong to exactly one triangle, including alpha blends.
        let top = |v: Vec2| v.y > 0. || (v.y == 0. && v.x < 0.);
        let ok = |w: f32, e: Vec2| w > 0. || (w == 0. && top(e));
        for y in y0..y1 {
            let mut r = row + dy * (y - y0) as f32;
            for x in x0..x1 {
                let w = r;
                r += dx;
                if !ok(w.x, e0) || !ok(w.y, e1) || !ok(w.z, e2) {
                    continue;
                }
                let z = a.z * w.x + b.z * w.y + c.z * w.z;
                let at = y * self.width + x;
                if z >= self.depth[at] {
                    continue;
                }
                let albedo = if is_material {
                    let uv = v0.uv * w.x + v1.uv * w.y + v2.uv * w.z;
                    let mut base = m.base * (v0.color * w.x + v1.color * w.y + v2.color * w.z);
                    if let Some(t) = m.albedo {
                        base *= sample(self.scene, t, uv, true);
                    }
                    if (m.alpha == Alpha::Mask && base.w < m.cutoff) || (blend && base.w <= 0.003) {
                        continue;
                    }
                    Some((uv, base))
                } else {
                    None
                };
                if !blend {
                    self.depth[at] = z;
                }
                let color = if wire {
                    let level = if w.cmple(edge).any() { 170 } else { 43 };
                    [level, level, level, 255]
                } else {
                    let mut n = (v0.normal * w.x + v1.normal * w.y + v2.normal * w.z)
                        .normalize_or(geometric);
                    let (color, alpha) = if let Some((uv, base)) = albedo {
                        if let Some((tex, strength)) = m.normal {
                            let mut ts = v0.tangent * w.x + v1.tangent * w.y + v2.tangent * w.z;
                            if ts.truncate().length_squared() < 1e-12 {
                                ts = fallback_tangent.extend(uv_det.signum());
                            }
                            let t = (ts.truncate() - n * ts.truncate().dot(n)).normalize_or_zero();
                            if t != Vec3::ZERO {
                                let bb = n.cross(t) * ts.w.signum();
                                let mut map =
                                    sample(self.scene, tex, uv, false).truncate() * 2. - Vec3::ONE;
                                map.x *= strength;
                                map.y *= strength;
                                n = (Mat3::from_cols(t, bb, n) * map).normalize_or(n);
                            }
                        }
                        if flip {
                            n = -n;
                        }
                        let (mut metallic, mut roughness) = (m.metallic, m.roughness);
                        if let Some(tex) = m.mr {
                            let s = sample(self.scene, tex, uv, false);
                            metallic *= s.z;
                            roughness *= s.y;
                        }
                        let ao = m.occlusion.map_or(1., |(tex, s)| {
                            1. - s * (1. - sample(self.scene, tex, uv, false).x)
                        });
                        let emission = m.emissive.map_or(m.emission, |tex| {
                            m.emission * sample(self.scene, tex, uv, true).truncate()
                        });
                        let alpha = if blend { base.w } else { 1. };
                        let base = base.truncate();
                        let nl = n.dot(self.light).max(0.);
                        let nf = n.dot(self.fill).max(0.);
                        let nv = n.dot(self.view).max(0.);
                        let half = (self.light + self.view).normalize_or_zero();
                        let nh = n.dot(half).max(0.);
                        let f0 = Vec3::splat(0.04).lerp(base, metallic);
                        // Approximate studio lights, not an HDRI or a Blender shading match.
                        let lobe = nh.powf(3. + (1. - roughness).powi(3) * 72.) * (0.30 + 0.5 * nl);
                        let reflected =
                            (0.20 + 0.30 * nf + 0.32 * nl + 0.12 * (1. - nv).powi(2)) * metallic;
                        let diffuse = (0.47 * ao + 0.54 * nl + 0.22 * nf) * (1. - metallic);
                        (base * diffuse + f0 * (lobe + reflected) + emission, alpha)
                    } else {
                        if flip {
                            n = -n;
                        }
                        let l = 0.25
                            + 0.46 * n.dot(self.light).max(0.)
                            + 0.14 * n.dot(self.fill).max(0.);
                        (Vec3::new(0.62, 0.64, 0.68) * l, 1.)
                    };
                    let bgra = if alpha < 1. {
                        let rgba = self.color.get_pixel(x as u32, y as u32).0;
                        let lut = decode_lut();
                        let bg = Vec3::new(
                            lut[rgba[2] as usize],
                            lut[rgba[1] as usize],
                            lut[rgba[0] as usize],
                        );
                        bg.lerp(color, alpha.clamp(0., 1.))
                    } else {
                        color
                    };
                    [encode(bgra.z), encode(bgra.y), encode(bgra.x), 255]
                };
                self.color.put_pixel(x as u32, y as u32, image::Rgba(color));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Projection {
    right: Vec3,
    up: Vec3,
    face: Vec3,
    center: Vec3,
    scale: f32,
    offset: Vec2,
}

impl Projection {
    fn new(scene: &Scene, view: View, w: u32, h: u32) -> Self {
        let (sy, cy) = view.yaw.sin_cos();
        let (sp, cp) = view.pitch.sin_cos();
        let right = Vec3::new(cy, 0., -sy);
        let up = Vec3::new(-sy * sp, cp, -cy * sp);
        let (min, max) = view.frame.unwrap_or((scene.min, scene.max));
        let extent = max - min;
        // The ordinary turntable keeps one scale as it turns. A true top
        // preset has no visible height on screen: fit depth instead of Y.
        // Leave existing orbit/front/side/back framing byte-identical.
        let (vertical, horizontal) = if cp.abs() < 1e-6 {
            (extent.dot(up.abs()), extent.dot(right.abs()))
        } else {
            (extent.y, Vec2::new(extent.x, extent.z).length())
        };
        Self {
            right,
            up,
            face: right.cross(up).normalize_or_zero(),
            center: (min + max) * 0.5,
            scale: (h as f32 * 0.91 / vertical.max(1e-7))
                .min(w as f32 * 0.92 / horizontal.max(1e-7))
                * view.zoom,
            offset: Vec2::new(w as f32, h as f32) * 0.5 + view.pan * h as f32,
        }
    }

    fn pos(self, pos: Vec3) -> (Vec2, f32) {
        let p = pos - self.center;
        (
            self.offset + Vec2::new(p.dot(self.right), -p.dot(self.up)) * self.scale,
            -p.dot(self.face),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub primitive: usize,
    pub triangle: usize,
    pub barycentric: [f32; 3],
    pub world: [f32; 3],
}

impl Anchor {
    pub fn shape(self) -> bool {
        self.primitive < 750_000
            && self.triangle < 750_000
            && self
                .barycentric
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && (self.barycentric.iter().sum::<f32>() - 1.0).abs() <= 2e-5
            && Vec3::from_array(self.world).is_finite()
    }

    pub fn resolve(self, scene: &Scene) -> Option<Vec3> {
        if !self.shape() {
            return None;
        }
        let part = scene.parts.get(self.primitive)?;
        let tri = part.tris.get(self.triangle)?;
        let [a, b, c] = tri.map(|i| part.verts[i as usize].pos);
        let [u, v, w] = self.barycentric;
        let pos = a * u + b * v + c * w;
        (pos.distance(Vec3::from_array(self.world)) <= 1e-5).then_some(pos)
    }
}

/// Closest visible surface at a viewport pixel, using the same orthographic
/// projection, one-sided material rules and alpha masks as the renderer.
pub fn pick(scene: &Scene, view: View, w: u32, h: u32, p: Vec2) -> Option<Anchor> {
    if !p.is_finite() || p.min_element() < 0. || p.x >= w as f32 || p.y >= h as f32 {
        return None;
    }
    let proj = Projection::new(scene, view, w, h);
    let mut best = None;
    let mut nearest = f32::INFINITY;
    for (pi, part) in scene.parts.iter().enumerate() {
        let m = &scene.materials[part.mat];
        let verts: Vec<_> = part.verts.iter().map(|v| proj.pos(v.pos)).collect();
        for (ti, tri) in part.tris.iter().enumerate() {
            let [(a, z0), (b, z1), (c, z2)] = tri.map(|i| verts[i as usize]);
            if p.cmplt(a.min(b).min(c) - Vec2::splat(1e-5)).any()
                || p.cmpgt(a.max(b).max(c) + Vec2::splat(1e-5)).any()
            {
                continue;
            }
            let area = orient(a, b, c);
            if area.abs() < 0.0001 || (area > 0. && !m.two_sided) {
                continue;
            }
            let bc = Vec3::new(orient(b, c, p), orient(c, a, p), orient(a, b, p)) / area;
            if bc.min_element() < -1e-5 {
                continue;
            }
            let bc = bc.max(Vec3::ZERO);
            let bc = bc / bc.element_sum();
            let z = Vec3::new(z0, z1, z2).dot(bc);
            if z >= nearest {
                continue;
            }
            let [v0, v1, v2] = tri.map(|i| part.verts[i as usize]);
            // A mathematical side view through a front-facing plane is an
            // edge, not a clickable patch. Float sin/cos leaves a thin sliver.
            let normal = (v1.pos - v0.pos).cross(v2.pos - v0.pos).normalize_or_zero();
            if normal.dot(proj.face).abs() <= 1e-5 {
                continue;
            }
            if view.look == Look::Material && m.alpha != Alpha::Opaque {
                let uv = v0.uv * bc.x + v1.uv * bc.y + v2.uv * bc.z;
                let mut a = m.base.w * (v0.color.w * bc.x + v1.color.w * bc.y + v2.color.w * bc.z);
                if let Some(t) = m.albedo {
                    a *= sample(scene, t, uv, true).w;
                }
                if (m.alpha == Alpha::Mask && a < m.cutoff)
                    || (m.alpha == Alpha::Blend && a <= 0.003)
                {
                    continue;
                }
            }
            nearest = z;
            best = Some(Anchor {
                primitive: pi,
                triangle: ti,
                barycentric: bc.to_array(),
                world: (v0.pos * bc.x + v1.pos * bc.y + v2.pos * bc.z).to_array(),
            });
        }
    }
    best
}

pub fn pin_pixel(scene: &Scene, view: View, w: u32, h: u32, anchor: Anchor) -> Option<Vec2> {
    let pos = anchor.resolve(scene)?;
    let proj = Projection::new(scene, view, w, h);
    let (p, _z) = proj.pos(pos);
    let hit = pick(scene, view, w, h, p)?;
    ((hit.primitive == anchor.primitive && hit.triangle == anchor.triangle)
        || (hit.primitive == anchor.primitive && Vec3::from_array(hit.world).distance(pos) <= 1e-5))
        .then_some(p)
}

pub fn draw_pins(img: &mut image::RgbaImage, scene: &Scene, view: View, marks: &[(Anchor, bool)]) {
    let (w, h) = img.dimensions();
    for &(anchor, pending) in marks {
        let Some(p) = pin_pixel(scene, view, w, h, anchor) else {
            continue;
        };
        let (x, y) = (p.x.round() as i32, p.y.round() as i32);
        for dy in -8..=8 {
            for dx in -8..=8 {
                let (u, v) = (x + dx, y + dy);
                let r = dx * dx + dy * dy;
                if u < 0 || v < 0 || u >= w as i32 || v >= h as i32 || r > 64 {
                    continue;
                }
                let bgra = if r > 36 {
                    [15, 15, 15, 255]
                } else if pending {
                    [60, 220, 255, 255]
                } else {
                    [235, 193, 78, 255]
                };
                img.put_pixel(u as u32, v as u32, image::Rgba(bgra));
            }
        }
    }
}

pub fn render(scene: &Scene, view: View, w: u32, h: u32) -> image::RgbaImage {
    rasterize(scene, view, w, h, 255)
}

/// Summed area of actual model fragments. The review viewport can query its
/// GPUI clip in constant time while scrolling, irrespective of DPI or AA.
pub(crate) struct Coverage {
    stride: usize,
    sums: Vec<u32>,
}

impl Coverage {
    /// The original foliage atlas uses straight RGBA and MASK .5. Keep its
    /// pixels unchanged; this table is only for the exact image paint gate.
    pub(crate) fn atlas_cutout(image: &image::RgbaImage) -> Self {
        let stride = image.width() as usize + 1;
        let mut sums = vec![0; stride * (image.height() as usize + 1)];
        for (y, row) in image.rows().enumerate() {
            let mut seen = 0;
            for (x, pixel) in row.enumerate() {
                seen += u32::from(pixel[3] >= 128);
                let i = (y + 1) * stride + x + 1;
                sums[i] = sums[i - stride] + seen;
            }
        }
        Self { stride, sums }
    }

    pub(crate) fn half_visible(&self, [left, top, right, bottom]: [f32; 4]) -> bool {
        let width = self.stride - 1;
        let height = self.sums.len() / self.stride - 1;
        let at = |x: f32, y: f32| {
            let col = (x.clamp(0., 1.) * width as f32).round() as usize;
            let row = (y.clamp(0., 1.) * height as f32).round() as usize;
            self.sums[row * self.stride + col]
        };
        let total = self.sums[self.sums.len() - 1];
        let visible = at(right, bottom) + at(left, top) - at(left, bottom) - at(right, top);
        total != 0 && visible * 2 >= total
    }
}

#[cfg(test)]
#[test]
fn native_foliage_atlas_gate_counts_real_cutoff_pixels_not_empty_or_127_alpha() {
    let raster = image::RgbaImage::from_fn(8, 8, |x, y| {
        let alpha = if x < 4 {
            if y < 4 { 127 } else { 0 }
        } else {
            128
        };
        image::Rgba([88, 101, 70, alpha])
    });
    let visible = Coverage::atlas_cutout(&raster);
    assert!(!visible.half_visible([0., 0., 0.5, 1.]));
    assert!(visible.half_visible([0.5, 0., 1., 1.]));
    assert!(!visible.half_visible([0.5, 0., 0.65, 0.65]));
    assert!(visible.half_visible([0., 0., 1., 1.]));
}

/// Only for an unseen manual review. The rasterizer composites RGB itself
/// (including blends), and every surviving fragment writes opaque alpha.
/// Mark the grid with zero alpha, then restore it before resize or drawing pins.
pub(crate) fn render_review(
    scene: &Scene,
    view: View,
    w: u32,
    h: u32,
) -> (image::RgbaImage, Coverage) {
    let mut image = rasterize(scene, view, w, h, 0);
    let stride = w as usize + 1;
    let mut sums = vec![0; stride * (h as usize + 1)];
    for (y, row) in image.rows_mut().enumerate() {
        let mut covered = 0;
        for (x, pixel) in row.enumerate() {
            covered += u32::from(pixel[3] != 0);
            pixel[3] = 255;
            let index = (y + 1) * stride + x + 1;
            sums[index] = sums[index - stride] + covered;
        }
    }
    (image, Coverage { stride, sums })
}

fn rasterize(scene: &Scene, view: View, w: u32, h: u32, background_alpha: u8) -> image::RgbaImage {
    let proj = Projection::new(scene, view, w, h);
    solid_frame(scene, view, proj, w, h, background_alpha).color
}

fn solid_frame(
    scene: &Scene,
    view: View,
    proj: Projection,
    w: u32,
    h: u32,
    background_alpha: u8,
) -> Frame<'_> {
    let Projection {
        right, up, face, ..
    } = proj;
    let studio = |p: Vec3| (right * p.x + up * p.y + face * p.z).normalize_or_zero();
    let mut surface = Frame {
        scene,
        light: studio(Vec3::new(-0.49, 0.65, 0.80)),
        fill: studio(Vec3::new(0.88, 0.16, 0.65)),
        view: face,
        color: image::ImageBuffer::from_fn(w, h, |x, y| {
            let u = x as f32 / w as f32 - 0.5;
            let v = y as f32 / h as f32 - 0.48;
            let grid = if x % 48 == 0 || y % 48 == 0 { 2. } else { 0. };
            let t = (37. - (u * u + v * v) * 31. + grid).max(21.) as u8;
            image::Rgba([t, t, t, background_alpha])
        }),
        depth: vec![f32::INFINITY; w as usize * h as usize],
        width: w as usize,
        height: h as usize,
        look: view.look,
    };
    let mut transparent = Vec::new();
    for primitive in &scene.parts {
        let material = &scene.materials[primitive.mat];
        let vertices: Vec<_> = primitive
            .verts
            .iter()
            .map(|&v| {
                let (p, z) = proj.pos(v.pos);
                Projected { p, z, src: v }
            })
            .collect();
        for tri in &primitive.tris {
            let [a, b, c] = tri.map(|i| vertices[i as usize]);
            if material.alpha == Alpha::Blend && view.look == Look::Material {
                transparent.push(((a.z + b.z + c.z) / 3., a, b, c, material));
            } else {
                surface.triangle(a, b, c, material);
            }
        }
    }
    transparent.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    for (_, a, b, c, m) in transparent {
        surface.triangle(a, b, c, m);
    }
    surface
}

/// Comparison deliberately ignores Candidate materials. Cache authored rest
/// positions and exact triangle edge indexes, reused unchanged for a pose.
pub(crate) struct ComparisonWire(Vec<WirePart>);

struct WirePart {
    vertices: Vec<Vec3>,
    edges: Vec<[u32; 2]>,
}

impl ComparisonWire {
    pub(crate) fn from_scene(scene: &Scene) -> Self {
        Self(
            scene
                .parts
                .iter()
                .map(|part| {
                    let mut edges: Vec<_> = part
                        .tris
                        .iter()
                        .copied()
                        .flat_map(|[a, b, c]| {
                            [
                                [a.min(b), a.max(b)],
                                [b.min(c), b.max(c)],
                                [c.min(a), c.max(a)],
                            ]
                        })
                        .filter(|[a, b]| a != b)
                        .collect();
                    edges.sort_unstable();
                    edges.dedup();
                    WirePart {
                        vertices: part.verts.iter().map(|v| v.pos).collect(),
                        edges,
                    }
                })
                .collect(),
        )
    }
}

pub(crate) const COMPARISON_BLUE: u32 = 0x65b9ff;
const COMPARE_WIRE_PIXEL_STEPS: usize = 20_000_000;
const COMPARE_WIRE_LIMIT: &str =
    "Too much candidate wire at this zoom. Zoom out, hide the wire, or close comparison.";

pub(crate) fn render_comparison(
    current: &Scene,
    candidate: &ComparisonWire,
    view: View,
    w: u32,
    h: u32,
) -> Result<image::RgbaImage, String> {
    render_comparison_pose(current, candidate, None, view, w, h)
}

pub(crate) fn render_comparison_pose(
    current: &Scene,
    candidate: &ComparisonWire,
    posed: Option<&Scene>,
    view: View,
    w: u32,
    h: u32,
) -> Result<image::RgbaImage, String> {
    if posed.is_some_and(|mesh| mesh.parts.len() != candidate.0.len()) {
        return Err("The Candidate pose does not match the saved wire geometry.".into());
    }
    // Reuse precisely the same projection and depth buffer as Current. The
    // candidate cannot recenter, rescale or change the lighting of Current.
    let projection = Projection::new(current, view, w, h);
    let mut frame = solid_frame(current, view, projection, w, h, 255);
    let tolerance = projection.scale.recip() * 0.85;
    let mut remaining = COMPARE_WIRE_PIXEL_STEPS;
    // RenderImage stores BGRA. Duplicate edges never accumulate opacity.
    let blue = image::Rgba([
        COMPARISON_BLUE as u8,
        (COMPARISON_BLUE >> 8) as u8,
        (COMPARISON_BLUE >> 16) as u8,
        255,
    ]);
    for (index, part) in candidate.0.iter().enumerate() {
        let vertices: Vec<_> = if let Some(mesh) = posed {
            let pose = &mesh.parts[index].verts;
            if pose.len() != part.vertices.len() {
                return Err("The Candidate pose does not match the saved wire geometry.".into());
            }
            pose.iter().map(|v| projection.pos(v.pos)).collect()
        } else {
            part.vertices.iter().map(|&p| projection.pos(p)).collect()
        };
        for &[i, j] in &part.edges {
            let (a, za) = vertices[i as usize];
            let (b, zb) = vertices[j as usize];
            let a = a.as_dvec2();
            let delta = b.as_dvec2() - a;
            // Clip before sampling; an authored edge can extend vastly
            // outside Current's framing. No work scales with offscreen length.
            let (mut enter, mut exit) = (0.0_f64, 1.0_f64);
            for (start, step, edge) in [(a.x, delta.x, f64::from(w)), (a.y, delta.y, f64::from(h))]
            {
                if step == 0. {
                    if start < 0. || start > edge {
                        exit = -1.;
                        break;
                    }
                } else {
                    let t0 = -start / step;
                    let t1 = (edge - start) / step;
                    enter = enter.max(t0.min(t1));
                    exit = exit.min(t0.max(t1));
                }
            }
            if enter > exit {
                continue;
            }
            let steps = (delta.abs().max_element() * (exit - enter)).ceil() as usize;
            remaining = remaining.checked_sub(steps + 1).ok_or(COMPARE_WIRE_LIMIT)?;
            let tap = if delta.x.abs() >= delta.y.abs() {
                (0, 1)
            } else {
                (1, 0)
            };
            for step in 0..=steps {
                let t = enter + (exit - enter) * (step as f64 / steps.max(1) as f64);
                let p = (a + delta * t).floor();
                let z = f64::from(za) + (f64::from(zb) - f64::from(za)) * t;
                for (x, y) in [
                    (p.x as i64, p.y as i64),
                    (p.x as i64 + tap.0, p.y as i64 + tap.1),
                ] {
                    if (0..i64::from(w)).contains(&x)
                        && (0..i64::from(h)).contains(&y)
                        && z <= f64::from(frame.depth[y as usize * frame.width + x as usize])
                            + f64::from(tolerance)
                    {
                        frame.color.put_pixel(x as u32, y as u32, blue);
                    }
                }
            }
        }
    }
    Ok(frame.color)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrap_modes_respect_texture_edges() {
        assert_eq!(index(-1, 4, WrappingMode::Repeat), 3);
        assert_eq!(index(-1, 4, WrappingMode::ClampToEdge), 0);
        assert_eq!(index(4, 4, WrappingMode::MirroredRepeat), 3);
    }
    #[test]
    fn display_white_and_black_are_stable() {
        assert_eq!(encode(0.), 0);
        assert_eq!(encode(1.), 255);
        assert_eq!(encode(0.18), 118);
    }

    fn review_fixture() -> (Scene, View) {
        let material = |base, alpha| Material {
            base,
            albedo: None,
            normal: None,
            mr: None,
            occlusion: None,
            emissive: None,
            emission: Vec3::ZERO,
            metallic: 0.,
            roughness: 1.,
            alpha,
            cutoff: 0.5,
            two_sided: false,
        };
        let part = |z, mat| crate::glb::Primitive {
            owner: None,
            verts: [
                Vec3::new(-1., -1., z),
                Vec3::new(1., -1., z),
                Vec3::new(0., 1., z),
            ]
            .into_iter()
            .map(|pos| Vertex {
                pos,
                normal: Vec3::Z,
                tangent: Vec4::X,
                uv: Vec2::ZERO,
                color: Vec4::ONE,
            })
            .collect(),
            tris: vec![[0, 1, 2]],
            mat,
        };
        let scene = Scene {
            name: "depth test".into(),
            parts: vec![part(1., 0), part(0., 1)],
            materials: vec![
                material(Vec4::X, Alpha::Opaque),
                material(Vec4::Z, Alpha::Opaque),
            ],
            images: vec![],
            image_keys: vec![],
            nodes: vec![],
            triangles: 2,
            bones: 0,
            min: Vec3::splat(-1.),
            max: Vec3::ONE,
            bytes: Default::default(),
        };
        let view = View {
            yaw: 0.,
            pitch: 0.,
            zoom: 1.,
            pan: Vec2::ZERO,
            look: Look::Material,
            frame: None,
        };
        (scene, view)
    }

    #[test]
    fn exact_camera_presets_render_each_near_face_and_fit_top_depth() {
        let (mut scene, view) = review_fixture();
        let side = |x, i, positive: bool| {
            let mut part = scene.parts[0].clone();
            let normal = if positive { Vec3::X } else { Vec3::NEG_X };
            for (v, pos) in part.verts.iter_mut().zip([
                Vec3::new(x, -0.5, -2.), Vec3::new(x, 0.5, -2.), Vec3::new(x, 0., 2.),
            ]) {
                v.pos = pos;
                v.normal = normal;
            }
            if !positive { part.tris[0].swap(1, 2); }
            part.mat = i;
            part
        };
        let mut top = scene.parts[0].clone();
        for (v, pos) in top.verts.iter_mut().zip([
            Vec3::new(-1., 0.5, 2.), Vec3::new(1., 0.5, 2.), Vec3::new(0., 0.5, -2.),
        ]) {
            v.pos = pos;
            v.normal = Vec3::Y;
        }
        let mut green = scene.materials[0].clone();
        green.base = Vec4::Y;
        top.mat = 2;
        scene.parts = vec![side(1., 0, true), side(-1., 1, false), top];
        scene.materials.push(green);
        scene.triangles = 3;
        scene.min = Vec3::new(-1., -0.5, -2.);
        scene.max = Vec3::new(1., 0.5, 2.);
        // GPUI consumes BGRA even though ImageBuffer's container type is Rgba.
        for (camera, primitive, channel) in [
            (crate::Camera::Side, 0, 2),
            (crate::Camera::Left, 1, 0),
            (crate::Camera::Top, 2, 1),
        ] {
            let (yaw, pitch) = camera.angles(2.0, -0.8);
            let mut frame = view;
            frame.yaw = yaw;
            frame.pitch = pitch;
            let image = render(&scene, frame, 240, 180);
            assert_eq!(pick(&scene, frame, 240, 180, Vec2::new(120., 90.)).unwrap().primitive, primitive);
            let sample = image.get_pixel(120, 90);
            assert!(sample[channel] > 45 && u16::from(sample[channel]) > u16::from(sample[(channel + 1) % 3]) * 2
                && u16::from(sample[channel]) > u16::from(sample[(channel + 2) % 3]) * 2, "{}: {sample:?}", camera.label());
            if camera == crate::Camera::Top {
                let edge = |x, y| { let p = image.get_pixel(x,y); p[1] > 45 && p[1] > p[0] };
                assert!(!edge(120, 4) && !edge(120, 175));
                assert!(edge(120, 16) && edge(120, 163));
            }
        }
    }

    #[test]
    fn comparison_is_a_shared_projection_with_hollow_opaque_depth_tested_edges() {
        let (mut current, view) = review_fixture();
        current.parts.truncate(1);
        let plain = render(&current, view, 200, 200);
        let candidate = |dx: f32, scale: f32, z: f32| {
            let mut scene = current.clone();
            for v in &mut scene.parts[0].verts {
                v.pos = v.pos * scale + Vec3::new(dx, 0., 0.);
                v.pos.z = z;
            }
            // These bounds belong to Candidate, not to the camera framing.
            scene.min = Vec3::new(dx - scale, -scale, z);
            scene.max = Vec3::new(dx + scale, scale, z);
            ComparisonWire::from_scene(&scene)
        };
        let layer =
            render_comparison(&current, &candidate(1.35, 0.36, 2.), view, 200, 200).unwrap();
        let blue = image::Rgba([255, 185, 101, 255]);
        let wire: Vec<_> = layer
            .enumerate_pixels()
            .filter(|(_, _, p)| **p == blue)
            .collect();
        assert!(wire.len() >= 20);
        // Independent front projection using Current extents: scale =
        // min(200*.91/2,200*.92/sqrt(2^2+2^2)), offset=(100,100).
        assert!(wire.iter().all(|(x, _, _)| *x >= 163));
        assert!(wire.iter().any(|(x, y, _)| *x > 184 && *y < 85));
        assert_eq!(layer.get_pixel(100, 100), plain.get_pixel(100, 100));
        assert_eq!(layer.get_pixel(189, 101), plain.get_pixel(189, 101));
        let hidden = render_comparison(&current, &candidate(0., 0.12, 0.), view, 200, 200).unwrap();
        assert_eq!(hidden, plain);
        let in_front =
            render_comparison(&current, &candidate(0., 0.12, 2.), view, 200, 200).unwrap();
        assert!(in_front.pixels().any(|p| *p == blue));

        let side = View {
            yaw: std::f32::consts::FRAC_PI_2,
            ..view
        };
        let side_wire =
            render_comparison(&current, &candidate(1.35, 0.36, 0.9), side, 200, 200).unwrap();
        assert!(
            side_wire
                .enumerate_pixels()
                .any(|(x, _, p)| *p == blue && (40..=43).contains(&x))
        );
        assert!(
            side_wire
                .enumerate_pixels()
                .all(|(x, _, p)| *p != blue || (40..=43).contains(&x))
        );
    }

    #[test]
    fn review_coverage_tracks_real_fragments_without_changing_raster_bytes() {
        let (mut scene, view) = review_fixture();
        let check = |scene: &Scene, view| {
            let (image, coverage) = render_review(scene, view, 128, 128);
            assert!(image == render(scene, view, 128, 128));
            assert!(image.pixels().all(|p| p[3] == 255));
            coverage
        };
        let full = [0., 0., 1., 1.];
        let front = check(&scene, view);
        assert!(front.half_visible(full));
        // The triangular silhouette has much less than half of its occupied
        // pixels in the upper half, even though its bounds are centered.
        assert!(!front.half_visible([0., 0., 1., 0.5]));
        assert!(front.half_visible([0., 0.5, 1., 1.]));
        let shifted = check(
            &scene,
            View {
                pan: Vec2::new(0.42, 0.),
                zoom: 0.75,
                ..view
            },
        );
        assert!(!shifted.half_visible([0., 0., 0.5, 1.]));
        assert!(shifted.half_visible([0.5, 0., 1., 1.]));
        let behind = check(
            &scene,
            View {
                yaw: std::f32::consts::PI,
                ..view
            },
        );
        assert!(!behind.half_visible(full));
        scene.materials[0].alpha = Alpha::Mask;
        assert!(check(&scene, view).half_visible(full)); // back triangle visible
        scene.parts.truncate(1);
        assert!(!check(&scene, view).half_visible(full)); // grid only
        scene.materials[0].alpha = Alpha::Blend;
        assert!(!check(&scene, view).half_visible(full)); // fully transparent
        scene.materials[0].base.w = 0.45;
        assert!(check(&scene, view).half_visible(full)); // visible blend, no depth write
    }

    #[test]
    fn depth_and_cutout_do_not_show_hidden_triangles() {
        let (mut scene, view) = review_fixture();
        let col = render(&scene, view, 64, 64).get_pixel(32, 32).0;
        assert!(col[2] > col[0]);
        let center = Vec2::new(32., 32.);
        let front = pick(&scene, view, 64, 64, center).unwrap();
        assert_eq!(front.primitive, 0);
        assert!(pin_pixel(&scene, view, 64, 64, front).is_some());
        assert!(pick(&scene, view, 64, 64, Vec2::ZERO).is_none());
        let back = View {
            yaw: std::f32::consts::PI,
            ..view
        };
        assert!(pin_pixel(&scene, back, 64, 64, front).is_none());
        assert!(pick(&scene, back, 64, 64, center).is_none());
        scene.materials[0].two_sided = true;
        scene.materials[1].two_sided = true;
        let rear = pick(&scene, back, 64, 64, center).unwrap();
        assert_eq!(rear.primitive, 1);
        assert!(pin_pixel(&scene, back, 64, 64, front).is_none());
        assert!(pin_pixel(&scene, back, 64, 64, rear).is_some());
        scene.materials[0].alpha = Alpha::Mask;
        let col = render(&scene, view, 64, 64).get_pixel(32, 32).0;
        assert!(col[0] > col[2]);
        assert_eq!(pick(&scene, view, 64, 64, center).unwrap().primitive, 1);
        assert!(pin_pixel(&scene, view, 64, 64, front).is_none());
        assert!(pin_pixel(&scene, view, 64, 64, rear).is_some());
        let mut malformed = rear;
        malformed.world[0] += 1.0;
        assert!(pin_pixel(&scene, view, 64, 64, malformed).is_none());
    }
}
