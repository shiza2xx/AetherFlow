//! Bounded geometry-only Wavefront OBJ reader for a caller-supplied byte buffer.
//! No path resolution, MTL reads, shell actions, or external dependencies.
use crate::glb::{Alpha, Material, Primitive, Scene, Vertex};
use glam::{DVec2, DVec3, Vec2, Vec3, Vec4};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const MAX_BYTES: u64 = 64 << 20;
const MAX_RECORDS: usize = 750_000;
const MAX_TRIANGLES: usize = 350_000;
const MAX_GROUPS: usize = 512;
const MAX_CORNERS: usize = 64;

type R<T> = Result<T, String>;

pub struct ResultObj {
    pub scene: Scene,
    pub group_triangles: Vec<usize>,
    pub declared_materials: Vec<String>,
    pub ignored_library_records: usize,
    pub source_vertices: usize,
    pub source_uvs: usize,
    pub source_normals: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Corner {
    v: usize,
    uv: Option<usize>,
    normal: Option<usize>,
}
struct Face {
    corners: Vec<Corner>,
    triangles: Vec<[usize; 3]>,
    normal: Vec3,
    smooth: Option<u32>,
    group: usize,
}

fn number(s: &str) -> R<f32> {
    let n = s
        .parse::<f32>()
        .map_err(|_| "Invalid numeric geometry field.")?;
    if !n.is_finite() || n.abs() > 1e8 {
        return Err("OBJ geometry value is non-finite or out of range.".into());
    }
    Ok(n)
}
fn index(s: &str, len: usize) -> R<usize> {
    let n = s
        .parse::<i64>()
        .map_err(|_| "Invalid OBJ vertex/UV/normal index.")?;
    let i = if n > 0 {
        n - 1
    } else if n < 0 {
        (len as i64) + n
    } else {
        -1
    };
    if i < 0 || i >= len as i64 {
        return Err(
            "OBJ indices must be nonzero and refer to an earlier vertex, UV or normal.".into(),
        );
    }
    Ok(i as usize)
}
fn corner(s: &str, v: usize, uv: usize, n: usize) -> R<Corner> {
    let mut fields = s.split('/');
    let v = index(fields.next().unwrap_or_default(), v)?;
    let uv = fields
        .next()
        .map(|x| {
            if x.is_empty() {
                Ok(None)
            } else {
                index(x, uv).map(Some)
            }
        })
        .transpose()?
        .flatten();
    let normal = fields
        .next()
        .map(|x| {
            if x.is_empty() {
                Err("Empty OBJ normal index.".into())
            } else {
                index(x, n)
            }
        })
        .transpose()?;
    if fields.next().is_some() || (s.ends_with('/') && normal.is_none()) {
        return Err("Malformed OBJ face corner.".into());
    }
    Ok(Corner { v, uv, normal })
}
fn label(s: &str) -> R<String> {
    if s.chars().count() > 80 || s.chars().any(char::is_control) {
        return Err(
            "OBJ object, group or material name is too long or contains a control character."
                .into(),
        );
    }
    Ok(s.into())
}
fn area(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    (b - a).perp_dot(c - a)
}

fn triangulate(c: &[Corner], v: &[Vec3]) -> R<(Vec<[usize; 3]>, Vec3)> {
    let base = v[c[0].v].as_dvec3();
    let pts: Vec<_> = c.iter().map(|p| v[p.v].as_dvec3() - base).collect();
    let span = pts.iter().map(|p| p.length()).fold(0., f64::max);
    if span <= 1e-9 {
        return Err("OBJ contains a zero-area face.".into());
    }
    let eps = span * span * 1e-10;
    let mut raw = DVec3::ZERO;
    for i in 0..pts.len() {
        raw += pts[i].cross(pts[(i + 1) % pts.len()]);
    }
    if raw.length() <= eps {
        return Err("OBJ contains a degenerate or self-intersecting face.".into());
    }
    let normal = raw.normalize();
    if pts.iter().any(|p| p.dot(normal).abs() > span * 1e-4) {
        return Err("A non-planar OBJ polygon needs to be triangulated before viewing.".into());
    }
    if c.len() == 3 {
        return Ok((vec![[0, 1, 2]], normal.as_vec3()));
    }
    let axis = normal.abs().max_position();
    let p: Vec<_> = pts
        .iter()
        .map(|p| match axis {
            0 => DVec2::new(p.y, p.z),
            1 => DVec2::new(p.z, p.x),
            _ => DVec2::new(p.x, p.y),
        })
        .collect();
    let orient = normal[axis].signum();
    let exists = |x: DVec2, y: DVec2, z: DVec2| {
        z.cmpge(x.min(y) - DVec2::splat(span * 1e-9)).all()
            && z.cmple(x.max(y) + DVec2::splat(span * 1e-9)).all()
    };
    for i in 0..p.len() {
        let i2 = (i + 1) % p.len();
        if p[i].distance(p[i2]) <= span * 1e-9 {
            return Err("OBJ face has a repeated corner.".into());
        }
        for j in i + 1..p.len() {
            let j2 = (j + 1) % p.len();
            if i2 == j || j2 == i {
                continue;
            }
            let [a, b, c, d] = [p[i], p[i2], p[j], p[j2]];
            let [ac, ad, ca, cb] = [area(a, b, c), area(a, b, d), area(c, d, a), area(c, d, b)];
            let crossed = (ac > eps && ad < -eps || ac < -eps && ad > eps)
                && (ca > eps && cb < -eps || ca < -eps && cb > eps);
            if crossed
                || (ac.abs() <= eps && exists(a, b, c))
                || (ad.abs() <= eps && exists(a, b, d))
                || (ca.abs() <= eps && exists(c, d, a))
                || (cb.abs() <= eps && exists(c, d, b))
            {
                return Err("OBJ face boundary crosses or touches itself.".into());
            }
        }
    }
    let mut left: Vec<_> = (0..p.len()).collect();
    let mut triangles = Vec::new();
    while left.len() > 3 {
        let ear = (0..left.len()).find_map(|i| {
            let a = left[(i + left.len() - 1) % left.len()];
            let b = left[i];
            let c = left[(i + 1) % left.len()];
            if orient * area(p[a], p[b], p[c]) <= eps {
                return None;
            }
            let covered = left.iter().copied().any(|d| {
                d != a
                    && d != b
                    && d != c
                    && orient * area(p[a], p[b], p[d]) >= -eps
                    && orient * area(p[b], p[c], p[d]) >= -eps
                    && orient * area(p[c], p[a], p[d]) >= -eps
            });
            (!covered).then_some((i, [a, b, c]))
        });
        let Some((i, t)) = ear else {
            return Err("OBJ polygon needs triangulation before viewing.".into());
        };
        triangles.push(t);
        left.remove(i);
    }
    if orient * area(p[left[0]], p[left[1]], p[left[2]]) <= eps {
        return Err("OBJ polygon collapses at its final triangle.".into());
    }
    triangles.push([left[0], left[1], left[2]]);
    Ok((triangles, normal.as_vec3()))
}

fn command(state: &mut Parse, left: &str, line: usize) -> R<()> {
    let head = left.split_whitespace().next().unwrap();
    let tail = left[head.len()..].trim();
    let values = tail.split_whitespace();
    let tiny = |m: &str| format!("Line {line}: {m}");
    match head {
        "v" | "vt" | "vn" => {
            let x = values.map(number).collect::<R<Vec<_>>>()?;
            match (head, x.as_slice()) {
                ("v", [a, b, c]) | ("v", [a, b, c, 1.]) => {
                    state.vertices.push(Vec3::new(*a, *b, *c))
                }
                ("vt", [u]) => state.uvs.push(Vec2::new(*u, 0.)),
                ("vt", [u, v]) | ("vt", [u, v, 0.]) => state.uvs.push(Vec2::new(*u, *v)),
                ("vn", [a, b, c]) => {
                    let n = Vec3::new(*a, *b, *c).normalize_or_zero();
                    if n == Vec3::ZERO {
                        return Err(tiny("OBJ normal has zero length."));
                    }
                    state.normals.push(n);
                }
                _ => {
                    return Err(tiny(
                        "Use 3D positions, 1D/2D texture coordinates and 3D normals.",
                    ));
                }
            }
            if [state.vertices.len(), state.uvs.len(), state.normals.len()]
                .iter()
                .any(|&x| x > MAX_RECORDS)
            {
                return Err("OBJ vertex, UV or normal limit exceeded.".into());
            }
        }
        "f" => {
            let mut corners = Vec::with_capacity(4);
            for s in values {
                if corners.len() >= MAX_CORNERS {
                    return Err(tiny("Faces are limited to 64 corners."));
                }
                corners.push(corner(
                    s,
                    state.vertices.len(),
                    state.uvs.len(),
                    state.normals.len(),
                )?);
            }
            if corners.len() < 3 {
                return Err(tiny("OBJ face needs at least three corners."));
            }
            let (triangles, normal) =
                triangulate(&corners, &state.vertices).map_err(|e| tiny(&e))?;
            state.triangles += triangles.len();
            if state.triangles > MAX_TRIANGLES {
                return Err("OBJ exceeds the 350,000 triangle viewer limit.".into());
            }
            let key = (state.object.clone(), state.group.clone());
            let group = if let Some(&known) = state.groups.get(&key) {
                known
            } else {
                if state.groups.len() >= MAX_GROUPS {
                    return Err("Too many OBJ object/group combinations.".into());
                }
                let id = state.groups.len();
                let name = match (&key.0[..], &key.1[..]) {
                    ("", "") => "Default".into(),
                    ("", g) => g.into(),
                    (o, "") => o.into(),
                    (o, g) => format!("{o} / {g}"),
                };
                state.names.push(name);
                state.groups.insert(key, id);
                id
            };
            state.faces.push(Face {
                corners,
                triangles,
                normal,
                smooth: state.smooth,
                group,
            });
        }
        "o" => state.object = label(tail)?,
        "g" => state.group = label(&values.collect::<Vec<_>>().join(" "))?,
        "s" => {
            state.smooth = match tail {
                "off" | "0" => None,
                "on" => Some(1),
                x => Some(
                    x.parse::<u32>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or(tiny("Invalid OBJ smoothing group."))?,
                ),
            }
        }
        "mtllib" => state.ignored_libraries += 1, // Untrusted tokens are never used as paths.
        "usemtl" => {
            if !tail.is_empty() {
                state.materials.insert(label(tail)?);
            }
            if state.materials.len() > MAX_GROUPS {
                return Err("Too many declared OBJ materials.".into());
            }
        }
        _ => {
            return Err(tiny(
                "Unsupported OBJ statement. Only polygon meshes are accepted; external commands and files are not opened.",
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Parse {
    vertices: Vec<Vec3>,
    uvs: Vec<Vec2>,
    normals: Vec<Vec3>,
    faces: Vec<Face>,
    triangles: usize,
    object: String,
    group: String,
    smooth: Option<u32>,
    groups: BTreeMap<(String, String), usize>,
    names: Vec<String>,
    materials: BTreeSet<String>,
    ignored_libraries: usize,
}

pub fn parse(name: String, bytes: Vec<u8>) -> R<ResultObj> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err("OBJ exceeds the 64 MiB limit.".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "OBJ must be plain UTF-8 text.")?;
    let mut state = Parse::default();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        if i >= 1_500_000 || line.len() > 8192 {
            return Err("OBJ line count or length limit exceeded.".into());
        }
        let left = line.split('#').next().unwrap_or("").trim();
        if left.is_empty() {
            continue;
        }
        if left.chars().any(|c| c.is_control() && c != '\t') || left.ends_with('\\') {
            return Err(format!(
                "Line {}: unsupported control character or line continuation.",
                i + 1
            ));
        }
        command(&mut state, left, i + 1)?;
    }
    if state.triangles == 0 {
        return Err("OBJ has no visible polygon geometry.".into());
    }
    let mut smooth = BTreeMap::<(u32, usize), Vec3>::new();
    for face in &state.faces {
        if let Some(s) = face.smooth {
            for c in &face.corners {
                *smooth.entry((s, c.v)).or_default() += face.normal;
            }
        }
    }
    let mut parts: Vec<_> = state
        .names
        .iter()
        .map(|_| Primitive {
            owner: None,
            verts: vec![],
            tris: vec![],
            mat: 0,
        })
        .collect();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for f in state.faces {
        let p = &mut parts[f.group];
        let offset = p.verts.len() as u32;
        for c in &f.corners {
            let pos = state.vertices[c.v];
            min = min.min(pos);
            max = max.max(pos);
            let normal = c.normal.map(|n| state.normals[n]).unwrap_or_else(|| {
                f.smooth
                    .and_then(|s| smooth.get(&(s, c.v)))
                    .map(|x| x.normalize_or(f.normal))
                    .unwrap_or(f.normal)
            });
            p.verts.push(Vertex {
                pos,
                normal,
                tangent: Vec4::ZERO,
                uv: c.uv.map(|i| state.uvs[i]).unwrap_or(Vec2::ZERO),
                color: Vec4::ONE,
            });
        }
        p.tris.extend(
            f.triangles
                .into_iter()
                .map(|t| t.map(|i| offset + i as u32)),
        );
    }
    let group_triangles = parts.iter().map(|p| p.tris.len()).collect();
    let scene = Scene {
        name,
        parts,
        materials: vec![Material {
            base: Vec4::new(0.63, 0.65, 0.68, 1.),
            albedo: None,
            normal: None,
            mr: None,
            occlusion: None,
            emissive: None,
            emission: Vec3::ZERO,
            metallic: 0.,
            roughness: 0.72,
            alpha: Alpha::Opaque,
            cutoff: 0.5,
            two_sided: false,
        }],
        images: vec![],
        image_keys: vec![],
        nodes: state.names,
        triangles: state.triangles,
        bones: 0,
        min,
        max,
        bytes: Arc::new(bytes),
    };
    Ok(ResultObj {
        scene,
        group_triangles,
        declared_materials: state.materials.into_iter().collect(),
        ignored_library_records: state.ignored_libraries,
        source_vertices: state.vertices.len(),
        source_uvs: state.uvs.len(),
        source_normals: state.normals.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mesh(input: &str) -> R<ResultObj> {
        parse("proof.obj".into(), input.as_bytes().to_vec())
    }

    #[test]
    fn native_obj_preserves_group_uv_normals_and_negative_corner_indices() {
        let v = "mtllib ../../private/outside.mtl\n\
               o Gate\ng Iron Painted\nusemtl Color Only\n\
               v 0 0 0\nv 2 0 0\nv 2 2 0\nv 1 1 0\nv 0 2 0\n\
               vt .125 .75\nvt 1 .75\nvt 1 1\nvt .5 .5\nvt 0 1\nvn 0 0 2\n\
               f -5/-5/1 -4/-4/1 -3/-3/1 -2/-2/1 -1/-1/1\n\
               g Rear\nf 1//1 2//1 4//1\n";
        let a = mesh(v).unwrap();
        assert_eq!(
            (a.source_vertices, a.source_uvs, a.source_normals),
            (5, 5, 1)
        );
        assert_eq!(a.ignored_library_records, 1);
        assert_eq!(a.declared_materials, ["Color Only"]);
        assert_eq!(a.scene.nodes, ["Gate / Iron Painted", "Gate / Rear"]);
        assert_eq!(a.group_triangles, [3, 1]);
        assert_eq!(a.scene.parts[0].verts[0].uv, Vec2::new(0.125, 0.75));
        assert_eq!(a.scene.parts[0].verts[0].normal, Vec3::Z);
        let area: f32 = a.scene.parts[0]
            .tris
            .iter()
            .map(|tri| {
                let [a, b, c] = tri.map(|k| a.scene.parts[0].verts[k as usize].pos);
                (b - a).cross(c - a).z * 0.5
            })
            .sum();
        assert!((area - 3.0).abs() < 1e-5);
        assert_eq!(a.scene.images.len(), 0);
    }

    #[test]
    fn native_obj_rejects_program_directives_and_invalid_polygons_without_binding_dependencies() {
        let pre = "v 0 0 0\nv 1 1 0\nv 0 1 0\nv 1 0 0\n";
        for bad in [
            "call sibling.obj",
            "csh command",
            "f 1 2 0",
            "f 1 2 5",
            "f 1 2 3 4",
            "f 1 2 2",
            "f 1 2 -9223372036854775808",
            "f 1// 2// 3//",
        ] {
            assert!(mesh(&format!("{pre}{bad}")).is_err(), "{bad}");
        }
        let folding = "v 0 0 0\nv 1 0 0\nv 1 1 1\nv 0 1 0\nf 1 2 3 4";
        assert!(mesh(folding).err().unwrap().contains("non-planar"));
        assert!(mesh("v NaN 0 1\nf 1 2 3").is_err());
    }

    #[test]
    fn obj_preserves_hard_edges_and_smoothing_groups_for_generated_normals() {
        let pre = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\n";
        let soft = mesh(&format!("{pre}s 1\nf 1 2 3\nf 1 4 2\n")).unwrap();
        let v = &soft.scene.parts[0].verts;
        assert_eq!(v[0].normal, v[3].normal);
        assert!(v[0].normal.y > 0.6 && v[0].normal.z > 0.6);
        let hard = mesh(&format!("{pre}s off\nf 1 2 3\nf 1 4 2\n")).unwrap();
        assert_eq!(hard.scene.parts[0].verts[0].normal, Vec3::Z);
        assert_eq!(hard.scene.parts[0].verts[3].normal, Vec3::Y);
    }
}
