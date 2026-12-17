use std::{
    io::{self, BufRead},
    path::Path,
};

#[derive(Clone, Copy, Debug)]
pub struct V(pub f32, pub f32, pub f32);
impl V {
    fn sub(self, v: V) -> V {
        V(self.0 - v.0, self.1 - v.1, self.2 - v.2)
    }
    fn cross(self, v: V) -> V {
        V(
            self.1 * v.2 - self.2 * v.1,
            self.2 * v.0 - self.0 * v.2,
            self.0 * v.1 - self.1 * v.0,
        )
    }
    fn dot(self, v: V) -> f32 {
        self.0 * v.0 + self.1 * v.1 + self.2 * v.2
    }
}
pub type Tri = [V; 3];
pub struct Mesh {
    pub tris: Vec<Tri>,
    pub name: String,
}

fn brick(tris: &mut Vec<Tri>, a: [[f32; 2]; 4], d: f32, z: f32) {
    let v: Vec<_> = [-1., 1.]
        .into_iter()
        .flat_map(|s| a.map(|[x, y]| V(x, y, z + s * d / 2.)))
        .collect();
    for [a, b, c, d] in [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ] {
        tris.push([v[a], v[b], v[c]]);
        tris.push([v[a], v[c], v[d]]);
    }
}
fn block(tris: &mut Vec<Tri>, x: f32, y: f32, w: f32, h: f32, d: f32) {
    brick(
        tris,
        [
            [x - w / 2., y],
            [x + w / 2., y],
            [x + w / 2., y + h],
            [x - w / 2., y + h],
        ],
        d,
        0.,
    );
}
pub fn demo_arch() -> Mesh {
    let mut tris = Vec::new();
    for s in [-1., 1.] {
        block(&mut tris, s * 1.58, 0., 0.95, 0.19, 1.12);
        block(&mut tris, s * 1.58, 0.21, 0.82, 0.17, 0.96);
        for layer in 0..6 {
            block(
                &mut tris,
                s * 1.58 + 0.026 * (layer as f32 * 2.0).sin(),
                0.405 + layer as f32 * 0.252,
                0.64 - 0.017 * (layer as f32).cos(),
                0.235,
                0.74,
            );
        }
        block(&mut tris, s * 1.58, 1.94, 0.81, 0.12, 0.91);
    }
    // Pointed arch: each half is a finite-width series of stone voussoirs,
    // built as closed solids rather than a flat illustration.
    for s in [-1., 1.] {
        for i in 0..11 {
            let at = |t: f32, outer: bool| {
                let a = t * std::f32::consts::FRAC_PI_2;
                let (w, h) = if outer { (1.90, 2.38) } else { (1.27, 1.88) };
                [s * w * a.cos(), 2.06 + h * a.sin()]
            };
            let lo = i as f32 / 11. + 0.006;
            let hi = (i + 1) as f32 / 11. - 0.006;
            let mut contour = [at(lo, false), at(lo, true), at(hi, true), at(hi, false)];
            if s < 0. {
                contour.reverse();
            }
            brick(&mut tris, contour, 0.76, 0.);
        }
    }
    block(&mut tris, 0., 4.18, 0.34, 0.31, 0.86);
    block(&mut tris, 0., 4.5, 0.22, 0.16, 0.78);
    normalize(&mut tris);
    Mesh {
        tris,
        name: "Ruined Gate".into(),
    }
}
fn normalize(tris: &mut [Tri]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for V(x, y, z) in tris.iter().flatten().copied() {
        for (i, p) in [x, y, z].into_iter().enumerate() {
            lo[i] = lo[i].min(p);
            hi[i] = hi[i].max(p);
        }
    }
    // Calculate in f64 so extreme imported coordinates cannot overflow.
    let mut c = [0.0; 3];
    for i in 0..3 {
        c[i] = (f64::from(lo[i]) + f64::from(hi[i])) * 0.5;
    }
    let extent = (0..3)
        .map(|i| f64::from(hi[i]) - f64::from(lo[i]))
        .fold(0., f64::max)
        .max(0.000001);
    for V(x, y, z) in tris.iter_mut().flatten() {
        for (i, p) in [x, y, z].into_iter().enumerate() {
            *p = ((f64::from(*p) - c[i]) * 2. / extent) as f32;
        }
    }
}

