//! A bounded, file-local glTF animation runtime for 3D Workbench.
//! Exact local clip selection; one skin, LINEAR/STEP, bounded weights and morph targets.
use crate::glb::{self, Primitive, Scene, Vertex};
use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::animation::{Interpolation, Property, util::ReadOutputs};
use std::{
    collections::HashSet,
    fs::{self, File},
    path::Path,
    sync::Arc,
};

type R<T> = Result<T, String>;
const MAX_VERTICES: usize = 240_000;
const MAX_TRIANGLES: usize = 240_000;
const MAX_CHANNELS: usize = 1024;
const MAX_KEYS: usize = 180_000;
const MAX_SECONDS: f32 = 120.;
const MAX_CLIPS: usize = 32;
const MAX_MORPHS: usize = 32;
// Count actual authored delta vectors across POSITION, NORMAL and TANGENT.
const MAX_DELTA_VECTORS: usize = 4_000_000;
const MAX_MORPH_VALUES: usize = 1_000_000;

#[derive(Clone, Copy)]
enum Local {
    Trs { t: Vec3, r: Quat, s: Vec3 },
    Matrix(Mat4),
}
impl Local {
    fn matrix(self) -> Mat4 {
        match self {
            Self::Trs { t, r, s } => Mat4::from_scale_rotation_translation(s, r, t),
            Self::Matrix(m) => m,
        }
    }
}

enum Output {
    Translation(Vec<Vec3>),
    Rotation(Vec<Quat>),
    Scale(Vec<Vec3>),
    Weights { count: usize, values: Vec<f32> },
}
struct Track {
    node: usize,
    step: bool,
    times: Vec<f32>,
    values: Output,
}

struct Morph {
    position: Option<Vec<Vec3>>,
    normal: Option<Vec<Vec3>>,
    tangent: Option<Vec<Vec3>>,
}
type Influences=([u16;8],[f32;8]);
struct Part {
    node: usize,
    vertices: Vec<Vertex>,
    influences: Option<Vec<Influences>>,
    morphs: Vec<Morph>,
}

