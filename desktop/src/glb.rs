//! Read-only, self-contained GLB preview. Keeps the exact imported bytes for export.
use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use gltf::{mesh::Mode, texture::WrappingMode};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Cursor, Read, Write},
    path::Path,
    sync::Arc,
};

pub(crate) const MAX_FILE: u64 = 384 * 1024 * 1024;
// One explicitly supplied local inbox GLB. Keep the independent native
// decoded geometry/texture budgets and the lower comparison budget.
pub(crate) const ASSET_INBOX_FILE: u64 = 128 * 1024 * 1024;
const MAX_VERTICES: usize = 1_500_000;
const MAX_TRIANGLES: usize = 750_000;
const MAX_TEXELS: u64 = 430_000_000;
// The two-model tool keeps narrower geometry and bounds new decoded
// textures across the whole pair. It can reuse already-open pixels by
// exact content without making a second allocation for a 4K map.
const COMPARE_VERTICES: usize = 500_000;
const COMPARE_TRIANGLES: usize = 200_000;
const COMPARE_NEW_TEXELS: u64 = 64 * 1024 * 1024;

pub(crate) struct ComparisonTextures {
    remaining: u64,
}

impl ComparisonTextures {
    pub(crate) fn new() -> Self {
        Self { remaining: COMPARE_NEW_TEXELS }
    }