pub fn load_obj(path: &Path) -> Result<Mesh, String> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("obj"))
    {
        return Err("This preview accepts local Wavefront OBJ geometry only.".into());
    }
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 12 * 1024 * 1024 {
        return Err("Choose a regular OBJ file under 12 MiB.".into());
    }
    parse(
        io::BufReader::new(f),
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    )
}
fn parse(input: impl BufRead, name: String) -> Result<Mesh, String> {
    let mut vertices = Vec::new();
    let mut tris = Vec::new();
    for (line_no, line) in input.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        let mut words = line
            .split('#')
            .next()
            .unwrap_or("")
            .split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let mut a = [0.; 3];
                for p in &mut a {
                    *p = words
                        .next()
                        .and_then(|v| v.parse::<f32>().ok())
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| format!("Invalid vertex on line {}.", line_no + 1))?;
                }
                if vertices.len() >= 100_000 {
                    return Err("Preview limit: 100,000 vertices.".into());
                }
                vertices.push(V(a[0], a[1], a[2]));
            }
            Some("f") => {
                let mut face = Vec::new();
                for token in words {
                    let i = token
                        .split('/')
                        .next()
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(0);
                    let n = vertices.len() as i64;
                    let k = if i < 0 { n + i } else { i - 1 };
                    if i == 0 || k < 0 || k >= n {
                        return Err(format!("Invalid face index on line {}.", line_no + 1));
                    }
                    if face.len() >= 1024 {
                        return Err("Preview limit: 1024 vertices per face.".into());
                    }
                    face.push(vertices[k as usize]);
                }
                if face.len() < 3 {
                    return Err(format!("Invalid face on line {}.", line_no + 1));
                }
                for pair in face[1..].windows(2) {
                    if tris.len() >= 25_000 {
                        return Err("Preview limit: 25,000 triangles.".into());
                    }
                    tris.push([face[0], pair[0], pair[1]]);
                }
            }
            _ => {}
        }
    }
    if tris.is_empty() {
        return Err("The OBJ has no polygon faces.".into());
    }
    normalize(&mut tris);
    Ok(Mesh { tris, name })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Camera {
    Front,
    Side,
    Left,
    Back,
    Top,
    Orbit,
}
impl Camera {
    pub fn label(self) -> &'static str {
        match self {
            Self::Front => "Front",
            Self::Side => "Right",
            Self::Left => "Left",
            Self::Back => "Back",
            Self::Top => "Top",
            Self::Orbit => "Orbit",
        }
    }
    pub fn angles(self, orbit_yaw: f32, orbit_pitch: f32) -> (f32, f32) {
        use std::f32::consts::{FRAC_PI_2, PI};
        match self {
            Self::Front => (0., 0.),
            Self::Side => (FRAC_PI_2, 0.),
            Self::Left => (-FRAC_PI_2, 0.),
            Self::Back => (PI, 0.),
            Self::Top => (0., FRAC_PI_2),
            Self::Orbit => (orbit_yaw, orbit_pitch),
        }
    }

    fn transform(self, V(x, y, z): V, orbit_angle: f32) -> V {
        let (yaw, pitch) = self.angles(orbit_angle, 10_f32.to_radians());
        let (sy, cy) = yaw.sin_cos();
        let k = z * cy - x * sy;
        let (sp, cp) = if self == Self::Orbit { (0.173, 0.985) } else { pitch.sin_cos() };
        V(x * cy + z * sy, y * cp - k * sp, y * sp + k * cp)
    }
}
pub struct Face {
    pub xy: [[f32; 2]; 3],
    pub z: f32,
    pub tone: u32,
}
pub fn project(mesh: &Mesh, camera: Camera, angle: f32) -> Vec<Face> {
    let light = V(0.34, 0.65, 0.68);
    let mut faces: Vec<_> = mesh
        .tris
        .iter()
        .filter_map(|t| {
            let [a, b, c] = t.map(|v| camera.transform(v, angle));
            let n = b.sub(a).cross(c.sub(a));
            let length = n.dot(n).sqrt();
            if length < 1e-9_f32 || n.2.abs() < 1e-9_f32 {
                return None;
            }
            let sign = n.2.signum();
            let lum = (n.dot(light) * sign / length).clamp(0., 1.);
            let y = if camera == Camera::Orbit { 0.016 } else { 0. };
            Some(Face {
                xy: [[a.0, a.1 + y], [b.0, b.1 + y], [c.0, c.1 + y]],
                z: (a.2 + b.2 + c.2) / 3.,
                tone: (50. + 132. * lum) as u32 * 0x010101,
            })
        })
        .collect();
    faces.sort_unstable_by(|a, b| a.z.total_cmp(&b.z));
    faces
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn obj_parses_quads_and_relative_indices() {
        let data = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf -4/-1 -3/-1 -2/-1 -1/-1\n";
        assert_eq!(parse(&data[..], "test".into()).unwrap().tris.len(), 2);
    }
    #[test]
    fn rejects_invalid_and_empty_models() {
        for data in [
            "",
            "v inf 0 0",
            "v 0 0 0\nf 1 1 2",
            "v 0 0 0\nf 1 1 -9223372036854775808",
            "v 0 0 0\nf -0 1 1",
        ] {
            assert!(parse(data.as_bytes(), "bad".into()).is_err());
        }
    }
    #[test]
    fn demo_projects_differently_at_each_axis() {
        let m = demo_arch();
        let f = project(&m, Camera::Front, 0.);
        let s = project(&m, Camera::Side, 0.);
        assert!(!f.is_empty() && !s.is_empty());
        assert_ne!(f[0].xy, s[0].xy);
        assert!(f.windows(2).all(|a| a[0].z <= a[1].z));
    }
}


#[test]
fn camera_presets_show_distinct_sides_and_true_top() {
    fn close(actual: V, expected: V) {
        assert!((actual.0 - expected.0).abs() < 1e-5);
        assert!((actual.1 - expected.1).abs() < 1e-5);
        assert!((actual.2 - expected.2).abs() < 1e-5);
    }
    let p = V(2., 3., 5.);
    for (camera, expected) in [
        (Camera::Front, V(2., 3., 5.)),
        (Camera::Side, V(5., 3., -2.)),
        (Camera::Left, V(-5., 3., 2.)),
        (Camera::Back, V(-2., 3., -5.)),
        (Camera::Top, V(2., -5., 3.)),
    ] {
        close(camera.transform(p, 0.3), expected);
        close(camera.transform(p, 2.9), expected);
    }
}