pub struct Clip {
    pub name: String,
    pub length_ms: u32,
    pub first_seconds: f32,
    end_seconds: f32,
    keys: usize,
    pub base: Arc<Scene>,
    pub bounds: (Vec3, Vec3),
    pub source_sha256: String,
    nodes: Vec<Option<(Option<usize>, Local)>>,
    order: Vec<usize>,
    joints: Vec<(usize, Mat4)>,
    parts: Vec<Part>,
    default_morph_weights: Vec<Vec<f32>>,
    tracks: Vec<Track>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn quat(q: Quat) -> R<Quat> {
    let len = q.length_squared();
    if !len.is_finite() || !(0.999..=1.001).contains(&len) {
        return Err("GLB rotation is not a finite normalized quaternion.".into());
    }
    Ok(q.normalize())
}
fn translation(t: Vec3) -> bool {
    t.is_finite() && t.abs().max_element() <= 100_000.
}
fn scale(s: Vec3) -> bool {
    s.is_finite() && s.min_element() >= 1e-5 && s.max_element() <= 1e4
}

pub(crate) struct Catalog {
    pub(crate) base: Arc<Scene>,
    pub(crate) names: Vec<String>,
}
impl Catalog {
    pub(crate) fn clip(&self,index:usize)->R<Clip>{
        self.names.get(index).ok_or("The selected animation clip is not in this saved GLB.")?;
        std::panic::catch_unwind(|| decode(self.base.clone(),false,index))
            .map_err(|_|"Invalid GLB animation data.".to_owned())?
    }
}
pub fn load(path: &Path) -> R<Clip> {
    let catalog=inspect_local(path)?;
    if catalog.names.len()!=1 {return Err("Load a verified single-clip animation GLB or select a saved clip explicitly.".into());}
    catalog.clip(0)
}
pub(crate) fn inspect_local(path: &Path) -> R<Catalog> {
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
    {
        return Err("Choose an absolute path to a rigged animation GLB.".into());
    }
    let meta = fs::symlink_metadata(path).map_err(err)?;
    if !crate::projects::ordinary(&meta) || !meta.is_file() || meta.len() > (256 << 20) {
        return Err("Choose a regular animation GLB under 256 MiB.".into());
    }
    let base=Arc::new(glb::load_stream(path.to_owned(),File::open(path).map_err(err)?,None)?);
    let names=std::panic::catch_unwind(||->R<Vec<String>>{
        let raw=gltf::binary::Glb::from_slice(&base.bytes).map_err(err)?;
        let doc=gltf::Gltf::from_slice(&raw.json).map_err(err)?.document;
        let list=doc.animations();
        if !(1..=MAX_CLIPS).contains(&list.len()) {
            return Err("Motion preview needs between one and 32 saved clips.".into());
        }
        Ok(list.map(|a|clip_title(a.name(),a.index())).collect())
    }).map_err(|_|"Invalid GLB animation data.".to_owned())??;
    Ok(Catalog{base,names})
}
fn clip_title(name:Option<&str>,index:usize)->String {
    let clean=name.unwrap_or("").chars().filter(|c|!c.is_control()).take(96).collect::<String>();
    if clean.trim().is_empty(){if index==0{"Animation".to_owned()}else{format!("Clip {}",index+1)}}else{clean}
}

pub(crate) fn comparison_geometry_budget(current: &Scene, candidate: &Scene) -> R<()> {
    // Both posed revisions together fit the existing one-motion geometry budget.
    let vertices = current
        .parts
        .iter()
        .chain(&candidate.parts)
        .map(|p| p.verts.len())
        .sum::<usize>();
    if vertices > MAX_VERTICES || current.triangles + candidate.triangles > MAX_TRIANGLES {
        return Err("The two revisions exceed the shared playback geometry limit.".into());
    }
    Ok(())
}

pub(crate) fn decode_comparison(base: Arc<Scene>, sha: &str) -> R<Clip> {
    let clip = std::panic::catch_unwind(|| decode(base, true,0))
        .map_err(|_| "Invalid GLB animation data.".to_string())??;
    if clip.source_sha256 != sha {
        return Err("The animation does not match its saved revision.".into());
    }
    Ok(clip)
}

fn decode(base: Arc<Scene>, comparison: bool, clip_index:usize) -> R<Clip> {
    use sha2::{Digest, Sha256};
    let container = gltf::binary::Glb::from_slice(&base.bytes).map_err(err)?;
    let bin = container
        .bin
        .as_deref()
        .ok_or("Animation GLB has no embedded buffer.")?;
    let doc = gltf::Gltf::from_slice(&container.json)
        .map_err(err)?
        .document;
    if comparison && doc.animations().len() != 1 {
        return Err(if doc.animations().len() == 0 {
            "No saved animation clip."
        } else {
            "Shared playback needs exactly one clip in each revision."
        }
        .into());
    }
    let exact_name = if comparison {
        Some(doc.animations().next().and_then(|a| a.name())
            .filter(|n| !n.trim().is_empty() && n.chars().count() <= 96
                && !n.chars().any(char::is_control))
            .ok_or("Shared playback needs an explicit clip name (up to 96 characters, without controls).")?)
    } else {
        None
    };
    if !(1..=MAX_CLIPS).contains(&doc.animations().len()) || clip_index>=doc.animations().len()
        || doc.scenes().len() != 1
        || doc.skins().len() != 1
        || doc.extensions_required().next().is_some()
        || doc.nodes().len() > 1024
        || base.triangles > MAX_TRIANGLES
        || base.parts.iter().map(|p| p.verts.len()).sum::<usize>() > MAX_VERTICES
        || base.bones == 0
        || base.bones > 256
    {
        return Err("Motion preview needs one scene, one rig, a saved clip, no required extensions and at most 240k vertices/triangles.".into());
    }

    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or("Missing animation scene.")?;
    let mut nodes = vec![None; doc.nodes().len()];
    let mut order = vec![];
    let mut stack: Vec<_> = scene.nodes().map(|n| (n, None, 0)).collect();
    stack.reverse();
    let mut selected = vec![];
    while let Some((n, parent, depth)) = stack.pop() {
        if depth > 64 || nodes[n.index()].is_some() {
            return Err("Unsupported deep or repeated animation node.".into());
        }
        let local = match n.transform() {
            gltf::scene::Transform::Decomposed {
                translation: t,
                rotation: r,
                scale: s,
            } => {
                let t = Vec3::from_array(t);
                let s = Vec3::from_array(s);
                if !translation(t) || !scale(s) {
                    return Err("GLB motion requires finite TRS and positive scale.".into());
                }
                Local::Trs {
                    t,
                    s,
                    r: quat(Quat::from_array(r))?,
                }
            }
            gltf::scene::Transform::Matrix { matrix } => {
                let m = Mat4::from_cols_array_2d(&matrix);
                let det = Mat3::from_mat4(m).determinant();
                if !m.is_finite()
                    || det <= 1e-10
                    || !det.is_finite()
                    || m.x_axis.w != 0.
                    || m.y_axis.w != 0.
                    || m.z_axis.w != 0.
                    || m.w_axis.w != 1.
                {
                    return Err(
                        "GLB motion only supports finite, non-mirrored affine nodes.".into(),
                    );
                }
                Local::Matrix(m)
            }
        };
        nodes[n.index()] = Some((parent, local));
        order.push(n.index());
        let at = stack.len();
        stack.extend(
            n.children()
                .map(|child| (child, Some(n.index()), depth + 1)),
        );
        stack[at..].reverse();
        selected.push(n);
    }
    let skin = doc.skins().next().unwrap();
    let ids: Vec<_> = skin.joints().map(|n| n.index()).collect();
    let inv: Vec<_> = skin
        .reader(|_| Some(bin))
        .read_inverse_bind_matrices()
        .map(|r| r.map(|m| Mat4::from_cols_array_2d(&m)).collect())
        .unwrap_or_else(|| vec![Mat4::IDENTITY; ids.len()]);
    if ids.len() != base.bones
        || inv.len() != ids.len()
        || ids.iter().any(|&i| nodes[i].is_none())
        || inv.iter().any(|m| {
            !m.is_finite()
                || m.x_axis.w != 0.
                || m.y_axis.w != 0.
                || m.z_axis.w != 0.
                || m.w_axis.w != 1.
        })
    {
        return Err("GLB animation has an invalid joint or inverse-bind table.".into());
    }
    let joints: Vec<_> = ids.into_iter().zip(inv).collect();
    let mut parts = vec![];
    let mut default_morph_weights=vec![Vec::new(); nodes.len()];
    let mut morph_deltas=0usize;
    for (n, mesh) in selected
        .into_iter()
        .filter_map(|n| n.mesh().map(|m| (n, m)))
    {
        let skinned=n.skin().is_some();
        let count=mesh.primitives().next().ok_or("Missing animated mesh primitive.")?.morph_targets().len();
        if count>MAX_MORPHS || (comparison && count>0) {
            return Err("Unsupported morph target count for this playback mode.".into());
        }
        let initial=n.weights().or_else(||mesh.weights()).map_or_else(||vec![0.;count],|w|w.to_vec());
        if initial.len()!=count || initial.iter().any(|w|!w.is_finite()||w.abs()>16.) {
            return Err("Invalid mesh default morph weights.".into());
        }
        default_morph_weights[n.index()]=initial;
        for p in mesh.primitives() {
            if p.morph_targets().len()!=count {
                return Err("Mesh primitives disagree on morph target count.".into());
            }
            let bound = base
                .parts
                .get(parts.len())
                .ok_or("Animation primitive order mismatch.")?;
            let rd = p.reader(|_| Some(bin));
            let pos = rd.read_positions().ok_or("Missing animated positions.")?;
            let ns = rd
                .read_normals()
                .ok_or("Motion preview requires authored vertex normals.")?;
            if pos.len() != bound.verts.len() || ns.len() != pos.len() {
                return Err("Animation primitive size mismatch.".into());
            }
            let mut verts: Vec<_> = bound
                .verts
                .iter()
                .zip(pos.zip(ns))
                .map(|(old, (pos, n))| Vertex {
                    pos: pos.into(),
                    normal: n.into(),
                    tangent: glam::Vec4::ZERO,
                    ..*old
                })
                .collect();
            if let Some(ts) = rd.read_tangents() {
                for (v, t) in verts.iter_mut().zip(ts) {
                    v.tangent = t.into();
                }
            }
            let morphs=rd.read_morph_targets().map(|(dp,dn,dt)|{
                fn take<I:Iterator<Item=[f32;3]>>(data:Option<I>,len:usize,budget:&mut usize)->R<Option<Vec<Vec3>>>{
                    let Some(data)=data else{return Ok(None);};
                    *budget=budget.checked_add(len).ok_or("Morph delta count overflow.")?;
                    if *budget>MAX_DELTA_VECTORS {return Err("GLB morph delta budget exceeded.".into());}
                    let vectors=data.take(len+1).map(Vec3::from_array).collect::<Vec<_>>();
                    if vectors.len()!=len || vectors.iter().any(|&d|!translation(d)){
                        return Err("Invalid morph delta accessor.".into());
                    }
                    Ok(Some(vectors))
                }
                Ok(Morph{
                    position:take(dp,verts.len(),&mut morph_deltas)?,
                    normal:take(dn,verts.len(),&mut morph_deltas)?,
                    tangent:take(dt,verts.len(),&mut morph_deltas)?,
                })
            }).collect::<R<Vec<_>>>()?;
            let influences=if skinned {
                use gltf::Semantic;
                if p.attributes().any(|(kind,_)|matches!(kind,Semantic::Joints(n)|Semantic::Weights(n) if n>1))
                    || (comparison && (rd.read_joints(1).is_some()||rd.read_weights(1).is_some())) {
                    return Err("The number of skin influences exceeds this playback mode.".into());
                }
                let mut rows=vec![([0u16;8],[0f32;8]);verts.len()];
                for set in 0..=1 {
                    match (rd.read_joints(set),rd.read_weights(set)){
                        (None,None) if set==1 => break,
                        (Some(j),Some(w))=>{
                            let (j,w)=(j.into_u16(),w.into_f32());
                            if j.len()!=rows.len() || w.len()!=rows.len(){
                                return Err("Animation weight count mismatch.".into());
                            }
                            let base=set as usize*4;
                            for ((j,w),(indices,weights)) in j.zip(w).zip(&mut rows) {
                                indices[base..base+4].copy_from_slice(&j);
                                weights[base..base+4].copy_from_slice(&w);
                            }
                        }
                        _=>return Err("Animation joint indices and weights are incomplete.".into()),
                    }
                }
                for (ids,w) in &mut rows {
                    let sum=w.iter().sum::<f32>();
                    if !sum.is_finite()||sum<=1e-8||w.iter().any(|&x|x<0.)||ids.iter().any(|&id|id as usize>=joints.len()){
                        return Err("Invalid joint weighting in the animation GLB.".into());
                    }
                    w.iter_mut().for_each(|v|*v/=sum);
                }
                Some(rows)
            }else{None};
            parts.push(Part {
                node: n.index(),
                vertices: verts,
                influences,
                morphs,
            });
        }
    }
    if parts.len() != base.parts.len() {
        return Err("Animation scene part mismatch.".into());
    }
    let animation=doc.animations().nth(clip_index).ok_or("Selected clip is absent.")?;
    if animation.channels().count() > MAX_CHANNELS {
        return Err("Animation channel limit exceeded.".into());
    }
    let mut seen = HashSet::new();
    let mut tracks = vec![];
    let mut end = 0f32;
    let mut total = 0usize;
    let mut morph_values=0usize;
    for c in animation.channels() {
        let node = c.target().node().index();
        let kind = c.target().property();
        let step = match c.sampler().interpolation() {
            Interpolation::Step => true,
            Interpolation::Linear => false,
            _ => return Err("Motion preview supports STEP and LINEAR keyframes only.".into()),
        };
        if nodes[node].is_none() || (kind!=Property::MorphTargetWeights && !matches!(nodes[node],Some((_,Local::Trs{..}))))
            || !seen.insert((node,kind as u8)) {
            return Err("Animation targets a duplicate, matrix, or inactive node.".into());
        }
        let rd = c.reader(|_| Some(bin));
        let times = rd.read_inputs().ok_or("Missing animation timestamps.")?;
        total = total
            .checked_add(times.len())
            .ok_or("Animation keys overflow.")?;
        if total > MAX_KEYS {
            return Err("Animation keyframe limit exceeded.".into());
        }
        let times: Vec<_> = times.collect();
        if times.is_empty()
            || times
                .iter()
                .any(|&t| !t.is_finite() || !(0.0..=MAX_SECONDS).contains(&t))
            || times.windows(2).any(|w| w[0] >= w[1])
        {
            return Err("GLB keyframes must have ordered, finite times within 120 seconds.".into());
        }
        end = end.max(*times.last().unwrap());
        let value_count=if kind==Property::MorphTargetWeights {
            let count=default_morph_weights[node].len();
            if count==0 || comparison {return Err("Morph track has no supported mesh component.".into());}
            let values=times.len().checked_mul(count).ok_or("Morph sample overflow.")?;
            morph_values=morph_values.checked_add(values).ok_or("Morph sample overflow.")?;
            if morph_values>MAX_MORPH_VALUES {return Err("GLB morph sample budget exceeded.".into());}
            values
        } else {times.len()};
        if c.sampler().output().count() != value_count {
            return Err("Animation input/output count mismatch.".into());
        }
        let values = match (kind, rd.read_outputs().ok_or("Missing animation values.")?) {
            (Property::Translation, ReadOutputs::Translations(x)) => {
                let x: Vec<Vec3> = x.map(Vec3::from_array).collect();
                if x.iter().any(|&v| !translation(v)) {
                    return Err("Invalid translation keyframe.".into());
                }
                Output::Translation(x)
            }
            (Property::Scale, ReadOutputs::Scales(x)) => {
                let x: Vec<Vec3> = x.map(Vec3::from_array).collect();
                if x.iter().any(|&v| !scale(v)) {
                    return Err("Animation scale keyframes must be finite and positive.".into());
                }
                Output::Scale(x)
            }
            (Property::Rotation, ReadOutputs::Rotations(x)) => Output::Rotation(
                x.into_f32()
                    .map(|r| quat(Quat::from_array(r)))
                    .collect::<R<_>>()?,
            ),
            (Property::MorphTargetWeights,ReadOutputs::MorphTargetWeights(w))=>{
                let count=default_morph_weights[node].len();
                let values=w.into_f32().collect::<Vec<_>>();
                if values.len()!=value_count || values.iter().any(|w|!w.is_finite()||w.abs()>16.) {
                    return Err("Invalid morph weights in selected clip.".into());
                }
                Output::Weights{count,values}
            }
            _=>return Err("Animation property does not match its stored values.".into()),
        };
        tracks.push(Track {
            node,
            step,
            times,
            values,
        });
    }
    if end < 0.05 || tracks.is_empty() {
        return Err("GLB has no playable animation duration.".into());
    }
    let name=exact_name.map(str::to_owned).unwrap_or_else(||clip_title(animation.name(),clip_index));
    let mut clip = Clip {
        name: if name.trim().is_empty() {
            "Animation".into()
        } else {
            name
        },
        length_ms: (end * 1000.).ceil() as u32,
        first_seconds: tracks
            .iter()
            .map(|t| t.times[0])
            .fold(f32::INFINITY, f32::min),
        end_seconds: end,
        keys: total,
        bounds: (base.min, base.max),
        source_sha256: format!("{:x}", Sha256::digest(&*base.bytes)),
        base,
        nodes,
        order,
        joints,
        parts,
        default_morph_weights,
        tracks,
    };
    for i in 0..=8 {
        let original = clip.pose(clip.length_ms * i / 8)?;
        clip.bounds.0 = clip.bounds.0.min(original.min);
        clip.bounds.1 = clip.bounds.1.max(original.max);
    }
    Ok(clip)
}

fn lookup(times: &[f32], step: bool, time: f32) -> (usize, usize, f32) {
    let i = times.partition_point(|&x| x <= time);
    if i == 0 {
        return (0, 0, 0.);
    }
    if i == times.len() || step {
        return (i - 1, i - 1, 0.);
    }
    (i - 1, i, (time - times[i - 1]) / (times[i] - times[i - 1]))
}

impl Clip {
    pub(crate) fn shared_duration(&self, other: &Self) -> R<u32> {
        if self.name != other.name {
            return Err("The saved clip names do not match exactly.".into());
        }
        if self.first_seconds != 0. || other.first_seconds != 0. {
            return Err("Both clips must start at 0 seconds for shared playback.".into());
        }
        if self.end_seconds.to_bits() != other.end_seconds.to_bits() {
            return Err("The saved clip end times do not match exactly.".into());
        }
        if self.keys + other.keys > MAX_KEYS {
            return Err("The two clips exceed the shared playback keyframe limit.".into());
        }
        // Use the exact endpoint, not Workbench's rounded-up display duration.
        Ok((f64::from(self.end_seconds) * 1000.).floor() as u32)
    }