    fn reserve(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.remaining = self.remaining.checked_sub(u64::from(width) * u64::from(height))
            .ok_or("Compare would decode too many new textures. Open Current or Candidate first, then compare the saved pair.")?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Alpha {
    Opaque,
    Mask,
    Blend,
}

#[derive(Clone, Copy)]
pub struct Tex {
    pub image: usize,
    pub wrap: [WrappingMode; 2],
}

#[derive(Clone)]
pub struct Material {
    pub base: Vec4,
    pub albedo: Option<Tex>,
    pub normal: Option<(Tex, f32)>,
    pub mr: Option<Tex>,
    pub occlusion: Option<(Tex, f32)>,
    pub emissive: Option<Tex>,
    pub emission: Vec3,
    pub metallic: f32,
    pub roughness: f32,
    pub alpha: Alpha,
    pub cutoff: f32,
    pub two_sided: bool,
}

impl Material {
    fn read(m: gltf::Material<'_>) -> Result<Self, String> {
        fn tex(t: gltf::Texture<'_>, set: u32) -> Result<Tex, String> {
            if set != 0 {
                return Err("GLB preview currently requires UV set 0.".into());
            }
            let s = t.sampler();
            Ok(Tex {
                image: t.source().index(),
                wrap: [s.wrap_s(), s.wrap_t()],
            })
        }
        let p = m.pbr_metallic_roughness();
        let info = |i: gltf::texture::Info<'_>| tex(i.texture(), i.tex_coord());
        Ok(Self {
            base: Vec4::from_array(p.base_color_factor()),
            albedo: p.base_color_texture().map(info).transpose()?,
            normal: m
                .normal_texture()
                .map(|n| tex(n.texture(), n.tex_coord()).map(|t| (t, n.scale())))
                .transpose()?,
            mr: p.metallic_roughness_texture().map(info).transpose()?,
            occlusion: m
                .occlusion_texture()
                .map(|o| tex(o.texture(), o.tex_coord()).map(|t| (t, o.strength())))
                .transpose()?,
            emissive: m.emissive_texture().map(info).transpose()?,
            emission: Vec3::from_array(m.emissive_factor()),
            metallic: p.metallic_factor(),
            roughness: p.roughness_factor(),
            alpha: match m.alpha_mode() {
                gltf::material::AlphaMode::Opaque => Alpha::Opaque,
                gltf::material::AlphaMode::Mask => Alpha::Mask,
                gltf::material::AlphaMode::Blend => Alpha::Blend,
            },
            cutoff: m.alpha_cutoff().unwrap_or(0.5),
            two_sided: m.double_sided(),
        })
    }
}

#[derive(Clone, Copy)]
pub struct Vertex {
    pub pos: Vec3,
    pub normal: Vec3,
    pub tangent: Vec4,
    pub uv: Vec2,
    pub color: Vec4,
}

#[derive(Clone)]
pub struct Primitive {
    pub owner: Option<(usize, Arc<str>)>,
    pub verts: Vec<Vertex>,
    pub tris: Vec<[u32; 3]>,
    pub mat: usize,
}

#[derive(Clone)]
pub struct Scene {
    pub name: String,
    pub parts: Vec<Primitive>,
    pub materials: Vec<Material>,
    pub images: Vec<Arc<image::RgbaImage>>,
    pub image_keys: Vec<[u8; 32]>,
    pub nodes: Vec<String>,
    pub triangles: usize,
    pub bones: usize,
    pub min: Vec3,
    pub max: Vec3,
    pub bytes: Arc<Vec<u8>>,
}

#[cfg(test)]
pub fn load(path: &Path) -> Result<Scene, String> {
    load_reusing(path, None)
}

pub fn load_reusing(path: &Path, reuse: Option<&Scene>) -> Result<Scene, String> {
    let source = fs::canonicalize(path).map_err(|e| format!("Cannot locate GLB: {e}"))?;
    let stream = File::open(&source).map_err(|e| format!("Cannot open GLB: {e}"))?;
    load_stream(source, stream, reuse)
}

/// Decode an already opened descriptor; scoped callers need not reopen an untrusted path.
pub fn load_stream(
    source: std::path::PathBuf,
    stream: File,
    reuse: Option<&Scene>,
) -> Result<Scene, String> {
    load_checked_stream(source, stream, reuse, None)
}

pub(crate) fn load_verified_stream(
    source: std::path::PathBuf,
    stream: File,
    sha256: &str,
) -> Result<Scene, String> {
    load_checked_stream(source, stream, None, Some(sha256))
}

/// Native staged GLB: the previously budgeted length must still match,
/// and the exact encoded bytes must match before invoking the scene parser.
pub(crate) fn load_sized_verified_stream(
    source: std::path::PathBuf,
    stream: File,
    size: u64,
    sha: &str,
) -> Result<Scene, String> {
    parse_staged_bytes(source, sized_verified_bytes(stream, size, sha)?)
}

pub(crate) fn load_comparison_stream(
    source: std::path::PathBuf,
    stream: File,
    size: u64,
    sha: &str,
    reuse: [Option<&Scene>; 2],
    textures: &mut ComparisonTextures,
) -> Result<Scene, String> {
    let bytes = sized_verified_bytes(stream, size, sha)?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(||
        parse_reusing(source, bytes, reuse, Some(textures))))
        .map_err(|_| "Invalid GLB data.".to_string())?
}

pub(crate) fn sized_verified_bytes(stream: File, size: u64, sha: &str) -> Result<Vec<u8>, String> {
    let metadata = stream
        .metadata()
        .map_err(|_| "Cannot inspect staged GLB.")?;
    if !metadata.is_file() || size == 0 || size > MAX_FILE || metadata.len() != size {
        return Err("Staged GLB size changed or exceeds its limit.".into());
    }
    let mut bytes = Vec::with_capacity((size + 1) as usize);
    stream
        .take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read staged GLB.")?;
    if bytes.len() as u64 != size || format!("{:x}", Sha256::digest(&bytes)) != sha {
        return Err("Staged GLB SHA-256 or size does not match.".into());
    }
    Ok(bytes)
}

pub(crate) fn parse_staged_bytes(
    source: std::path::PathBuf,
    bytes: Vec<u8>,
) -> Result<Scene, String> {
    std::panic::catch_unwind(|| parse_reusing(source, bytes, [None,None], None))
        .map_err(|_| "Invalid GLB data.".to_string())?
}

fn load_checked_stream(
    source: std::path::PathBuf,
    stream: File,
    reuse: Option<&Scene>,
    expected: Option<&str>,
) -> Result<Scene, String> {
    let m = stream
        .metadata()
        .map_err(|e| format!("Cannot inspect GLB: {e}"))?;
    if !m.is_file() || m.len() > MAX_FILE {
        return Err("Select a regular GLB under 384 MiB.".into());
    }
    let mut bytes = Vec::new();
    stream
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read GLB: {e}"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("GLB exceeded the file size limit.".into());
    }
    if expected.is_some_and(|sha256| format!("{:x}", Sha256::digest(&bytes)) != sha256) {
        return Err("Stored GLB does not match the requested revision SHA-256.".into());
    }
    std::panic::catch_unwind(|| parse_reusing(source, bytes, [reuse,None], None))
        .map_err(|_| "Invalid GLB data.".to_string())?
}

#[cfg(test)]
fn parse(source: std::path::PathBuf, bytes: Vec<u8>) -> Result<Scene, String> {
    parse_reusing(source, bytes, [None,None], None)
}

fn parse_reusing(
    source: std::path::PathBuf,
    bytes: Vec<u8>,
    reuse: [Option<&Scene>; 2],
    mut compare_textures: Option<&mut ComparisonTextures>,
) -> Result<Scene, String> {
    let comparison=compare_textures.is_some();
    let binary =
        gltf::binary::Glb::from_slice(&bytes).map_err(|e| format!("Invalid GLB container: {e}"))?;
    if binary.header.version != 2 || binary.header.length as usize != bytes.len() {
        return Err("Expected a complete glTF 2.0 binary file.".into());
    }
    let d = gltf::Gltf::from_slice(&binary.json)
        .map_err(|e| format!("Invalid or unsupported GLB: {e}"))?
        .document;
    let (max_vertices, max_triangles) = if comparison {
        (COMPARE_VERTICES, COMPARE_TRIANGLES)
    } else {
        (MAX_VERTICES, MAX_TRIANGLES)
    };
    let bin = binary.bin.as_deref().ok_or("GLB has no embedded buffer.")?;
    if d.buffers().len() != 1
        || d.buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin) || b.length() > bin.len())
    {
        return Err("Only self-contained GLB is supported.".into());
    }
    if d.nodes().len() > 8192
        || d.materials().len() > 512
        || d.images().len() > 128
        || d.views().len() > 32768
        || d.accessors().len() > 32768
    {
        return Err("GLB exceeds scene complexity limits.".into());
    }
    for v in d.views() {
        if v.offset()
            .checked_add(v.length())
            .is_none_or(|end| end > bin.len())
        {
            return Err("GLB buffer view is out of bounds.".into());
        }
    }
    for a in d.accessors() {
        if a.count() > MAX_TRIANGLES * 3 {
            return Err("GLB accessor is too large.".into());
        }
        if let Some(v) = a.view() {
            let stride = v.stride().unwrap_or(a.size());
            let end = a
                .count()
                .checked_sub(1)
                .and_then(|n| n.checked_mul(stride))
                .and_then(|n| n.checked_add(a.offset()))
                .and_then(|n| n.checked_add(a.size()));
            if stride < a.size() || end.is_none_or(|n| n > v.length()) {
                return Err("GLB accessor is out of bounds.".into());
            }
        }
        if let Some(s) = a.sparse() {
            let i = s.indices();
            let v = s.values();
            let stride = i.index_type().size();
            let count = s.count();
            let iv = i.view();
            let vv = v.view();
            let ibytes = count
                .checked_mul(stride)
                .and_then(|n| i.offset().checked_add(n));
            let vbytes = count
                .checked_mul(a.size())
                .and_then(|n| v.offset().checked_add(n));
            if count == 0
                || count > a.count()
                || iv.stride().is_some()
                || vv.stride().is_some()
                || ibytes.is_none_or(|n| n > iv.length())
                || vbytes.is_none_or(|n| n > vv.length())
            {
                return Err("Invalid GLB sparse accessor bounds.".into());
            }
            let raw = &bin[iv.offset() + i.offset()..iv.offset() + ibytes.unwrap()];
            let mut last = None;
            for x in raw.chunks_exact(stride) {
                let x = match stride {
                    1 => usize::from(x[0]),
                    2 => usize::from(u16::from_le_bytes(x.try_into().unwrap())),
                    _ => u32::from_le_bytes(x.try_into().unwrap()) as usize,
                };
                if x >= a.count() || last.is_some_and(|p| x <= p) {
                    return Err("Invalid GLB sparse indices.".into());
                }
                last = Some(x);
            }
        }
    }

    let mut materials = d
        .materials()
        .map(Material::read)
        .collect::<Result<Vec<_>, _>>()?;
    let default_material = materials.len();
    materials.push(Material {
        base: Vec4::ONE,
        albedo: None,
        normal: None,
        mr: None,
        occlusion: None,
        emissive: None,
        emission: Vec3::ZERO,
        metallic: 1.,
        roughness: 1.,
        alpha: Alpha::Opaque,
        cutoff: 0.5,
        two_sided: false,
    });

    let scene = d
        .default_scene()
        .or_else(|| d.scenes().next())
        .ok_or("GLB has no scene.")?;
    let mut matrices = vec![None; d.nodes().len()];
    let mut stack: Vec<_> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    stack.reverse();
    let mut selected = Vec::new();
    while let Some((n, parent)) = stack.pop() {
        let world = parent * Mat4::from_cols_array_2d(&n.transform().matrix());
        if !world.is_finite() || matrices[n.index()].replace(world).is_some() {
            return Err("Invalid GLB scene hierarchy.".into());
        }
        let at = stack.len();
        stack.extend(n.children().map(|c| (c, world)));
        stack[at..].reverse();
        selected.push(n);
    }
    let mut skins = vec![None; d.skins().len()];
    let mut joints = std::collections::BTreeSet::new();
    for n in &selected {
        let Some(skin) = n.skin() else { continue };
        if skins[skin.index()].is_some() {
            continue;
        }
        let s_joints: Vec<_> = skin.joints().collect();
        let ibm: Vec<_> = if let Some(inv) = skin.reader(|_| Some(bin)).read_inverse_bind_matrices()
        {
            inv.map(|m| Mat4::from_cols_array_2d(&m)).collect()
        } else {
            vec![Mat4::IDENTITY; s_joints.len()]
        };
        if ibm.len() != s_joints.len() || ibm.iter().any(|m| !m.is_finite()) {
            return Err("Invalid GLB skin matrices.".into());
        }
        let transforms = s_joints
            .into_iter()
            .zip(ibm)
            .map(|(node, inv)| {
                joints.insert(node.index());
                matrices[node.index()]
                    .map(|m| m * inv)
                    .ok_or("Skin joint is not part of the selected GLB scene.".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        skins[skin.index()] = Some(transforms);
    }
    let mut parts = Vec::new();
    let mut names = Vec::new();
    let (mut vertex_count, mut tri_count) = (0, 0);
    let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for n in selected {
        let Some(mesh) = n.mesh() else { continue };
        let world = matrices[n.index()].unwrap();
        let skin = n.skin().and_then(|s| skins[s.index()].as_deref());
        names.push(n.name().or(mesh.name()).unwrap_or("Mesh").safe_label());
        let owner = n
            .name()
            .filter(|name| name.len() <= 96)
            .map(|name| (n.index(), Arc::<str>::from(name)));
        for p in mesh.primitives() {
            if p.mode() != Mode::Triangles {
                return Err("GLB preview supports triangle meshes only.".into());
            }
            let reader = p.reader(|_| Some(bin));
            let positions = reader
                .read_positions()
                .ok_or("GLB primitive has no positions.")?;
            let count = positions.len();
            vertex_count += count;
            if vertex_count > max_vertices || parts.len() >= 4096 {
                return Err(if comparison {
                    "GLB exceeds the comparison geometry limit."
                } else {
                    "GLB exceeds geometry limits."
                }
                .into());
            }
            let mut verts: Vec<_> = positions
                .map(|v| Vertex {
                    pos: v.into(),
                    normal: Vec3::ZERO,
                    tangent: Vec4::ZERO,
                    uv: Vec2::ZERO,
                    color: Vec4::ONE,
                })
                .collect();
            let generated = reader.read_normals().is_none();
            if let Some(ns) = reader.read_normals() {
                if ns.len() != count {
                    return Err("Invalid GLB normal count.".into());
                }
                for (v, x) in verts.iter_mut().zip(ns) {
                    v.normal = x.into();
                }
            }
            if let Some(ts) = reader.read_tangents() {
                if ts.len() != count {
                    return Err("Invalid GLB tangent count.".into());
                }
                for (v, x) in verts.iter_mut().zip(ts) {
                    v.tangent = x.into();
                }
            }
            if let Some(us) = reader.read_tex_coords(0) {
                let us = us.into_f32();
                if us.len() != count {
                    return Err("Invalid GLB UV count.".into());
                }
                for (v, x) in verts.iter_mut().zip(us) {
                    v.uv = x.into();
                }
            }
            if let Some(cs) = reader.read_colors(0) {
                let cs = cs.into_rgba_f32();
                if cs.len() != count {
                    return Err("Invalid GLB vertex color count.".into());
                }
                for (v, x) in verts.iter_mut().zip(cs) {
                    v.color = x.into();
                }
            }
            let weights = n.weights().or_else(|| mesh.weights()).unwrap_or(&[]);
            for ((dp, dn, dt), w) in reader.read_morph_targets().zip(weights.iter().copied()) {
                if w == 0. {
                    continue;
                }
                if let Some(dp) = dp {
                    for (v, d) in verts.iter_mut().zip(dp) {
                        v.pos += Vec3::from_array(d) * w;
                    }
                }
                if let Some(dn) = dn {
                    for (v, d) in verts.iter_mut().zip(dn) {
                        v.normal += Vec3::from_array(d) * w;
                    }
                }
                if let Some(dt) = dt {
                    for (v, d) in verts.iter_mut().zip(dt) {
                        v.tangent += Vec3::from_array(d).extend(0.) * w;
                    }
                }
            }
            let mut trans = vec![world; count];
            if let Some(joints) = skin {
                let mut sums = vec![0.; count];
                trans.fill(Mat4::ZERO);
                for set in 0..8 {
                    match (reader.read_joints(set), reader.read_weights(set)) {
                        (None, None) if set > 0 => break,
                        (Some(j), Some(w)) => {
                            let j = j.into_u16();
                            let w = w.into_f32();
                            if j.len() != count || w.len() != count {
                                return Err("Invalid GLB skin weights.".into());
                            }
                            for (((index, weight), acc), sum) in
                                j.zip(w).zip(&mut trans).zip(&mut sums)
                            {
                                for (index, weight) in index.into_iter().zip(weight) {
                                    if weight > 0. {
                                        *acc += *joints
                                            .get(index as usize)
                                            .ok_or("GLB joint index out of bounds.")?
                                            * weight;
                                        *sum += weight;
                                    }
                                }
                            }
                        }
                        _ => return Err("GLB joint and weight attributes do not match.".into()),
                    }
                }
                for (m, sum) in trans.iter_mut().zip(sums) {
                    *m = if sum > 0. { *m * sum.recip() } else { world };
                }
            }
            for (v, m) in verts.iter_mut().zip(trans) {
                let basis = Mat3::from_mat4(m);
                v.pos = m.transform_point3(v.pos);
                v.normal = if basis.determinant().abs() > 1e-12 {
                    (basis.inverse().transpose() * v.normal).normalize_or_zero()
                } else {
                    Vec3::ZERO
                };
                v.tangent = (basis * v.tangent.truncate())
                    .normalize_or_zero()
                    .extend(v.tangent.w);
                if !(v.pos.is_finite()
                    && v.uv.is_finite()
                    && v.color.is_finite()
                    && v.normal.is_finite()
                    && v.tangent.is_finite())
                    || v.pos.abs().max_element() > 1e9
                {
                    return Err("GLB contains invalid vertex values.".into());
                }
                min = min.min(v.pos);
                max = max.max(v.pos);
            }
            let indices: Vec<_> = reader
                .read_indices()
                .map(|i| i.into_u32().collect())
                .unwrap_or_else(|| (0..count as u32).collect());
            if indices.len() % 3 != 0 || indices.iter().any(|&i| i as usize >= count) {
                return Err("Invalid GLB triangle indices.".into());
            }
            let mirrored = skin.is_none() && Mat3::from_mat4(world).determinant() < 0.;
            if mirrored {
                for v in &mut verts {
                    v.tangent.w = -v.tangent.w;
                }
            }
            let tris: Vec<_> = indices
                .chunks_exact(3)
                .map(|t| {
                    if mirrored {
                        [t[0], t[2], t[1]]
                    } else {
                        [t[0], t[1], t[2]]
                    }
                })
                .collect();
            tri_count += tris.len();
            if tri_count > max_triangles {
                return Err(if comparison {
                    "GLB has more than 200,000 triangles for comparison."
                } else {
                    "GLB has more than 750,000 triangles."
                }
                .into());
            }
            if generated {
                for &[a, b, c] in &tris {
                    let pa = verts[a as usize].pos;
                    let pb = verts[b as usize].pos;
                    let pc = verts[c as usize].pos;
                    let nn = (pb - pa).cross(pc - pa);
                    for i in [a, b, c] {
                        verts[i as usize].normal += nn;
                    }
                }
                for v in &mut verts {
                    v.normal = v.normal.normalize_or_zero();
                }
            }
            parts.push(Primitive {
                owner: owner.clone(),
                verts,
                tris,
                mat: p.material().index().unwrap_or(default_material),
            });
        }
    }
    if tri_count == 0 || !min.is_finite() || !max.is_finite() || (max - min).max_element() < 1e-7 {
        return Err("GLB has no visible triangle geometry.".into());
    }
    let mut images = Vec::<Arc<image::RgbaImage>>::new();
    let mut image_keys = Vec::new();
    let mut texels = 0;
    for i in d.images() {
        let gltf::image::Source::View { view, mime_type } = i.source() else {
            return Err("External GLB images are not supported.".into());
        };
        let format = match mime_type {
            "image/png" => image::ImageFormat::Png,
            "image/jpeg" => image::ImageFormat::Jpeg,
            _ => return Err(format!("Unsupported GLB texture: {mime_type}")),
        };
        let range = view.offset()..view.offset() + view.length();
        let data = &bin[range];
        // Include encoding in the key: an invalid texture cannot borrow a previous decode.
        let mut digest = Sha256::new();
        digest.update(mime_type.as_bytes());
        digest.update(data);
        let key: [u8; 32] = digest.finalize().into();
        let present = image_keys
            .iter()
            .position(|k| *k == key)
            .map(|i| images[i].clone())
            .or_else(|| {
                reuse.into_iter().flatten().find_map(|s| {
                    s.image_keys.iter().position(|k| *k == key).map(|i| s.images[i].clone())
                })
            });
        let im = if let Some(im) = present {
            im
        } else {
            let mut reader = image::ImageReader::with_format(Cursor::new(data), format);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(300 * 1024 * 1024);
            if let Some(budget)=compare_textures.as_deref_mut() {
                let mut probe=image::ImageReader::with_format(Cursor::new(data),format);
                probe.limits(limits.clone());
                let (w,h)=probe.into_dimensions().map_err(|e|format!("Cannot read GLB image size: {e}"))?;
                if w==0 || h==0 || w>8192 || h>8192 {
                    return Err("GLB texture dimensions exceed the comparison limit.".into());
                }
                budget.reserve(w,h)?;
            }
            reader.limits(limits);
            Arc::new(
                reader
                    .decode()
                    .map_err(|e| format!("Cannot decode GLB image: {e}"))?
                    .into_rgba8(),
            )
        };
        texels += u64::from(im.width()) * u64::from(im.height());
        if texels > MAX_TEXELS {
            return Err("GLB texture data exceeds the preview memory limit.".into());
        }
        images.push(im);
        image_keys.push(key);
    }
    let name = source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(Scene {
        name,
        parts,
        materials,
        images,
        image_keys,
        nodes: names,
        triangles: tri_count,
        bones: joints.len(),
        min,
        max,
        bytes: Arc::new(bytes),
    })
}

trait DisplayName {
    fn safe_label(&self) -> String;
}
impl DisplayName for str {
    fn safe_label(&self) -> String {
        self.chars().filter(|c| !c.is_control()).take(96).collect()
    }
}

pub fn export_copy(bytes: &[u8], target: &Path) -> Result<(), String> {
    if !target
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
    {
        return Err("Export path must end in .glb.".into());
    }
    let mut dest = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target)
        .map_err(|e| format!("Export requires a new file: {e}"))?;
    if let Err(e) = dest.write_all(bytes).and_then(|_| dest.sync_all()) {
        drop(dest);
        let _ = fs::remove_file(target);
        return Err(format!("Cannot write GLB copy: {e}"));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) use tests::triangle as test_triangle;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn triangle(sparse_index: u8) -> Vec<u8> {
        let doc = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":52}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":1},{"buffer":0,"byteOffset":40,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[2,1,0],"sparse":{"count":1,"indices":{"bufferView":1,"componentType":5121},"values":{"bufferView":2}}}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0,"translation":[3,0,0]}],"scenes":[{"nodes":[0]}],"scene":0}"#;
        let mut json = doc.as_bytes().to_vec();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut bin: Vec<u8> = [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        bin.extend([sparse_index, 0, 0, 0]);
        bin.extend([2_f32, 0., 0.].into_iter().flat_map(f32::to_le_bytes));
        let mut out = b"glTF".to_vec();
        for n in [2, (28 + json.len() + bin.len()) as u32, json.len() as u32] {
            out.extend(n.to_le_bytes());
        }
        out.extend(b"JSON");
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(bin);
        out
    }

    #[test]
    fn imports_triangle_transform_and_sparse_override() {
        let s = parse(PathBuf::from("triangle.glb"), triangle(1)).unwrap();
        assert_eq!(s.triangles, 1);
        assert_eq!(s.parts.len(), 1);
        assert_eq!(s.min, Vec3::new(3., 0., 0.));
        assert_eq!(s.max, Vec3::new(5., 1., 0.));
        assert_eq!(s.parts[0].verts[0].normal, Vec3::Z);
    }

    #[test]
    fn rejects_truncated_file_and_sparse_index_beyond_accessor() {
        let mut bytes = triangle(1);
        bytes.pop();
        assert!(parse(PathBuf::new(), bytes).is_err());
        assert!(
            parse(PathBuf::new(), triangle(3))
                .err()
                .unwrap()
                .contains("sparse indices")
        );
    }

    #[test]
    fn copy_does_not_replace_existing_file() {
        let name = format!(
            "aetherflow-export-{}-{}.glb",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let target = std::env::temp_dir().join(name);
        let sample = triangle(1);
        export_copy(&sample, &target).unwrap();
        let second = export_copy(b"replacement", &target);
        let got = fs::read(&target).unwrap();
        fs::remove_file(target).unwrap();
        assert!(second.is_err());
        assert_eq!(got, sample);
    }
}

#[test]
#[ignore = "requires the local, private Atelier R16 fixture"]
fn workshop_atelier_r16() {
    let path =
        std::env::var_os("AETHERFLOW_ATELIER_R16").expect("path to the local Atelier R16 GLB");
    let start = std::time::Instant::now();
    let scene = load(Path::new(&path)).unwrap();
    eprintln!("Loaded the full-resolution GLB in {:.2?}", start.elapsed());
    assert_eq!(
        (
            scene.nodes.len(),
            scene.triangles,
            scene.bones,
            scene.images.len()
        ),
        (7, 75764, 80, 24)
    );
    for yaw in [0., std::f32::consts::FRAC_PI_2, std::f32::consts::PI] {
        let start = std::time::Instant::now();
        let image = crate::raster::render(
            &scene,
            crate::raster::View {
                yaw,
                pitch: 0.,
                zoom: 1.,
                pan: Vec2::ZERO,
                look: crate::raster::Look::Material,
                frame: None,
            },
            768,
            640,
        );
        eprintln!("Rasterized {yaw:.2} radians in {:.2?}", start.elapsed());
        assert!(
            image
                .pixels()
                .filter(|p| p[0] != p[1] || p[1] != p[2])
                .count()
                > 10000
        );
    }
}