    pub(crate) fn comparison_pose(&self, seconds: f32) -> R<Scene> {
        if !seconds.is_finite() || !(0.0..=self.end_seconds).contains(&seconds) {
            return Err("That sample is outside the shared clip interval.".into());
        }
        self.pose_seconds(seconds)
    }

    pub fn pose(&self, ms: u32) -> R<Scene> {
        self.pose_seconds(ms.min(self.length_ms) as f32 * 0.001)
    }

    fn pose_seconds(&self, time: f32) -> R<Scene> {
        let mut nodes = self.nodes.clone();
        let mut morph_weights=self.default_morph_weights.clone();
        for track in &self.tracks {
            let (a, b, f) = lookup(&track.times, track.step, time);
            if let Output::Weights{count,values}=&track.values {
                for (i,w) in morph_weights[track.node].iter_mut().enumerate(){
                    let (u,v)=(values[a*count+i],values[b*count+i]);
                    *w=u+(v-u)*f;
                }
                continue;
            }
            let Local::Trs { t, r, s } = &mut nodes[track.node].as_mut().unwrap().1 else {
                unreachable!()
            };
            match &track.values {
                Output::Translation(v) => *t = v[a].lerp(v[b], f),
                Output::Scale(v) => *s = v[a].lerp(v[b], f),
                Output::Rotation(v) => *r = v[a].slerp(v[b], f).normalize(),
                Output::Weights{..}=>unreachable!("weights handled before skeletal transforms"),
            }
        }
        let mut world = vec![Mat4::IDENTITY; nodes.len()];
        for &idx in &self.order {
            let (parent, local) = nodes[idx].unwrap();
            world[idx] = parent.map(|p| world[p]).unwrap_or(Mat4::IDENTITY) * local.matrix();
            if !world[idx].is_finite() {
                return Err("Animation transform exceeded the viewer limits.".into());
            }
        }
        let joints: Vec<_> = self.joints.iter().map(|(i, ib)| world[*i] * *ib).collect();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let parts = self
            .parts
            .iter()
            .zip(&self.base.parts)
            .map(|(part, base)| {
                let mut verts = part.vertices.clone();
                for (i, v) in verts.iter_mut().enumerate() {
                    for (target,&weight) in part.morphs.iter().zip(&morph_weights[part.node]) {
                        if weight==0. {continue;}
                        if let Some(values)=&target.position {v.pos+=values[i]*weight;}
                        if let Some(values)=&target.normal {v.normal+=values[i]*weight;}
                        if let Some(values)=&target.tangent {v.tangent+=(values[i]*weight).extend(0.);}
                    }
                    let m = if let Some(weights) = &part.influences {
                        let (ids, w) = weights[i];
                        ids.into_iter().zip(w).filter(|(_,w)|*w!=0.)
                            .fold(Mat4::ZERO,|m,(j,w)|m+joints[j as usize]*w)
                    } else {
                        world[part.node]
                    };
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
                    if !v.pos.is_finite() || v.pos.abs().max_element() > 1e9 {
                        return Err("Animated mesh pose exceeded the viewer limits.".into());
                    }
                    min = min.min(v.pos);
                    max = max.max(v.pos);
                }
                Ok(Primitive {
                    owner: base.owner.clone(),
                    verts,
                    tris: base.tris.clone(),
                    mat: base.mat,
                })
            })
            .collect::<R<Vec<_>>>()?;
        let b = &self.base;
        Ok(Scene {
            name: b.name.clone(),
            parts,
            materials: b.materials.clone(),
            images: b.images.clone(),
            image_keys: b.image_keys.clone(),
            nodes: b.nodes.clone(),
            triangles: b.triangles,
            bones: b.bones,
            min,
            max,
            bytes: b.bytes.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn step_and_linear_keys_choose_correct_brackets() {
        let t = [0.25, 0.75, 1.5];
        assert_eq!(lookup(&t, false, 0.), (0, 0, 0.));
        assert_eq!(lookup(&t, false, 0.5), (0, 1, 0.5));
        assert_eq!(lookup(&t, true, 0.5), (0, 0, 0.));
        assert_eq!(lookup(&t, true, 0.75), (1, 1, 0.));
        assert_eq!(lookup(&t, false, 4.), (2, 2, 0.));
        assert!(quat(Quat::from_xyzw(0., 0., 0., 0.)).is_err());
    }

    #[test]
    #[ignore = "requires GLB generated with Blender 5.3 fixture_workbench_motion.py"]
    fn real_weighted_clip_moves_source_geometry_and_reuses_model_buffers() {
        let path =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_MOTION").expect("absolute fixture"));
        let before = fs::read(&path).unwrap();
        let c = load(&path).unwrap();
        assert_eq!(c.length_ms, 3000);
        let x = |t| {
            let frame = c.pose(t).unwrap();
            assert!(Arc::ptr_eq(&frame.bytes, &c.base.bytes));
            assert_eq!(frame.triangles, 12);
            assert_eq!(frame.bones, 1);
            (frame.min.x + frame.max.x) / 2.
        };
        assert!(x(0).abs() < 1e-5);
        assert!((x(1000) - 0.8).abs() < 1e-5);
        assert!((x(2000) + 0.8).abs() < 1e-5);
        assert!(x(3000).abs() < 1e-5);
        assert_eq!(before, fs::read(path).unwrap());
    }

    #[test]
    #[ignore = "requires a real rigged GLB clip; writes sampled vertices for independent Blender QA"]
    fn export_motion_geometry_samples_for_comparison() {
        let path = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_MOTION_REAL").expect("absolute rig fixture"),
        );
        let out = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_MOTION_REPORT").expect("comparison JSON"),
        );
        let c = load(&path).unwrap();
        let start = c.pose(0).unwrap();
        let key = |ms| {
            let p = c.pose(ms).unwrap();
            for (image, base) in p.images.iter().zip(&c.base.images) {
                assert!(Arc::ptr_eq(image, base));
            }
            assert_eq!(p.triangles, start.triangles);
            serde_json::json!({"milliseconds":ms,"positions":p.parts.iter().flat_map(|m|m.verts.iter().map(|v|v.pos.to_array())).collect::<Vec<_>>()})
        };
        let report = serde_json::json!({"sha256":c.source_sha256,"triangles":start.triangles,
            "bones":start.bones,"lengthMs":c.length_ms,"name":c.name,"samples":[key(0),key(c.length_ms/2),key(c.length_ms)]});
        std::io::Write::write_all(
            &mut std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(out)
                .unwrap(),
            &serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
    }

    #[test]
    #[ignore="requires the direct local Atelier 80-bone reference GLB; not a verified delivery"]
    fn real_morph_clips_keep_exact_selection_and_match_independent_samples() {
        let path=PathBuf::from(std::env::var_os("AETHERFLOW_QA_ATELIER_MOTION_GLB").unwrap());
        let visible=inspect_local(&path).unwrap();
        assert_eq!(visible.names,["Atelier | Deformation checks","Atelier | Stress poses"]);
        assert!(visible.clip(visible.names.len()).is_err());
        let first=visible.clip(0).unwrap();
        assert!(Arc::ptr_eq(&first.base,&visible.base));
        assert_eq!(first.base.bones,80);
        assert_eq!(first.base.triangles,75_764);
        assert!(first.parts.iter().any(|p|!p.morphs.is_empty()));
        assert!(first.tracks.iter().any(|p|matches!(p.values,Output::Weights{..})));
        let frames=std::env::var_os("AETHERFLOW_QA_MOTION_FRAME_DIR").map(PathBuf::from);
        fn witnesses(clip:&Clip,index:usize,folder:&Path){
            use std::io::{BufWriter,Write};
            for frame in [1,40,80,120] {
                let posed=clip.comparison_pose(frame as f32/24.).unwrap();
                let path=folder.join(format!("clip{index}-frame{frame}.f32"));
                let file=fs::OpenOptions::new().create_new(true).write(true).open(path).unwrap();
                let mut writer=BufWriter::new(file);
                for part in posed.parts {
                    for v in part.verts {
                        for n in v.pos.to_array(){writer.write_all(&n.to_le_bytes()).unwrap();}
                    }
                }
                writer.flush().unwrap();
            }
        }
        if let Some(folder)=&frames {witnesses(&first,0,folder);}
        let s=first.pose(first.length_ms/3).unwrap();
        assert!(Arc::ptr_eq(&s.bytes,&visible.base.bytes));
        drop(first);
        let other=visible.clip(1).unwrap();
        assert_eq!(other.name,"Atelier | Stress poses");
        if let Some(folder)=&frames {witnesses(&other,1,folder);}
        if let Some(extra)=std::env::var_os("AETHERFLOW_QA_EXTRA_INFLUENCE_GLB"){
            let six=load(&PathBuf::from(extra)).unwrap();
            assert!(six.parts.iter().flat_map(|p|p.influences.iter().flatten())
                .any(|(_,w)|w.iter().filter(|&&x|x>0.).count()==6));
        }
        assert!(Arc::ptr_eq(&other.base,&visible.base));
        let q=other.pose(other.length_ms/3).unwrap();
        assert!(s.parts.iter().zip(&q.parts).flat_map(|(a,b)|a.verts.iter().zip(&b.verts))
            .any(|(a,b)|a.pos.distance(b.pos)>0.01));
        let report=std::env::var_os("AETHERFLOW_QA_ATELIER_MOTION_QA");
        if let Some(report)=report {
            let json=serde_json::json!({"sha256":other.source_sha256,"clips":visible.names,
                "triangles":q.triangles,"bones":q.bones,"stressLengthMs":other.length_ms,
                "stressVertices":q.parts.iter().map(|p|p.verts.len()).sum::<usize>(),
                "mapsRestored":q.images.len()});
            fs::write(report,serde_json::to_vec_pretty(&json).unwrap()).unwrap();
        }
    }
}
